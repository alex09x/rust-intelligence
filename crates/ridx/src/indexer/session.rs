/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The index of an editing session: the published index of a workspace with the crates of the unsaved buffers
//! compiled again from the buffers' text. Nothing of the published index is written: the session's directory links
//! its shards, and each crate holding a buffer is compiled by `ridx-driver` (the direct path's arguments, recorded in
//! its sidecar) with `RIDX_BUFFERS` naming the buffers, into the session's directory. A crate with errors still gets
//! its shard (see the driver's `broken_crate`), and what the compiler reported on the buffers' text comes back with the
//! session (`SessionOutput::report`).

use super::direct::args::{incremental_dir, sanitize_compiler_args_for_direct};
use super::direct::{for_session, libraries};
use super::extra_libraries;
use super::session_report::{diagnostics_of, json_diagnostics, paths_untold, CompilerReport};
use super::session_units::Unit;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Builds in `session_dir` the index of `root` with `buffers` (source path, text) in place of their files, and returns
/// the directory to open it from. Fails when the workspace has no published index or no crate holds a buffer.
pub fn build_session_index(root: &Path, session_dir: &Path, buffers: &[(PathBuf, String)]) -> Result<SessionOutput, String> {
    let driver = super::driver::find_driver_binary().ok_or("ridx-driver not found")?;
    build_session_index_with(&driver, root, session_dir, buffers)
}

/// The variant a published manifest names, only as `variants/<id>` with a plain id: an absolute path or `..` would
/// make the session's copy the published directory itself, or put it outside the session (review of ca0c1ec7).
fn published_variant(manifest: &[u8]) -> Result<String, String> {
    let m: serde_json::Value = serde_json::from_slice(manifest).map_err(|e| format!("manifest: {e}"))?;
    let dir = m["variant_dir"].as_str().unwrap_or_default();
    let id = dir.strip_prefix("variants/").unwrap_or_default();
    let plain = !id.is_empty() && id != "." && id != ".." && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    plain.then(|| dir.to_string()).ok_or_else(|| format!("manifest names an invalid variant directory {dir:?}"))
}

