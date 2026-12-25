/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the index needs of a build with Mitts after it. Mitts compiles each unit in a directory it then deletes, with the
//! files its build script wrote, takes the libraries from a store the next build deletes, and has rustc tell other names
//! for the paths. The index led to generated files that were not there, and no unit could be compiled again without a
//! build of all. So the driver keeps those files in the target directory, where Cargo has them, compiles the generated
//! ones from there, and records the libraries there. Cargo's own builds need none of it (issue #102).

mod libraries;
mod mirror;
mod moved_path;
mod names;

use crate::stand_in::{codegen_values, value_of, values_of};
use crate::DriverEnv;
use moved_path::MovedPath;
use names::Names;
use ridx_format::{added_env, fnv1a_64, GIVEN_ENV, KEEP_BUILD_ENV, KEEP_DIR_ENV, KEEP_RUN_ENV, STAND_IN_PREFIX, UNIT_ENV};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Variables the builder sets for its own compile, or macOS for any process, which are none of the unit's.
const OF_THE_BUILDER: [&str; 13] = [
    "__CF_USER_TEXT_ENCODING",
    "CARGO_MAKEFLAGS",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "LD_LIBRARY_PATH",
    "MAKEFLAGS",
    "MITTS_WRAPPER_OUT_DIR",
    "NUM_JOBS",
    "PATH",
    "RUSTC",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTC_WRAPPER",
    "RUSTUP_TOOLCHAIN",
];

/// Has the linker of macOS name a library `@rpath/<file>` in it. rustc loads one of macros by its path.
const NO_PATH_IN_LIBRARY: &str = "-Zosx-rpath-install-name";

/// Where a run of `ridx index` keeps what its builder deletes.
#[derive(Clone)]
pub struct Keep {
    dir: PathBuf,
    /// The run: its units share the files a build script wrote.
    run: String,
    /// The build of the run: its units share the libraries.
    build: String,
    /// The variables the builder was started with (`ridx_format::describe_env`).
    given: String,
    /// What is in here stays, apart from a store of Mitts in it.
    target_dir: PathBuf,
    workspace: Option<PathBuf>,
}

/// A unit made ready: the arguments to record, and the variables to compile it with that are not as the builder set them.
struct Kept {
    recorded: Vec<String>,
    vars: Vec<(String, String)>,
}

impl Keep {
    pub(crate) fn from_process_env() -> Option<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        Some(Self {
            dir: var(KEEP_DIR_ENV)?.into(),
            run: var(KEEP_RUN_ENV)?,
            build: var(KEEP_BUILD_ENV).unwrap_or_default(),
            given: var(GIVEN_ENV)?,
            target_dir: var("CARGO_TARGET_DIR")?.into(),
            workspace: var("RIDX_WORKSPACE_ROOT").map(PathBuf::from),
        })
    }

    /// Keeps what the unit `args` is compiled from, has `args`, `env` and the process name it there, and returns the
    /// arguments to record.
    pub(crate) fn unit(&self, args: &mut Vec<String>, env: &mut DriverEnv) -> Vec<String> {
        let kept = self.prepare(args, env, std::env::vars_os().collect());
        for (name, value) in kept.vars {
            // The compiler's threads do not run yet.
            std::env::set_var(name, value);
        }
        kept.recorded
    }

    fn prepare(&self, args: &mut Vec<String>, env: &mut DriverEnv, vars: Vec<(OsString, OsString)>) -> Kept {
        let mut set = Vec::new();
        let package = env.manifest_dir.clone();
        drop_builders_remaps(args, &[package.as_deref(), self.workspace.as_deref()]);
        // A dynamic library on macOS holds the path it was linked at, another one in each run, and Mitts names a crate
        // after what it is compiled against: those behind a macro had other names, and another index, after each run.
        if cfg!(target_os = "macos") && values_of(args, "--crate-type").any(|kind| kind == "proc-macro") {
            args.push(NO_PATH_IN_LIBRARY.to_string());
        }
        if let Some(out) = env.build_out_dir.clone().filter(|out| self.goes(out) && out.is_dir()) {
            match self.keep_out_dir(&out, args, package.as_deref()) {
                Ok((kept, moved)) => {
                    for arg in args.iter_mut() {
                        if let Some(now) = moved.replaced(arg) {
                            *arg = now;
                        }
                    }
                    let name_it = vars.iter().filter_map(|(name, value)| Some((name.to_str()?, moved.replaced(value.to_str()?)?)));
                    set.extend(name_it.filter(|(name, _)| !of_the_builder(name)).map(|(name, now)| (name.to_string(), now)));
                    env.build_out_dir = Some(kept);
                }
                Err(e) => eprintln!("warning: ridx: could not keep the files of {}: {e}", out.display()),
            }
        }
        // No file of the build says which variables the unit's build script set.
        let named = vars.iter().find(|(name, _)| name == UNIT_ENV).and_then(|(_, value)| value.to_str()).unwrap_or_default().to_string();
        let added = added_env(&self.given, vars).into_iter().filter(|name| !of_the_builder(name));
        set.push((UNIT_ENV.to_string(), std::iter::once(named).filter(|named| !named.is_empty()).chain(added).collect::<Vec<_>>().join(",")));

        let mut recorded = args.clone();
        // One directory for each of a build: another run has other libraries under the same names, and so has the check of targets behind
        // features in this one.
        let place = |dir: &Path| self.dir.join("libs").join(format!("{:016x}", fnv1a_64(format!("{}\0{}\0{}", self.run, self.build, dir.display()).as_bytes())));
        if let Err(e) = libraries::keep(&mut recorded, place, |dir| self.goes(dir) && !is_shared_store(dir)) {
            eprintln!("warning: ridx: could not keep the libraries of this crate: {e}");
            recorded = args.clone();
        }
        if package.is_some_and(|package| !crate::metadata::is_immutable_package(&package)) {
            if let Err(e) = self.names().give(&mut recorded, &self.dir) {
                eprintln!("warning: ridx: could not name the libraries of this crate: {e}");
            }
        }
        Kept { recorded, vars: set }
    }

    fn names(&self) -> Names {
        Names(self.dir.join("names").join(&self.run))
    }

    /// Tells the units that use the library of the workspace compiled with `args` what `recorded` calls it.
    pub(crate) fn compiled(&self, args: &[String], recorded: &[String]) {
        self.names().note(args, recorded);
    }

    /// Whether the builder deletes `path`. It names what is its own by full paths.
    fn goes(&self, path: &Path) -> bool {
        path.is_absolute() && (is_in_own_store(path) || !is_within(path, &self.target_dir))
    }

    /// Keeps the directory `out` a build script of `package` wrote, and returns where, and what names it now. Cargo runs
    /// the script once for the units that differ in nothing it is told; so they have one directory here, as the first of
    /// this run found it.
    fn keep_out_dir(&self, out: &Path, args: &[String], package: Option<&Path>) -> io::Result<(PathBuf, MovedPath)> {
        let mut told: Vec<&str> = values_of(args, "--cfg").filter(|cfg| cfg.starts_with("feature=")).collect();
        told.extend(codegen_values(args).filter(|option| ["opt-level=", "debuginfo=", "debug-assertions="].iter().any(|name| option.starts_with(name))));
        told.sort_unstable();
        told.push(value_of(args, "--target").unwrap_or_default());
        let package = package.unwrap_or(Path::new(""));
        let key = fnv1a_64(format!("{}\0{}", package.display(), told.join("\0")).as_bytes());
        let of_script = self.dir.join("build").join(format!("{}-{key:016x}", package.file_name().unwrap_or_default().to_string_lossy()));
        let kept = of_script.join("out");
        let moved = MovedPath::new(out, &kept);

        fs::create_dir_all(&of_script)?;
        let _lock = lock(&of_script)?;
        let run = of_script.join(".run");
        if !kept.is_dir() || fs::read_to_string(&run).ok().as_ref() != Some(&self.run) {
            let _ = fs::remove_file(&run);
            mirror::mirror(out, &kept, &moved)?;
            fs::write(&run, &self.run)?;
        }
        Ok((kept, moved))
    }

    /// Leaves the source `stand_in` compiled for a crate where `ridx index` looks for such, with the dep-info that names it.
    pub(crate) fn stand_in(&self, source: &Path) {
        let name = source.file_name().unwrap_or_default().to_string_lossy();
        let Some(unit) = name.strip_prefix(STAND_IN_PREFIX).and_then(|name| name.strip_suffix(".rs")).filter(|_| self.goes(source)) else { return };
        let _ = fs::create_dir_all(&self.dir).and_then(|()| fs::copy(source, self.dir.join(&*name))).and_then(|_| fs::write(self.dir.join(format!("{unit}.d")), &*name));
    }
}

