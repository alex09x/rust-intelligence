use super::*;
use serde_json::json;
use std::collections::BTreeMap;

/// A workspace with an index of nothing so far.
struct Ws {
    dir: tempfile::TempDir,
    graph: ResolvedFeatureGraph,
    failed_scripts: HashSet<String>,
    notes: Notes,
}

impl Ws {
    /// The packages, each with its targets as `kind name root`, and with what it needs. A dependency of its tests has a `+`, one of its
    /// build script a `-`.
    fn new(packages: &[(&str, &[&str], &[&str])]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path());
        let mut nodes = BTreeMap::new();
        for (name, targets, needs) in packages {
            let package = root.join(name);
            fs::create_dir_all(&package).unwrap();
            let target = |target: &&str| {
                let [kind, name, file] = Vec::from_iter(target.split(' ')).try_into().unwrap();
                let (kind, off) = kind.strip_suffix('-').map_or((kind, false), |kind| (kind, true));
                let kind = TargetKind::parse(kind).unwrap();
                fs::write(package.join(file), "").unwrap();
                let test = !off && matches!(kind, TargetKind::Lib | TargetKind::Bin | TargetKind::Test);
                PackageTarget { name: name.into(), kind, src: package.join(file), test, required_features: vec![] }
            };
            let node = ResolvedPackageNode {
                id: name.to_string(),
                name: name.to_string(),
                crate_name: name.replace('-', "_"),
                version: "0.1.0".into(),
                feature_key: name.to_string(),
                is_workspace_member: !targets.is_empty(),
                enabled_features: vec![],
                normal_or_build_deps: needs.iter().filter(|need| !need.starts_with('+')).map(|need| need.trim_start_matches('-').to_string()).collect(),
                all_deps: needs.iter().map(|need| need.trim_start_matches(['+', '-']).to_string()).collect(),
                build_deps: needs.iter().filter_map(|need| need.strip_prefix('-')).map(str::to_string).collect(),
                feature_activated_deps: vec![],
                targets: targets.iter().map(target).collect(),
                manifest_dir: package.clone(),
            };
            nodes.insert(name.to_string(), node);
        }
        let active_ids = nodes.keys().cloned().collect();
        let graph = ResolvedFeatureGraph { effective_target: String::new(), host_triple: None, nodes, active_ids, crate_features: BTreeMap::new() };
        fs::create_dir_all(root.join("deps")).unwrap();
        let notes = Notes::start(&root);
        Self { dir, graph, failed_scripts: HashSet::new(), notes }
    }

    /// What the driver says of `target`, `package kind name root` with a `+` for its unit tests.
    fn record(&self, target: &str) -> Value {
        let (target, tests) = target.strip_suffix('+').map_or((target, false), |target| (target, true));
        let [package, kind, name, file] = Vec::from_iter(target.split(' ')).try_into().unwrap();
        let package = &self.graph.nodes[package].manifest_dir;
        let args = if tests || kind == "test" { vec!["--test", file] } else { vec![file] };
        json!({ "name": name.replace('-', "_"), "target_kind": kind, "source_root": package, "compiler_args": args, "is_dependency": false })
    }

    fn index(&self, targets: &[&str]) {
        for target in targets {
            let deps = self.dir.path().join("deps");
            let (index, mut record) = (deps.join(target.replace([' ', '.'], "_") + ".ridx"), self.record(target));
            fs::write(&index, "").unwrap();
            record["object_path"] = json!(index);
            fs::write(index.with_extension("json"), record.to_string()).unwrap();
        }
    }

    fn fail(&self, targets: &[&str]) {
        self.fail_in(&self.notes.0, targets);
    }

    fn fail_in(&self, dir: &Path, targets: &[&str]) {
        for target in targets {
            fs::write(dir.join(target.replace([' ', '.'], "_") + ".json"), self.record(target).to_string()).unwrap();
        }
    }

    fn run(&self) -> Run<'_> {
        Run { graph: &self.graph, package: None, failed_scripts: &self.failed_scripts, stand_ins: &[], is_told: true, without_scripts: false }
    }

    /// Each target without an index: `package kind name`, a `+` for its unit tests, the reason, and what it is about.
    fn missing(&self, run: Run) -> Vec<String> {
        let told = |missing: NotIndexed| {
            let needs = if missing.needs.is_empty() { String::new() } else { format!(" {}", missing.needs.join(" ")) };
            format!("{} {} {}{} {:?}{needs}", missing.package, missing.kind, missing.target, if missing.tests { "+" } else { "" }, missing.reason)
        };
        run.not_indexed(&self.dir.path().join("deps"), &self.notes).into_iter().map(told).collect()
    }
}