fn build_session_index_with(driver: &Path, root: &Path, session_dir: &Path, buffers: &[(PathBuf, String)]) -> Result<SessionOutput, String> {
    let base = root.join("target/ridx");
    // The published index is taken under its lock, released before compiling: a run of `ridx index` replaces shards
    // and sidecars in the variant before it publishes the manifest, so without the lock the copy could mix two of its
    // generations (review of 11310378). While a run holds it, no session is built (`BUSY`); the run's end reschedules.
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(base.join(".index.lock")).map_err(|_| "no published index".to_string())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Err(BUSY.into()),
        // No lock, no copy (review of a21afbc0: a file system without locks copied without one).
        Err(fs::TryLockError::Error(e)) => return Err(format!("cannot lock {}: {e}", base.join(".index.lock").display())),
    }
    // With `--low-memory` the build waits its turn the same way, asked for again as `BUSY` is.
    let Some(turn) = super::low_memory::Turn::take() else { return Err(BUSY.into()) };
    // One read of the manifest: the variant chosen and the manifest the session keeps are of the same publication.
    let manifest = fs::read(base.join("ridx_manifest.json")).map_err(|_| "no published index".to_string())?;
    let variant_rel = published_variant(&manifest)?;
    let published = base.join(&variant_rel);
    let variant = session_dir.join(&variant_rel);
    if session_dir.starts_with(&published) || published.starts_with(session_dir) {
        return Err(format!("session directory {} overlaps the published index", session_dir.display()));
    }
    let _ = fs::remove_dir_all(session_dir);
    fs::create_dir_all(variant.join(".deps")).map_err(|e| format!("session directory: {e}"))?;
    link_files(&published, &variant)?;
    link_files(&published.join(".deps"), &variant.join(".deps"))?;
    let (beside, own_beside) = (extra_libraries::dir(&published), extra_libraries::dir(&variant));
    if beside.is_dir() {
        fs::create_dir_all(&own_beside).map_err(|e| format!("session directory: {e}"))?;
        link_files(&beside, &own_beside)?;
    }
    fs::write(session_dir.join("ridx_manifest.json"), &manifest).map_err(|e| format!("manifest: {e}"))?;

    // The buffers' text, and the list the driver reads.
    let texts = session_dir.join("buffers");
    fs::create_dir_all(&texts).map_err(|e| format!("buffers: {e}"))?;
    let mut list = serde_json::Map::new();
    let mut sources = HashSet::new();
    for (i, (src, text)) in buffers.iter().enumerate() {
        let file = texts.join(format!("{i}.rs"));
        fs::write(&file, text).map_err(|e| format!("buffer: {e}"))?;
        list.insert(src.display().to_string(), file.display().to_string().into());
        sources.insert(canonical(src));
    }
    let list_file = session_dir.join("buffers.json");
    fs::write(&list_file, serde_json::Value::Object(list).to_string()).map_err(|e| format!("buffer list: {e}"))?;

    let mut units = super::session_units::units_holding(&variant.join(".deps"), &sources, root);
    // A buffer no unit of the index owns: an integration test the edit adds is compiled as the target Cargo would build
    // from it; any other one (a new module) may be included by an edited buffer, which the compile tells; one nothing
    // compiles is said to be in no crate, at once (prod-code, m=20181). No buffer owned by any unit is no failure.
    let unowned: Vec<PathBuf> = sources.iter().filter(|s| !units.iter().any(|u| u.may_own(s))).cloned().collect();
    let (new_tests, unresolved) = super::session_units::new_test_units(&variant.join(".deps"), root, &unowned);
    units.extend(new_tests);
    // What they are compiled against, by the records that the lock keeps as they are.
    let held_by: HashSet<String> = units.iter().map(Unit::record).collect();
    let named = units.iter().filter(|u| u.synthetic.is_some()).flat_map(|u| u.extern_edges()).map(|(_, file, _)| file).collect();
    let libraries = for_session::libraries(&variant, root, &held_by, &named, &sources).unwrap_or_default();
    units.extend(libraries.compile.into_iter().map(|(_, library)| Unit::library(library)));
    drop(lock);
    if let Some(why) = units.iter().find_map(|u| libraries::gone(&u.name, &u.args, root)) {
        return Err(libraries_gone(&base, &manifest, &why));
    }
    let ctx = Ctx { driver, root, variant: &variant, list_file: &list_file, deps: session_dir.join("direct/deps"), incr: root.join("target/ridx-direct/incremental"), turn };
    fs::create_dir_all(&ctx.deps).and_then(|_| fs::create_dir_all(&ctx.incr)).map_err(|e| format!("direct directory: {e}"))?;

    // Compiled in waves, each unit once the edited libraries it uses are done, side by side within a wave (a file of
    // `ridx-format` is in its library, 1.7 s, and in its unit tests, 2.5 s). A unit reads the session's metadata of an
    // edited library that wrote it, else the saved one (review of ca0c1ec7: a buffer's new API used from another edited
    // crate was compiled against the saved library). Producer and consumer are matched by the metadata file itself
    // (`libname-<extra>`), whatever name the consumer binds it to (review of 11310378: a renamed dependency).
    let libs: HashSet<String> = units.iter().filter(|u| u.is_lib()).map(|u| u.artifact_stem()).collect();
    let mut fresh: HashSet<String> = HashSet::new();
    let mut settled: HashSet<String> = HashSet::new();
    let mut pending: Vec<&Unit> = units.iter().collect();
    let mut report = CompilerReport::default();
    let mut held: HashSet<PathBuf> = HashSet::new();
    let mut of_libraries = Vec::new();
    while !pending.is_empty() {
        let ready = |u: &&Unit| u.extern_edges().iter().all(|(_, stem, _)| !libs.contains(stem) || *stem == u.artifact_stem() || settled.contains(stem));
        let (mut wave, rest): (Vec<_>, Vec<_>) = pending.into_iter().partition(ready);
        if wave.is_empty() {
            // A cycle cannot come from Cargo; compile the rest against what there is rather than not at all.
            wave = rest;
            pending = Vec::new();
        } else {
            pending = rest;
        }
        // One at a time with `--low-memory`; the others of the wave stay ready.
        let later = wave.split_off(super::low_memory::at_most(wave.len()));
        pending.splice(0..0, later);
        let running = wave
            .iter()
            .map(|u| {
                // As the last run would compile it.
                let direct = root.join("target/ridx-direct/deps");
                let incremental = incremental_dir(&u.args, root, &ctx.incr);
                let mut args = vec![u.args.first().cloned().unwrap_or_default()];
                args.extend(sanitize_compiler_args_for_direct(&u.args, &direct, incremental, &libraries.here));
                let args = sanitize_compiler_args_for_direct(&args, &ctx.deps, incremental, &HashSet::new());
                // All libraries of the session that it uses, or none: rustc takes no two builds of a crate.
                let edges = u.extern_edges();
                let used = std::iter::once(u.record()).chain(edges.iter().map(|(_, file, _)| file.clone()));
                let is_whole = used.filter_map(|of| libraries.changed.get(&of)).flatten().chain(edges.iter().map(|(_, file, _)| file).filter(|file| libs.contains(*file)));
                let is_whole = is_whole.into_iter().all(|file| fresh.contains(file));
                // Each bound file on its own, to a file of the session that replaces it, of its kind: a proc macro is
                // bound as a dylib the session (metadata only) never writes (review of a21afbc0), and one binding can
                // name an rlib and a dylib, of which only the first has a replacement (review of 503071cb).
                let args = super::session_units::rebind_externs(&args, |file| {
                    let stem = Path::new(file).file_stem()?.to_string_lossy().into_owned();
                    let name = Path::new(file).file_name()?.to_string_lossy().into_owned();
                    let replacement = ctx.deps.join(name.strip_suffix(".rlib").map_or(name.clone(), |s| format!("{s}.rmeta")));
                    (is_whole && fresh.contains(&stem) && replacement.is_file()).then_some(replacement)
                });
                compile(&ctx, u, args)
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (unit, staged) in wave.iter().zip(running) {
            let out = staged.finish(unit);
            let stem = unit.artifact_stem();
            if unit.is_lib() {
                if ctx.deps.join(format!("{stem}.rmeta")).is_file() {
                    fresh.insert(stem.clone());
                }
                settled.insert(stem);
            }
            if unit.is_library_only {
                of_libraries.extend(out.messages);
                continue;
            }
            // Which unit said what, and which files it compiled: what holds in one target only says so (issue #17).
            let told = unit.crate_root(root).map(|crate_root| {
                // Only a unit that ran to the end says what it does not report; one that stopped early lacks warnings
                // it never reached.
                let sources = out.checked.clone();
                report.units.push(super::session_report::ReportUnit { root: crate_root, crate_name: unit.name.clone(), sources });
                report.units.len() - 1
            });
            report.message_units.extend(std::iter::repeat_n(told, out.messages.len()));
            report.messages.extend(out.messages);
            // A file is certified only when no unit owning it fails to: one that stopped, or whose paths cannot be told,
            // says nothing of the errors it alone would report (review of fb2bed09). Owning nothing recorded (or no sidecar of this compile), it may
            // own any buffer.
            let owned = || out.owned.clone().unwrap_or_else(|| sources.clone());
            held.extend(owned());
            match &out.checked {
                Some(c) => report.checked.extend(c.iter().filter(|s| s.starts_with(root)).cloned()),
                None => report.unchecked.extend(owned()),
            }
            if out.untold {
                report.untold.extend(owned());
            }
        }
    }
    if let Some(why) = libraries::not_found(&report.messages).or_else(|| libraries::not_found(&of_libraries)) {
        return Err(libraries_gone(&base, &manifest, why));
    }
    report.unheld = sources.difference(&held).cloned().collect();
    report.unresolved = unresolved.into_iter().collect();
    Ok(SessionOutput { dir: session_dir.to_path_buf(), report })
}

/// A session index built: the directory to open it from, and what the compiler reported on the text it compiled.
#[derive(Debug)]
pub struct SessionOutput {
    pub dir: PathBuf,
    pub report: CompilerReport,
}

/// The error of a session that waits for a run of `ridx index` holding the index's lock.
pub const BUSY: &str = "the published index is being rebuilt";

/// The error of a session whose crates were compiled against libraries that are gone. The next run of `ridx index`
/// builds them again.
pub const LIBRARIES_GONE: &str = "libraries the index was compiled against are gone, and `ridx index` has not built them again";

/// The error of a session that found libraries gone (`why`), and the next run sent to Cargo for them. When the index in
/// `base` was published again since the session took `manifest`, they went with the one before, and the new one has its
/// own.
fn libraries_gone(base: &Path, manifest: &[u8], why: &str) -> String {
    if fs::read(base.join("ridx_manifest.json")).is_ok_and(|now| now != manifest) {
        return BUSY.into();
    }
    libraries::ask_for_cargo(base, why);
    LIBRARIES_GONE.into()
}

struct Ctx<'a> {
    driver: &'a Path,
    root: &'a Path,
    variant: &'a Path,
    list_file: &'a Path,
    deps: PathBuf,
    /// For a unit whose recorded cache is not in the workspace's `target`; one compiled without any goes without. It
    /// outlives the session: in the session's directory, removed with it, each build compiled its crates from nothing
    /// (issue #92).
    incr: PathBuf,
    turn: super::low_memory::Turn,
}

