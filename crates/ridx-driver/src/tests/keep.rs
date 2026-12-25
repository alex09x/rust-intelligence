/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A unit of a build with Mitts is compiled from files that stay, and recorded so.

use super::*;

/// A workspace with the package `gen`, a store of Mitts, and the stage it compiles a unit in, where the build script of
/// `gen` wrote `made.rs`.
struct Build {
    root: PathBuf,
    keep: Keep,
}

impl Build {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ridx_keep_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("w/gen/src")).unwrap();
        fs::create_dir_all(root.join("store/deps-1")).unwrap();
        let (workspace, target_dir) = (root.join("w"), root.join("w/target"));
        let keep = Keep { dir: target_dir.join("kept"), run: "1".into(), build: "1".into(), given: String::new(), target_dir, workspace: Some(workspace) };
        Self { root, keep }
    }

    fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.root.clone(), |path, part| path.join(part))
    }

    /// The variables and arguments of a unit compiled in `stage`, whose build script wrote `made` there.
    fn unit(&self, stage: &str, made: &str, more: &[&str]) -> (Vec<String>, DriverEnv, Vec<(OsString, OsString)>) {
        let (stage, workspace) = (self.path(stage), self.path("w"));
        let out = stage.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("made.rs"), made).unwrap();
        let remap = |from: &Path, to: &str| format!("--remap-path-prefix={}={to}", from.display());
        let own = [
            "ridx-driver".to_string(),
            "--crate-name".to_string(),
            "gen".to_string(),
            "--out-dir".to_string(),
            stage.display().to_string(),
            remap(&workspace, ""),
            remap(&stage, "/mitts/out/gen"),
            remap(&out, "/mitts/out/gen"),
            "-L".to_string(),
            format!("native={}", out.display()),
            "-L".to_string(),
            format!("dependency={}", self.path("store/deps-1").display()),
        ];
        let mut env = DriverEnv::for_test(self.path("index"));
        env.manifest_dir = Some(self.path("w/gen"));
        env.build_out_dir = Some(out.clone());
        let vars = [("OUT_DIR", out.display().to_string()), ("MADE", out.join("made.rs").display().to_string()), ("LD_LIBRARY_PATH", out.display().to_string())];
        (own.into_iter().chain(more.iter().map(|arg| arg.to_string())).collect(), env, vars.map(|(name, value)| (name.into(), value.into())).to_vec())
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Mitts has the units it caches of the workspace's crates, those of `ridx index`'s pass over targets behind a feature, in
/// a store inside the target directory, and since 0.6 the libraries of the last build beside it.
#[test]
fn test_what_goes_from_the_target_directory_is_kept_too() {
    for (name, libraries) in [("own_store", ".mitts-store/cas/artifacts-meta"), ("own_libraries", ".mitts-deps")] {
        let build = Build::new(name);
        let (stage, libraries) = ("w/target/debug/.mitts-store/cas/tmp/stage-1", build.path(&format!("w/target/debug/{libraries}")));
        fs::create_dir_all(&libraries).unwrap();
        fs::write(libraries.join("liba-1.rmeta"), "a").unwrap();
        let (mut args, mut env, vars) = build.unit(stage, "fn made() {}\n", &["--extern", &format!("a={}", libraries.join("liba-1.rmeta").display())]);
        let kept = build.keep.prepare(&mut args, &mut env, vars);
        fs::remove_dir_all(build.path("w/target/debug")).unwrap();

        assert_eq!(fs::read_to_string(env.build_out_dir.unwrap().join("made.rs")).unwrap(), "fn made() {}\n");
        assert_eq!(fs::read_to_string(kept.recorded.last().unwrap().strip_prefix("a=").unwrap()).unwrap(), "a");
    }
}

#[test]
fn test_a_unit_is_compiled_from_files_that_stay_and_recorded_so() {
    let build = Build::new("unit");
    fs::write(build.path("store/deps-1/liba-1.rmeta"), "a").unwrap();
    let (mut args, mut env, vars) = build.unit("stage", "fn made() {}\n", &[]);
    let kept = build.keep.prepare(&mut args, &mut env, vars);
    fs::remove_dir_all(build.path("stage")).unwrap();
    fs::remove_dir_all(build.path("store")).unwrap();

    let out = env.build_out_dir.unwrap();
    assert!(out.starts_with(build.path("w/target/kept/build")), "{out:?}");
    assert_eq!(fs::read_to_string(out.join("made.rs")).unwrap(), "fn made() {}\n");
    let var = |name: &str| kept.vars.iter().find(|(n, _)| n == name).map(|(_, value)| value.as_str());
    assert_eq!(var("OUT_DIR").map(Path::new), Some(out.as_path()));
    assert_eq!(var("MADE").map(Path::new), Some(out.join("made.rs").as_path()), "it is in `out`");
    assert_eq!(var("LD_LIBRARY_PATH"), None, "the compiler started with it");
    assert_eq!(var(UNIT_ENV), Some("OUT_DIR,MADE"));

    assert!(!args.iter().any(|arg| arg.starts_with("--remap-path-prefix")), "{args:?}");
    let native = format!("native={}", out.display());
    assert!(args.contains(&native) && kept.recorded.contains(&native));
    assert!(args.contains(&format!("dependency={}", build.path("store/deps-1").display())), "compiled with what the builder passed");
    let libraries = kept.recorded.last().unwrap().strip_prefix("dependency=").unwrap();
    assert!(Path::new(libraries).starts_with(build.path("w/target/kept/libs")), "{libraries}");
    assert_eq!(fs::read_to_string(Path::new(libraries).join("liba-1.rmeta")).unwrap(), "a");
}