#[test]
fn a_target_has_no_index_when_what_it_needs_does_not_compile() {
    let app = ["lib my-app lib.rs", "bin my-app main.rs", "test it it.rs", "example ex ex.rs", "bench speed speed.rs"];
    let ws =
        Ws::new(&[("base", &["lib base lib.rs"], &[]), ("my-app", &app, &["base", "+helper"]), ("helper", &["lib helper lib.rs"], &[]), ("plain", &["lib plain lib.rs"], &[])]);
    ws.index(&["plain lib plain lib.rs", "plain lib plain lib.rs+", "helper lib helper lib.rs", "helper lib helper lib.rs+"]);
    ws.fail(&["base lib base lib.rs", "base lib base lib.rs+"]);
    let of_app =
        |reason: &str| ["lib my-app", "lib my-app+", "bin my-app", "bin my-app+", "test it", "example ex", "bench speed"].map(|target| format!("my-app {target} {reason}"));
    let of_base = ["base lib base DoesNotCompile", "base lib base+ DoesNotCompile"].map(str::to_string);
    assert_eq!(ws.missing(ws.run()), [&of_base[..], &of_app("Dependency base")[..]].concat());

    // The library of the package itself. Its own unit tests do not use it.
    ws.index(&["base lib base lib.rs", "base lib base lib.rs+"]);
    let ws = Ws { notes: Notes::start(ws.dir.path()), ..ws };
    ws.fail(&["my-app lib my-app lib.rs", "helper lib helper lib.rs"]);
    let missing = ws.missing(ws.run());
    let expected = ["lib my-app DoesNotCompile", "lib my-app+ Dependency helper", "bin my-app Dependency my-app", "bin my-app+ Dependency helper my-app"];
    assert_eq!(missing[..4], expected.map(|target| format!("my-app {target}")));
    assert!(missing[4..].iter().all(|target| target.ends_with(" Dependency helper my-app")), "{missing:?}");
}