/// A unit's compile in flight, and the published shard it set aside.
struct Staged {
    child: std::process::Child,
    shard: Option<PathBuf>,
    backup: Option<PathBuf>,
    /// The file the compiler's standard error goes to, read once it exited: a pipe could fill while nobody reads it, and
    /// a process it started could keep a pipe open long after (review of 2e1fcfb1).
    stderr: PathBuf,
    /// Whether the files its diagnostics name may not be the files compiled: then it reports and certifies nothing
    /// (`session_report::paths_untold`). Told from the arguments as recorded, before any is rewritten: a rewrite can
    /// take an `@file` for an option's value (review of d4541e29).
    remaps: bool,
    /// The session's copy of the unit's sidecar, set aside before the compile: a sidecar there afterwards is this
    /// compile's, whatever the precision of file times (review of 46ce96f2); with none, the copy goes back.
    sidecar_aside: Option<PathBuf>,
}

impl Staged {
    /// Waits for the compile, and returns what the compiler reported and, when the unit's analysis ran to the end (it
    /// wrote its shard; a unit with no shard: the compiler succeeded), the sources this compile found, from the sidecar
    /// it wrote; nothing of a unit that remaps source paths. A unit the driver wrote no shard for (the compiler stopped
    /// before analysis, on a parse error) gets back the very shard set aside, not the published path read again, which a
    /// reindex may have replaced meanwhile (review of ca0c1ec7).
    fn finish(mut self, unit: &super::session_units::Unit) -> UnitOutcome {
        let success = self.child.wait().is_ok_and(|s| s.success());
        let messages = if self.remaps { Vec::new() } else { diagnostics_of(&fs::read(&self.stderr).unwrap_or_default()) };
        let _ = fs::remove_file(&self.stderr);
        let ran = match &self.shard {
            Some(shard) => shard.is_file(),
            None => success,
        };
        let written = unit.sidecar.is_file();
        let checked = (ran && written && !self.remaps).then(|| super::session_units::sources_recorded(&unit.sidecar)).flatten();
        if let Some(aside) = &self.sidecar_aside {
            if written {
                let _ = fs::remove_file(aside);
            } else {
                let _ = fs::rename(aside, &unit.sidecar);
            }
        }
        // The sources it owns, as this compile found them; with no sidecar of this compile, unknown: the one it had is of
        // the text before, which the buffers may have changed (review of d4541e29: a module the edit added).
        let owned = if written { super::session_units::sources_recorded(&unit.sidecar) } else { None };
        match (&self.shard, &self.backup) {
            (Some(shard), Some(backup)) if !shard.is_file() => {
                let _ = fs::rename(backup, shard);
            }
            _ => {
                if let Some(backup) = &self.backup {
                    let _ = fs::remove_file(backup);
                }
                super::direct::units::refresh_aliases(&unit.sidecar, &unit.aliases);
            }
        }
        // A unit made for a new test file (`new_tests`) owns what its compile found, the modules of the test included
        // (review of c8b32392), else that file alone; checked when its analysis ran (its shard, as a type error leaves it).
        let (checked, owned) = match &unit.synthetic {
            Some(f) => {
                let mut found: HashSet<PathBuf> = owned.unwrap_or_default();
                found.insert(f.clone());
                (((ran || success) && !self.remaps).then(|| found.clone()), Some(found))
            }
            None => (checked, owned),
        };
        UnitOutcome { messages, checked, owned, untold: self.remaps }
    }
}