/// Mitts runs a build script for the library and for its tests; Cargo runs it once.
#[test]
fn test_the_units_of_a_run_share_what_the_build_script_wrote() {
    let mut build = Build::new("share");
    let text = |build: &Build, stage: &str, made: &str, more: &[&str]| {
        let (mut args, mut env, vars) = build.unit(stage, made, more);
        build.keep.prepare(&mut args, &mut env, vars);
        let out = env.build_out_dir.unwrap();
        (fs::read_to_string(out.join("made.rs")).unwrap(), out)
    };
    let library = text(&build, "stage-1", "first", &["-C", "opt-level=0"]);
    assert_eq!(library.0, "first");
    assert_eq!(text(&build, "stage-2", "second", &["-Copt-level=0", "--test"]), library);
    // Told something else, it may write something else.
    for told in [["--cfg", "feature=\"x\""], ["--target", "wasm32-unknown-unknown"], ["-C", "opt-level=3"]] {
        let other = text(&build, "stage-3", "other", &told);
        assert!(other.0 == "other" && other.1 != library.1, "{told:?}");
    }
    build.keep.run = "2".into();
    assert_eq!(text(&build, "stage-4", "third", &["-C", "opt-level=0"]), ("third".to_string(), library.1), "of the next run");
}

#[test]
fn test_what_cargo_keeps_is_left_where_it_is() {
    let build = Build::new("cargo");
    let (stage, deps) = ("w/target/debug/build/gen-1", build.path("w/target/debug/deps"));
    fs::create_dir_all(&deps).unwrap();
    fs::write(deps.join("liba-1.rmeta"), "a").unwrap();
    let (args, env, vars) = build.unit(stage, "fn made() {}\n", &["--extern", &format!("a={}", deps.join("liba-1.rmeta").display())]);
    let mut args: Vec<String> = args.into_iter().filter(|arg| !arg.starts_with("--remap") && !arg.contains("deps-1")).collect();
    let (given, mut now) = (args.clone(), env.clone());
    let kept = build.keep.prepare(&mut args, &mut now, vars);
    assert_eq!((&args, &kept.recorded, now.build_out_dir), (&given, &given, env.build_out_dir));
    assert!(!build.path("w/target/kept").exists());
}

#[test]
fn test_a_library_of_macros_does_not_hold_where_it_was_linked() {
    let build = Build::new("macros");
    let told = |more: &[&str]| {
        let (mut args, mut env, vars) = build.unit("stage", "", more);
        build.keep.prepare(&mut args, &mut env, vars);
        args.iter().any(|arg| arg == NO_PATH_IN_LIBRARY)
    };
    assert_eq!([told(&["--crate-type", "proc-macro"]), told(&["--crate-type=proc-macro"])], [cfg!(target_os = "macos"); 2]);
    assert!(!told(&["--crate-type", "lib"]) && !told(&["--test"]));
}

#[test]
fn test_variables_the_builder_added_are_named_for_the_record() {
    let build = Build::new("vars");
    let vars = |vars: &[(&str, &str)]| vars.iter().map(|(name, value)| (OsString::from(name), OsString::from(value))).collect::<Vec<_>>();
    let keep = Keep { given: ridx_format::describe_env(vars(&[("HOME", "/h"), ("TOKEN", "secret"), ("MODE", "a"), (UNIT_ENV, "FROM_CONFIG")])), ..build.keep.clone() };
    let now = [("HOME", "/h"), ("TOKEN", "secret"), ("MODE", "b"), ("FROM_SCRIPT", "1"), ("CARGO_MAKEFLAGS", "-j"), ("RUSTC", "/r"), ("Path", "/bin"), (UNIT_ENV, "FROM_CONFIG")];
    let mut env = DriverEnv::for_test(build.path("index"));
    let kept = keep.prepare(&mut vec!["ridx-driver".to_string()], &mut env, vars(&now));
    assert_eq!(kept.vars, [(UNIT_ENV.to_string(), "FROM_CONFIG,MODE,FROM_SCRIPT".to_string())]);
}

#[test]
fn test_only_the_builders_names_for_paths_are_dropped() {
    let build = Build::new("remaps");
    let (package, workspace, stage) = (build.path("w/gen"), build.path("w"), build.path("stage"));
    let left = |args: &[String]| {
        let mut args: Vec<String> = ["ridx-driver", "--out-dir", &stage.display().to_string()].map(String::from).into_iter().chain(args.iter().cloned()).collect();
        drop_builders_remaps(&mut args, &[Some(&package), Some(&workspace)]);
        args.split_off(3)
    };
    let (workspace, stage) = (workspace.display(), stage.display());
    let builders = [
        format!("--remap-path-prefix={workspace}/="),
        format!("--remap-path-prefix={workspace}="),
        format!("--remap-path-prefix={stage}/x=/mitts/out/gen"),
        format!("--remap-path-prefix={stage}={workspace}/target/debug/deps"),
        "--remap-path-prefix".to_string(),
        "/registry/a-1=/mitts/registry/a-1".to_string(),
    ];
    assert_eq!(left(&builders), Vec::<String>::new());
    let users = ["--remap-path-prefix=/home/me=/src", "--remap-path-prefix", "/other=", "--cfg", "a=/mitts/b"].map(String::from);
    assert_eq!(left(&users), users);
}