#[test]
fn the_reason_can_be_a_build_script_or_the_platform() {
    let proto = ["lib proto lib.rs", "custom-build build-script-build build.rs"];
    let ws = |scripts: &[&str]| {
        let library = |name: &'static str| [name].map(|name| format!("lib {name} lib.rs"));
        let (user, net, both) = (library("user"), library("net"), library("both"));
        let (user, net, both) = ([user[0].as_str()], [net[0].as_str()], [both[0].as_str()]);
        let mut ws = Ws::new(&[
            ("proto", &proto, &["native-sys"]),
            ("user", &user, &["proto"]),
            ("net", &net, &["io-uring"]),
            ("both", &both, &["net", "proto"]),
            ("native-sys", &[], &[]),
            ("io-uring", &[], &[]),
        ]);
        for package in ws.graph.nodes.values_mut() {
            package.targets.iter_mut().for_each(|target| target.test = false);
        }
        ws.failed_scripts = scripts.iter().map(|id| id.to_string()).collect();
        ws
    };
    // Its own script compiled and failed when it ran.
    let own = ws(&["proto"]);
    own.index(&["proto custom-build build-script-build build.rs", "net lib net lib.rs"]);
    assert_eq!(own.missing(own.run()), ["both lib both BuildScript proto", "proto lib proto BuildScript proto", "user lib user BuildScript proto"]);
    // It does not compile.
    let broken = ws(&[]);
    broken.index(&["net lib net lib.rs", "both lib both lib.rs", "user lib user lib.rs"]);
    broken.fail(&["proto custom-build build-script-build build.rs"]);
    assert_eq!(broken.missing(broken.run()), ["proto lib proto BuildScript proto", "proto custom-build build-script-build DoesNotCompile"]);
    // That of a dependency failed: the one that needs it has not run.
    let native = ws(&["native-sys", "proto"]);
    native.index(&["proto custom-build build-script-build build.rs", "net lib net lib.rs"]);
    assert_eq!(native.missing(native.run()), ["both lib both BuildScript native-sys", "proto lib proto BuildScript native-sys", "user lib user BuildScript native-sys"]);
    // `net` uses a crate for another platform. What it has is indexed, and what uses it was not compiled.
    let platform = ws(&[]);
    let stand_ins = ["io_uring".to_string()];
    platform.index(&["net lib net lib.rs", "proto custom-build build-script-build build.rs", "proto lib proto lib.rs", "user lib user lib.rs"]);
    platform.fail(&["net lib net lib.rs"]);
    assert_eq!(platform.missing(Run { stand_ins: &stand_ins, ..platform.run() }), ["both lib both Platform io-uring"]);
    assert_eq!(platform.missing(platform.run()), ["both lib both Dependency net"]);
    // With errors of another crate too, those can be mended.
    platform.fail(&["proto lib proto lib.rs"]);
    assert_eq!(platform.missing(Run { stand_ins: &stand_ins, ..platform.run() }), ["both lib both Dependency proto"]);
}

#[test]
fn what_fails_with_a_feature_is_no_failure_without_it() {
    let app = ["lib my-app lib.rs", "test- off off.rs", "example behind behind.rs", "example also also.rs"];
    let mut ws = Ws::new(&[("my-app", &app, &[]), ("user", &["lib user lib.rs", "test- off off.rs"], &["my-app"])]);
    ws.graph.nodes.get_mut("my-app").unwrap().targets.iter_mut().skip(2).for_each(|target| target.required_features.push("extra".into()));
    ws.index(&["my-app lib my-app lib.rs", "my-app lib my-app lib.rs+", "user lib user lib.rs", "user lib user lib.rs+"]);
    let (_, dir) = Notes::env_behind_features(&[ws.notes.env()]).unwrap();
    // The library that a check with the feature compiles, and an example that fails by itself.
    ws.fail_in(&dir, &["my-app lib my-app lib.rs", "my-app example also also.rs"]);
    let expected = ["my-app test off LeftOut", "my-app example behind Dependency my-app", "my-app example also DoesNotCompile", "user test off LeftOut"];
    assert_eq!(ws.missing(ws.run()), expected);
}

#[test]
fn a_build_script_has_dependencies_of_its_own() {
    let of_tool = ["bin tool main.rs", "custom-build build-script-build build.rs"];
    let packages: [(&str, &[&str], &[&str]); 3] = [("codegen", &["lib codegen lib.rs"], &[]), ("base", &["lib base lib.rs"], &[]), ("tool", &of_tool, &["-codegen", "base"])];
    let script = |compiled: &[&str], failed: &[&str], is_told: bool| {
        let ws = Ws::new(&packages);
        ws.index(compiled);
        ws.fail(failed);
        ws.missing(Run { is_told, ..ws.run() }).into_iter().find(|target| target.contains("custom-build")).unwrap()
    };
    let (codegen, base) = ("codegen lib codegen lib.rs", "base lib base lib.rs");
    for is_told in [true, false] {
        assert_eq!(script(&[], &[codegen, base], is_told), "tool custom-build build-script-build Dependency codegen");
    }
    // Mitts leaves it out when the program cannot be compiled.
    assert_eq!(script(&[codegen], &[base], false), "tool custom-build build-script-build Dependency base");
    assert_eq!(script(&[codegen], &[base], true), "tool custom-build build-script-build LeftOut");
}