/// What one unit's compile says: its diagnostics, the sources it certifies (`None`: it did not run to the end, or its
/// paths cannot be told), the sources it owns (`None`: not recorded), and whether its paths cannot be told.
struct UnitOutcome {
    messages: Vec<serde_json::Value>,
    checked: Option<HashSet<PathBuf>>,
    owned: Option<HashSet<PathBuf>>,
    untold: bool,
}

/// Starts the compile of `unit` with `args`: those that it was recorded with, made for the session.
fn compile(ctx: &Ctx, unit: &Unit, args: Vec<String>) -> Result<Staged, String> {
    let stderr = ctx.deps.with_file_name(format!("{}.stderr", unit.sidecar.file_stem().unwrap_or_default().to_string_lossy()));
    let log = fs::File::create(&stderr).map_err(|e| format!("{}: {e}", stderr.display()))?;
    // The link to the published shard is set aside first, so that the driver writes the session's own in its place
    // and never into the published one.
    let shard = unit.object.as_ref().and_then(|o| o.file_name()).map(|name| ctx.variant.join(name));
    let backup = shard.as_ref().map(|s| s.with_extension("ridx.published")).filter(|b| shard.as_ref().is_some_and(|s| fs::rename(s, b).is_ok()));
    let args = json_diagnostics(args);
    let mut cmd = Command::new(ctx.driver);
    cmd.args(&args).current_dir(ctx.root).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    // The environment the unit was built with first, then the session's own over it: a recorded `RIDX_OUT_DIR` (a
    // build script can set any variable) must not send the compile into the published index (review of ca0c1ec7).
    cmd.envs(unit.env.iter().filter(|(k, _)| !ridx_format::is_run_variable(k)));
    cmd.envs(super::no_build::envs()).envs(ctx.turn.envs());
    cmd.env("RIDX_OUT_DIR", ctx.variant)
        .env("RIDX_CACHE_DIR", ridx_format::resolve_cache_dir())
        .env("RIDX_WORKSPACE_ROOT", ctx.root)
        .env("RIDX_BUFFERS", ctx.list_file)
        .env("RUSTC_BOOTSTRAP", "1");
    if unit.is_library_only {
        cmd.env(ridx_format::RECORD_ONLY_ENV, "1");
    }
    let target_kinds = ctx.variant.join("target_kinds.json");
    if target_kinds.is_file() {
        cmd.env("RIDX_TARGET_KINDS_FILE", target_kinds);
    } else {
        cmd.env_remove("RIDX_TARGET_KINDS_FILE");
    }
    if let Some(ld) = super::cargo::compute_sysroot_ld_path() {
        for var in super::cargo::library_path_vars() {
            cmd.env(var, &ld);
        }
    }
    let aside = unit.sidecar.with_extension("json.published");
    let sidecar_aside = fs::rename(&unit.sidecar, &aside).is_ok().then_some(aside);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            if let Some(aside) = &sidecar_aside {
                let _ = fs::rename(aside, &unit.sidecar);
            }
            return Err(format!("ridx-driver: {e}"));
        }
    };
    Ok(Staged { child, shard, backup, stderr, remaps: paths_untold(&unit.args), sidecar_aside })
}

/// Puts every file of `from` into `to`, never its subdirectories: a shard as a link (they are large and only ever
/// replaced, never written in place), anything else as a copy, since the driver rewrites sidecars in place and a
/// link would carry that into the published index.
pub(super) fn link_files(from: &Path, to: &Path) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?.flatten() {
        let path = entry.path();
        if path.is_file() {
            let dest = to.join(entry.file_name());
            let is_shard = path.extension().is_some_and(|x| x == "ridx");
            if !is_shard || fs::hard_link(&path, &dest).is_err() {
                fs::copy(&path, &dest).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
    }
    Ok(())
}

/// One spelling for a source, on disk or only a buffer: `src/../tests/unit/moved.rs` of a new module is the buffer
/// `tests/unit/moved.rs` (prod-code, m=20181: its own source and the buffer did not meet).
pub(super) fn canonical(path: &Path) -> PathBuf {
    ridx_format::canonicalize_best_effort(path)
}

// Unix: the tests stand a shell script in for ridx-driver, which Windows cannot run (os error 193).
#[cfg(all(test, unix))]
#[path = "session_tests.rs"]
mod tests;
