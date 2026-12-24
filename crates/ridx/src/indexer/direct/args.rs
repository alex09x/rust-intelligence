/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Compiler argument sanitization and output directory isolation for direct indexing.

use super::libraries::externs;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Rewrites compiler arguments to prevent mutating Cargo's build directory:
/// - Replaces `--out-dir` with `direct_deps_dir`
/// - Replaces `-o` with `direct_deps_dir/<filename>`
/// - Replaces `-C incremental=...` with `direct_incr_dir`
/// - Replaces `--emit=...` with the kinds of a check (see [`check_emit`])
/// - Prepends `-L dependency=<direct_deps_dir>` so rustc discovers newly emitted workspace .rmeta
/// - Rewrites `--extern <crate>=<path>` for the libraries of `recompiled`, each told by its file (`libraries::file_stem`), to
///   point to the metadata in `direct_deps_dir`, and for any other recorded there to the builder's
/// - Appends `-L dependency=<dir>` for the directory of the builder's library where such a path is replaced
pub fn sanitize_compiler_args_for_direct(args: &[String], direct_deps_dir: &Path, direct_incr_dir: &Path, recompiled: &HashSet<String>) -> Vec<String> {
    let mut new_args = Vec::with_capacity(args.len() + 4);
    let mut emit_replaced = false;
    let mut out_dir_replaced = false;

    // Prepend -L dependency=<direct_deps_dir> so rustc finds newly indexed workspace rmeta
    let direct_search_path = format!("dependency={}", direct_deps_dir.display());
    new_args.push("-L".to_string());
    new_args.push(direct_search_path.clone());
    let of_builder: Vec<PathBuf> = searched_dirs(args).filter(|dir| *dir != direct_deps_dir).map(Path::to_path_buf).collect();

    let mut i = 1; // skip args[0] (which is the driver or rustc binary)
    while i < args.len() {
        let arg = &args[i];

        // Recorded by an earlier direct run: not named a second time.
        if arg == "-L" && args.get(i + 1) == Some(&direct_search_path) {
            i += 2;
            continue;
        }

        if arg == "--out-dir" {
            new_args.push("--out-dir".to_string());
            new_args.push(direct_deps_dir.display().to_string());
            out_dir_replaced = true;
            i += 2;
            continue;
        } else if arg.starts_with("--out-dir=") {
            new_args.push(format!("--out-dir={}", direct_deps_dir.display()));
            out_dir_replaced = true;
            i += 1;
            continue;
        }

        if arg == "-o" && i + 1 < args.len() {
            let file_name = Path::new(&args[i + 1]).file_name().and_then(|s| s.to_str()).unwrap_or("output");
            new_args.push("-o".to_string());
            new_args.push(direct_deps_dir.join(file_name).display().to_string());
            i += 2;
            continue;
        }

        if arg == "-C" && i + 1 < args.len() && args[i + 1].starts_with("incremental=") {
            new_args.push("-C".to_string());
            new_args.push(format!("incremental={}", direct_incr_dir.display()));
            i += 2;
            continue;
        } else if arg.starts_with("-Cincremental=") {
            new_args.push(format!("-Cincremental={}", direct_incr_dir.display()));
            i += 1;
            continue;
        }

        if arg == "--emit" && i + 1 < args.len() {
            new_args.push(check_emit(&args[i + 1]).to_string());
            emit_replaced = true;
            i += 2;
            continue;
        } else if let Some(kinds) = arg.strip_prefix("--emit=") {
            new_args.push(check_emit(kinds).to_string());
            emit_replaced = true;
            i += 1;
            continue;
        }

        if arg == "--extern" && i + 1 < args.len() {
            let next_arg = &args[i + 1];
            let rewritten = rewrite_extern_arg(next_arg, direct_deps_dir, recompiled, &of_builder);
            new_args.push("--extern".to_string());
            new_args.push(rewritten);
            i += 2;
            continue;
        } else if let Some(rest) = arg.strip_prefix("--extern=") {
            let rewritten = rewrite_extern_arg(rest, direct_deps_dir, recompiled, &of_builder);
            new_args.push(format!("--extern={rewritten}"));
            i += 1;
            continue;
        }

        new_args.push(arg.clone());
        i += 1;
    }

    if !out_dir_replaced {
        new_args.push("--out-dir".to_string());
        new_args.push(direct_deps_dir.display().to_string());
    }

    if !emit_replaced {
        new_args.push("--emit=metadata".to_string());
    }

    // The builder may compile that library next, and not this unit. Cargo names the directory of a library only in the
    // `--extern` of the units that use it themselves, and it was not found any more.
    let mut named: Vec<&Path> = of_builder.iter().map(PathBuf::as_path).collect();
    for (_, file) in externs(args) {
        let Some((file, dir)) = file.and_then(|file| Some((file, file.parent()?))) else { continue };
        let is_replaced = dir != direct_deps_dir && file.file_stem().and_then(|stem| stem.to_str()).is_some_and(|stem| recompiled.contains(stem));
        if is_replaced && !named.contains(&dir) {
            named.push(dir);
            new_args.extend(["-L".to_string(), format!("dependency={}", dir.display())]);
        }
    }

    new_args
}