#[test]
fn a_target_that_nothing_keeps_from_compiling_is_left_out() {
    let app = ["lib my-app lib.rs", "test it it.rs", "test- off off.rs", "bench speed speed.rs", "example behind behind.rs", "custom-build build-script-build build.rs"];
    let mut ws = Ws::new(&[("base", &["lib base lib.rs"], &[]), ("my-app", &app, &["base"]), ("other", &["lib other lib.rs", "bin tool tool.rs"], &["base"])]);
    ws.graph.nodes.get_mut("my-app").unwrap().targets[4].required_features.push("extra".into());
    ws.graph.nodes.get_mut("other").unwrap().targets[1].required_features.push("extra".into());
    ws.index(&[
        "base lib base lib.rs",
        "base lib base lib.rs+",
        "my-app lib my-app lib.rs",
        "my-app lib my-app lib.rs+",
        "my-app test it it.rs",
        "other lib other lib.rs",
        "other bin tool tool.rs",
    ]);
    let of_other = ["other lib other+", "other bin tool+"];
    let expected = |bench: &str, script: &str, other: &str| {
        let own = ["test off LeftOut".to_string(), format!("bench speed {bench}"), "example behind Unknown".to_string(), format!("custom-build build-script-build {script}")];
        own.map(|target| format!("my-app {target}")).into_iter().chain(of_other.map(|target| format!("{target} {other}"))).collect::<Vec<_>>()
    };
    // Cargo told all it compiled. A target behind features has a check of its own, and its unit tests have none.
    assert_eq!(ws.missing(ws.run()), expected("LeftOut", "LeftOut", "LeftOut"));
    assert_eq!(ws.missing(Run { is_told: false, ..ws.run() }), expected("Unknown", "Unknown", "Unknown"));
    assert_eq!(ws.missing(Run { is_told: false, without_scripts: true, ..ws.run() }), expected("Unknown", "LeftOut", "Unknown"));
    // An index of one package.
    ws.graph.active_ids.remove("other");
    for package in ["my-app", "my_app", "my-app@0.1.0", "my-app@0.1", "my-app:0.1.0"] {
        assert_eq!(ws.missing(Run { package: Some(package), ..ws.run() }), expected("LeftOut", "LeftOut", "OtherPackage"), "{package}");
    }
    let package = &ws.graph.nodes["my-app"];
    let id = "path+file:///ws/app#my-app@0.1.0";
    assert!(ResolvedPackageNode { id: id.into(), ..package.clone() }.is(id) && !package.is(id));
    assert!(package.is("my-app@0") && !package.is("my-app@0.2") && !package.is("my-app@0.1.00") && !package.is("app"));
    // Of the package it uses, the library was compiled too.
    fs::remove_file(ws.dir.path().join("deps/base_lib_base_lib_rs.ridx")).unwrap();
    fs::remove_file(ws.dir.path().join("deps/base_lib_base_lib_rs+.ridx")).unwrap();
    ws.fail(&["base lib base lib.rs"]);
    let missing = ws.missing(Run { package: Some("my-app"), ..ws.run() });
    assert_eq!(missing[..2], ["base lib base DoesNotCompile", "base lib base+ OtherPackage"]);
}

#[test]
fn the_notes_are_there_for_as_long_as_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join(".failed/of_a_run_that_was_stopped.json");
    fs::create_dir_all(left.parent().unwrap()).unwrap();
    fs::write(&left, "{}").unwrap();
    let notes = Notes::start(dir.path());
    assert!(notes.0.is_dir() && !left.exists());
    assert_eq!(notes.env(), (FAILED_ENV.to_string(), dir.path().join(".failed").display().to_string()));
    drop(notes);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}