/// Has the other units of the run wait to change `dir` until the file is dropped. On a file system without locks they do
/// not, and write the same files.
fn lock(dir: &Path) -> io::Result<fs::File> {
    let file = fs::File::options().create(true).truncate(false).write(true).open(dir.join(".lock"))?;
    let _ = file.lock();
    Ok(file)
}

fn of_the_builder(name: &str) -> bool {
    OF_THE_BUILDER.iter().any(|other| other.eq_ignore_ascii_case(name))
}

/// The store Mitts shares between projects and keeps, in the versions that name it to rustc.
fn is_shared_store(dir: &Path) -> bool {
    !is_in_own_store(dir) && dir.file_name().is_some_and(|name| name == "artifacts" || name == "artifacts-meta")
}

/// Mitts compiles a crate of the workspace whose results it caches in a store inside the target directory, and leaves
/// neither the unit's directory there nor an earlier version of a library. Beside it are the libraries of the last build alone, and
/// targets behind features have builds of their own.
fn is_in_own_store(path: &Path) -> bool {
    path.components().any(|part| part.as_os_str() == ".mitts-store" || part.as_os_str() == ".mitts-deps")
}

fn is_within(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir) || ridx_format::canonicalize_best_effort(path).starts_with(ridx_format::canonicalize_best_effort(dir))
}

/// Drops the names Mitts has rustc tell for the paths of the unit: `/mitts/out/gen/made.rs` is no file, a path from the
/// root of the workspace is what the index makes of it anyway, and of a unit that remaps paths no diagnostic is told. The
/// user's own stay. `here`: the package, and the workspace.
fn drop_builders_remaps(args: &mut Vec<String>, here: &[Option<&Path>]) {
    const FLAG: &str = "--remap-path-prefix";
    let out_dir = value_of(args, "--out-dir").map(PathBuf::from);
    let is_builders = |remap: &str| {
        let Some((from, to)) = remap.rsplit_once('=') else { return false };
        let from = Path::new(from);
        to.starts_with("/mitts/") || out_dir.as_deref() == Some(from) || (to.is_empty() && here.iter().flatten().any(|dir| is_within(dir, from)))
    };
    let mut all = std::mem::take(args).into_iter();
    while let Some(arg) = all.next() {
        if arg == FLAG {
            let Some(remap) = all.next() else { continue };
            if !is_builders(&remap) {
                args.extend([arg, remap]);
            }
        } else if !arg.strip_prefix(FLAG).and_then(|rest| rest.strip_prefix('=')).is_some_and(is_builders) {
            args.push(arg);
        }
    }
}

#[cfg(test)]
#[path = "tests/keep.rs"]
mod tests;