/// What the direct path emits: `metadata`, and `dep-info` when it was recorded, without a path (it goes to the
/// `--out-dir`); nothing that generates code. rustc keys its incremental cache by the kinds: `metadata` alone in place
/// of Cargo's `dep-info,metadata` made it ignore the cache of Cargo's check (prod-code, issue #7).
fn check_emit(recorded: &str) -> &'static str {
    if recorded.split(',').any(|kind| kind.split('=').next() == Some("dep-info")) {
        "--emit=dep-info,metadata"
    } else {
        "--emit=metadata"
    }
}

/// The incremental cache the unit was last compiled with: the last one named, as rustc takes it.
pub fn recorded_incremental_dir(args: &[String]) -> Option<&Path> {
    args.iter()
        .enumerate()
        .filter_map(|(i, arg)| if arg == "-C" { args.get(i + 1).map(String::as_str) } else { arg.strip_prefix("-C") })
        .filter_map(|option| option.strip_prefix("incremental="))
        .next_back()
        .map(Path::new)
}

/// The incremental cache a compile of the unit goes on with: the one of its last compile, Cargo's after a Cargo index,
/// when it is in the `target` of `work_dir`, else `own`. rustc locks a session while it uses it and never rewrites a
/// finished one, and a compile that fails leaves the last finished one in place; but one with other arguments, as far as
/// rustc tracks them, deletes it first. So a unit whose last compile emitted something else than a check does (Cargo
/// links build scripts and procedural macros) has `own` too (issue #97).
pub fn incremental_dir<'a>(args: &'a [String], work_dir: &Path, own: &'a Path) -> &'a Path {
    recorded_incremental_dir(args).filter(|dir| dir.starts_with(work_dir.join("target")) && emits_as_a_check(args)).unwrap_or(own)
}

/// Whether the unit was last compiled emitting what [`check_emit`] has it emit here.
fn emits_as_a_check(args: &[String]) -> bool {
    let kinds: Vec<&str> = args
        .iter()
        .enumerate()
        .filter_map(|(i, arg)| if arg == "--emit" { args.get(i + 1).map(String::as_str) } else { arg.strip_prefix("--emit=") })
        .flat_map(|list| list.split(','))
        .collect();
    kinds.contains(&"metadata") && kinds.iter().all(|kind| matches!(*kind, "metadata" | "dep-info"))
}

/// The output directory the unit was last compiled into: `target/ridx-direct/deps` after a direct compile.
pub fn recorded_out_dir(args: &[String]) -> Option<&Path> {
    args.iter().enumerate().filter_map(|(i, arg)| if arg == "--out-dir" { args.get(i + 1).map(String::as_str) } else { arg.strip_prefix("--out-dir=") }).next_back().map(Path::new)
}

/// The directories where rustc finds the libraries behind those the unit names (`-L dependency=`).
fn searched_dirs(args: &[String]) -> impl Iterator<Item = &Path> {
    let dirs = args.iter().enumerate().filter_map(|(i, arg)| if arg == "-L" { args.get(i + 1).map(String::as_str) } else { arg.strip_prefix("-L") });
    dirs.filter_map(|dir| dir.strip_prefix("dependency=")).map(Path::new)
}

/// The value of an `--extern` with the metadata in `direct_deps_dir` for the library, when it is one of `recompiled`. The
/// unit can have another recorded there: the builder compiled the library since, and not the unit, which stood behind a
/// crate with errors. That library is in one of the directories `of_builder`.
fn rewrite_extern_arg(spec: &str, direct_deps_dir: &Path, recompiled: &HashSet<String>, of_builder: &[PathBuf]) -> String {
    let rewritten = spec.split_once('=').and_then(|(name, file)| {
        let file = Path::new(file);
        let stem = file.file_stem()?.to_str()?;
        let now = if recompiled.contains(stem) {
            direct_deps_dir.join(format!("{stem}.rmeta"))
        } else {
            let of_builder = || of_builder.iter().flat_map(|dir| ["rmeta", "rlib"].map(|kind| dir.join(format!("{stem}.{kind}"))));
            of_builder().find(|there| file.parent() == Some(direct_deps_dir) && there.is_file())?
        };
        Some(format!("{name}={}", now.display()))
    });
    rewritten.unwrap_or_else(|| spec.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_compiler_args_isolates_output_and_incremental() {
        let original = vec![
            "rustc".to_string(),
            "lib.rs".to_string(),
            "--out-dir".to_string(),
            "/target/debug/deps".to_string(),
            "-C".to_string(),
            "incremental=/target/debug/incremental".to_string(),
            "--emit=dep-info,link".to_string(),
        ];
        let deps = Path::new("/target/ridx-direct/deps");
        let incr = Path::new("/target/ridx-direct/incremental");
        let recompiled = HashSet::new();

        let sanitized = sanitize_compiler_args_for_direct(&original, deps, incr, &recompiled);

        assert_eq!(sanitized[0], "-L");
        assert_eq!(sanitized[1], "dependency=/target/ridx-direct/deps");
        assert!(sanitized.contains(&"--out-dir".to_string()));
        assert!(sanitized.contains(&"/target/ridx-direct/deps".to_string()));
        assert!(!sanitized.contains(&"/target/debug/deps".to_string()));
        assert!(sanitized.contains(&"incremental=/target/ridx-direct/incremental".to_string()));
        assert!(!sanitized.contains(&"incremental=/target/debug/incremental".to_string()));
        assert!(sanitized.contains(&"--emit=dep-info,metadata".to_string()));
        assert!(!sanitized.contains(&"--emit=dep-info,link".to_string()));
    }

    /// prod-code, issue #7: `--emit=metadata` in place of Cargo's `--emit=dep-info,metadata` made rustc ignore the
    /// incremental cache of Cargo's check ("differing commandline arguments").
    #[test]
    fn test_sanitize_compiler_args_emits_the_kinds_of_a_check() {
        let emit = |recorded: &[&str]| {
            let args: Vec<String> = ["rustc", "lib.rs"].iter().chain(recorded).map(|a| a.to_string()).collect();
            let sanitized = sanitize_compiler_args_for_direct(&args, Path::new("/d"), Path::new("/i"), &HashSet::new());
            sanitized.into_iter().filter(|a| a.starts_with("--emit")).collect::<Vec<_>>()
        };
        assert_eq!(emit(&["--emit=dep-info,metadata"]), ["--emit=dep-info,metadata"], "as Cargo's check records it");
        assert_eq!(emit(&["--emit", "dep-info,metadata"]), ["--emit=dep-info,metadata"]);
        assert_eq!(emit(&["--emit=dep-info=/target/debug/deps/w.d,link"]), ["--emit=dep-info,metadata"], "no path into Cargo's directory");
        assert_eq!(emit(&["--emit=metadata"]), ["--emit=metadata"]);
        assert_eq!(emit(&["--emit=asm,dep-info,obj"]), ["--emit=dep-info,metadata"], "no code generation");
        assert_eq!(emit(&[]), ["--emit=metadata"]);
    }

    /// The sidecar of a unit compiled here records the sanitized arguments, so each run added one more `-L` of the
    /// direct search path to them, without limit.
    #[test]
    fn test_sanitize_compiler_args_names_the_direct_search_path_once() {
        let mut args: Vec<String> = ["rustc", "lib.rs", "-L", "dependency=/target/debug/deps"].map(String::from).to_vec();
        let (deps, incr) = (Path::new("/d"), Path::new("/i"));
        for _ in 0..3 {
            // As the driver records them: its own name first, then the arguments it was given.
            args = std::iter::once("driver".to_string()).chain(sanitize_compiler_args_for_direct(&args, deps, incr, &HashSet::new())).collect();
        }
        let paths: Vec<&str> = args.windows(2).filter(|w| w[0] == "-L").map(|w| w[1].as_str()).collect();
        let direct = format!("dependency={}", deps.display());
        assert_eq!(paths, [direct.as_str(), "dependency=/target/debug/deps"]);
    }

    #[test]
    fn test_recorded_incremental_dir() {
        let dir = |recorded: &[&str]| {
            let args: Vec<String> = recorded.iter().map(|a| a.to_string()).collect();
            recorded_incremental_dir(&args).map(Path::to_path_buf)
        };
        assert_eq!(dir(&["-C", "debuginfo=2", "-C", "incremental=/w/target/inc"]), Some("/w/target/inc".into()));
        assert_eq!(dir(&["-Cincremental=/w/target/inc"]), Some("/w/target/inc".into()));
        assert_eq!(dir(&["-C", "incremental=/first", "-Cincremental=/last"]), Some("/last".into()), "rustc takes the last");
        assert_eq!(dir(&["-C", "debuginfo=2"]), None);
    }

    /// Issue #97: a compile emitting other kinds deletes the cache, Cargo's of a build script or a procedural macro.
    #[test]
    fn test_incremental_dir_is_the_recorded_one_only_where_the_compile_emits_the_same() {
        let dir = |emit: &[&str], cache: &str| {
            let args: Vec<String> = ["rustc", "lib.rs", "-C", cache].iter().chain(emit).map(|a| a.to_string()).collect();
            incremental_dir(&args, Path::new("/w"), Path::new("/own")).to_path_buf()
        };
        let cargo = "incremental=/w/target/inc";
        assert_eq!(dir(&["--emit=dep-info,metadata"], cargo), Path::new("/w/target/inc"), "Cargo's check");
        assert_eq!(dir(&["--emit", "metadata"], cargo), Path::new("/w/target/inc"));
        assert_eq!(dir(&["--emit=dep-info,metadata"], "incremental=/elsewhere/inc"), Path::new("/own"), "outside the workspace");
        assert_eq!(dir(&["--emit=dep-info,link"], cargo), Path::new("/own"));
        assert_eq!(dir(&["--emit=dep-info,metadata,link"], cargo), Path::new("/own"));
        assert_eq!(dir(&["--emit=dep-info=/w/target/w.d,metadata"], cargo), Path::new("/own"), "rustc tracks the path");
        assert_eq!(dir(&[], cargo), Path::new("/own"), "linked by default");
    }

    // Unix: the expected arguments spell Unix paths; Windows joins them with `\`.
    #[cfg(unix)]
    #[test]
    fn test_sanitize_compiler_args_rewrites_recompiled_externs() {
        let original = vec![
            "rustc".to_string(),
            "src/main.rs".to_string(),
            "--extern".to_string(),
            "serde=/old/target/debug/deps/libserde-123.rmeta".to_string(),
            "--extern=syn=/old/target/debug/deps/libsyn-456.rmeta".to_string(),
            "--extern".to_string(),
            "noprelude:serde_core=/old/target/debug/deps/libserde_core-789.rmeta".to_string(),
        ];
        let deps = Path::new("/target/ridx-direct/deps");
        let incr = Path::new("/target/ridx-direct/incremental");
        // One `syn` was compiled again, the one this unit does not use.
        let recompiled = ["libserde-123", "libserde_core-789", "libsyn-000"].map(String::from).into();

        let sanitized = sanitize_compiler_args_for_direct(&original, deps, incr, &recompiled);

        assert!(sanitized.contains(&"serde=/target/ridx-direct/deps/libserde-123.rmeta".to_string()));
        assert!(sanitized.contains(&"--extern=syn=/old/target/debug/deps/libsyn-456.rmeta".to_string()));
        assert!(sanitized.contains(&"noprelude:serde_core=/target/ridx-direct/deps/libserde_core-789.rmeta".to_string()));
    }

    /// A unit behind a crate with errors has the library a run without the builder compiled, and the builder compiled that
    /// library since. The unit was compiled against the one before when the errors were gone.
    #[test]
    fn test_a_library_the_builder_compiled_since_is_the_builders() {
        let dir = tempfile::tempdir().unwrap();
        let (direct, builder) = (dir.path().join("direct"), dir.path().join("builder"));
        std::fs::create_dir_all(&builder).unwrap();
        for file in ["libbase-1.rmeta", "libmacros-1.rlib"] {
            std::fs::write(builder.join(file), "").unwrap();
        }
        let given = |file: &str, recompiled: &[&str]| {
            let recompiled = recompiled.iter().map(|file| file.to_string()).collect();
            let args = ["rustc", "lib.rs", "-L", &format!("dependency={}", builder.display()), "--extern", &format!("it={}", direct.join(file).display())].map(str::to_string);
            let args = sanitize_compiler_args_for_direct(&args, &direct, Path::new("/i"), &recompiled);
            args.into_iter().find_map(|arg| arg.strip_prefix("it=").map(PathBuf::from)).unwrap()
        };
        assert_eq!(given("libbase-1.rmeta", &[]), builder.join("libbase-1.rmeta"));
        assert_eq!(given("libbase-1.rmeta", &["libbase-1"]), direct.join("libbase-1.rmeta"));
        assert_eq!(given("libmacros-1.rmeta", &[]), builder.join("libmacros-1.rlib"));
        assert_eq!(given("libgone-1.rmeta", &[]), direct.join("libgone-1.rmeta"), "there is no other");
    }

    /// Cargo gives a unit `-L` only for the libraries behind those it names. One compiled here since, and then by Cargo, was
    /// taken from here: next to what the other libraries were compiled against, "found crates with colliding StableCrateId".
    #[test]
    fn test_the_directory_of_a_replaced_library_stays_named() {
        let dir = tempfile::tempdir().unwrap();
        let (direct, builder) = (dir.path().join("direct"), dir.path().join("build/base/1f/out"));
        std::fs::create_dir_all(&builder).unwrap();
        std::fs::write(builder.join("libbase-1.rmeta"), "").unwrap();
        let mut args = ["driver", "lib.rs", "--extern", &format!("base={}", builder.join("libbase-1.rmeta").display()), "--extern", "std"].map(str::to_string).to_vec();
        let mut run = |recompiled: &[&str]| {
            let recompiled = recompiled.iter().map(|file| file.to_string()).collect();
            let given = sanitize_compiler_args_for_direct(&args, &direct, Path::new("/i"), &recompiled);
            args = std::iter::once("driver".to_string()).chain(given).collect();
            let library = args.iter().find_map(|arg| arg.strip_prefix("base=").map(PathBuf::from)).unwrap();
            (library.parent().unwrap().to_path_buf(), searched_dirs(&args).filter(|dir| *dir == builder).count())
        };
        assert_eq!(run(&[]), (builder.clone(), 0));
        assert_eq!(run(&["libbase-1"]), (direct.clone(), 1));
        assert_eq!(run(&["libbase-1"]), (direct.clone(), 1), "once");
        assert_eq!(run(&[]), (builder.clone(), 1), "the builder compiled it since");
    }

    /// The unit was compiled against the library of the build before, as its name for it is not the crate's.
    #[cfg(unix)]
    #[test]
    fn test_sanitize_compiler_args_rewrites_a_renamed_library_to_its_metadata() {
        let original = vec!["rustc".to_string(), "src/main.rs".to_string(), "--extern".to_string(), "mine=/old/target/debug/deps/libmy_crate-abc.rlib".to_string()];
        let deps = Path::new("/target/ridx-direct/deps");
        let incr = Path::new("/target/ridx-direct/incremental");

        let sanitized = sanitize_compiler_args_for_direct(&original, deps, incr, &HashSet::from(["libmy_crate-abc".to_string()]));

        assert!(sanitized.contains(&"mine=/target/ridx-direct/deps/libmy_crate-abc.rmeta".to_string()));
    }
}
