/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

/// An operating system this one is not.
fn other_os() -> &'static str {
    if std::env::consts::OS == "linux" {
        "windows"
    } else {
        "linux"
    }
}

fn at(text: &str, needle: &str) -> usize {
    text.find(needle).unwrap()
}

/// An import in a Linux-only module, of a function of compiled code, gave nothing either: it goes to the index's
/// definitions of the name, one per place though every binary compiling the module has its own copy, in the module the
/// import names when several modules have one.
#[test]
fn test_names_of_compiled_code_in_inactive_code_go_to_their_definitions() {
    assert_eq!(name_and_qualifier("use crate::server::metrics::frame_seen;", 34), Some(("frame_seen".into(), vec!["server".into(), "metrics".into()])));
    assert_eq!(name_and_qualifier("    let x: AppResult<()> = f();", 13), Some(("AppResult".into(), vec![])));
    assert_eq!(name_and_qualifier("use super::{a, buffers};", 18), Some(("buffers".into(), vec![])));
    for col in [19, 20, 21, 23, 25] {
        assert_eq!(name_and_qualifier("use crate::r#gen::r#type;", col), Some(("r#type".into(), vec!["gen".into()])), "names written with `r#`, column {col}");
    }
    let import = "use crate::r#gen::{r#type::r#made};\n";
    assert_eq!(use_prefix(import, import.find("r#made").unwrap()), Some(vec!["gen".into(), "r#type".into()]));
    let import = "use crate::server::{\n    metrics::{\n        frame_seen, records_seen,\n    },\n    pool::get,\n};\nfn f() { use_it(); }\n";
    let path = |needle: &str| use_prefix(import, import.find(needle).unwrap());
    assert_eq!(path("records_seen"), Some(vec!["server".into(), "metrics".into()]), "the groups around it, opened");
    assert_eq!(path("get"), Some(vec!["server".into(), "pool".into()]));
    assert_eq!(path("use_it"), None, "outside a `use`");
    let found = |path: &str, file: &str, line: u32| Found { path: path.into(), file: file.into(), start: (line, 8), end: (line, 21) };
    let all = vec![
        found("bin_a::server::metrics::frame_seen", "/w/src/server/metrics.rs", 10),
        found("bin_b::server::metrics::frame_seen", "/w/src/server/metrics.rs", 10),
        found("bin_a::other::frame_seen", "/w/src/other.rs", 3),
    ];
    assert_eq!(pick(all.clone(), Some("metrics")), vec![all[0].clone()], "the module written before it, once");
    assert_eq!(pick(all.clone(), None).len(), 2, "one per place");
    assert_eq!(pick(all.clone(), Some("elsewhere")).len(), 2, "no definition in that module: every place");
}

#[test]
fn test_code_under_a_cfg_this_platform_does_not_meet_is_inactive() {
    let os = std::env::consts::OS;
    let other = other_os();
    let text = format!(
        "mod api;\n\n#[cfg(target_os = \"{other}\")]\n#[tokio::main]\nasync fn main() {{\n    let c = start();\n    c.run();\n}}\n\n#[cfg(not(target_os = \"{other}\"))]\nfn main() {{\n    here();\n}}\n\n#[cfg(feature = \"x\")]\nfn f() {{ maybe(); }}\n\n#[cfg(all(target_os = \"{os}\", target_os = \"{other}\"))]\nfn g() {{ never(); }}\n\n#[cfg(any(target_os = \"{os}\", feature = \"x\"))]\nfn h() {{ always(); }}\n"
    );
    assert!(inactive_at(&text, at(&text, "start")), "the body of an item under another OS");
    assert!(inactive_at(&text, at(&text, "run")));
    assert!(!inactive_at(&text, at(&text, "here")), "not(another OS) holds here");
    assert!(!inactive_at(&text, at(&text, "maybe")), "a feature is not known here: not taken for inactive");
    assert!(inactive_at(&text, at(&text, "never")), "all() with a false part");
    assert!(!inactive_at(&text, at(&text, "always")), "any() with a true part");
    assert!(!inactive_at(&text, at(&text, "api")));

    // Review of PR #32: `[u8; 4]` in a signature does not end the item, and a sibling field's `cfg` is not this one's.
    let text = format!(
        "#[cfg(target_os = \"{other}\")]\nfn f(a: [u8; 4]) {{\n    in_array_fn();\n}}\n\nstruct S {{\n    #[cfg(target_os = \"{other}\")]\n    a: OffField,\n    #[cfg(feature = \"off\")]\n    b: FeatureField,\n    c: Vec<(u8, u8)>,\n    d: PlainField,\n}}\n"
    );
    assert!(inactive_at(&text, at(&text, "in_array_fn")));
    assert!(inactive_at(&text, at(&text, "OffField")));
    assert!(!inactive_at(&text, at(&text, "FeatureField")), "only a feature controls it");
    assert!(!inactive_at(&text, at(&text, "PlainField")));
    let text = format!("#[cfg(target_os = \"{other}\")]\nfn g<T>() where T: Copy, {{\n    in_where_fn();\n}}\n");
    assert!(inactive_at(&text, at(&text, "in_where_fn")), "a comma of a `where` clause does not end the item");
    let text = format!("fn h(x: u8) {{\n    match x {{\n        #[cfg(target_os = \"{other}\")]\n        0 => off_arm(),\n        #[cfg(feature = \"off\")]\n        _ => feature_arm(),\n    }}\n}}\n");
    assert!(inactive_at(&text, at(&text, "off_arm")));
    assert!(!inactive_at(&text, at(&text, "feature_arm")), "a match arm's `cfg` is its own");
}

#[test]
fn test_strings_and_partial_names_in_inactive_code() {
    let text = "use crate::server::metrics::frame_seen;\nfn f() { let s = \"frame_seen\"; }\n";
    let in_name = text.find("frame_seen").unwrap() + 2;
    assert_eq!(use_prefix(text, ident_start(text, in_name)), Some(vec!["server".into(), "metrics".into()]), "the name under the cursor is not part of the path");
    assert!(unbuilt::names_nothing_at(text, text.rfind("frame_seen").unwrap() + 1), "a word in a string");
}

/// In a Linux-only `main` opened on macOS, Ctrl+click on the names of a module only Linux compiles did nothing: no unit
/// compiles that code, so the index has nothing there. They are found in the module's files, which a check lists as
/// compiled by no unit.
#[test]
fn test_names_in_inactive_code_go_to_the_files_no_unit_compiles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let node = root.join("src/api/node");
    fs::create_dir_all(&node).unwrap();
    let (node_mod, stream) = (node.join("mod.rs"), node.join("stream.rs"));
    fs::write(&node_mod, "pub mod stream;\npub mod r#type;\n").unwrap();
    let raw = node.join("type.rs");
    fs::write(&raw, "pub fn r#gen() {}\n").unwrap();
    fs::write(&stream, "pub struct Client;\n\nimpl Client {\n    pub async fn new() -> Self {\n        Client\n    }\n\n    pub async fn run(&mut self) {}\n}\n").unwrap();
    let variant = root.join("target/ridx/variants/dev-1");
    fs::create_dir_all(&variant).unwrap();
    fs::write(variant.join(crate::indexer::direct::untracked::KNOWN), format!("{}\n{}\n{}\n", node_mod.display(), stream.display(), raw.display())).unwrap();

    let other = other_os();
    let main = root.join("src/main.rs");
    let text =
        format!("mod api;\n\n#[cfg(target_os = \"{other}\")]\nasync fn main() {{\n    let mut client = api::node::stream::Client::new().await;\n    client.run().await;\n    api::node::r#type::r#gen();\n}}\n");
    let go = |line: usize, word: &str| {
        let l = text.lines().nth(line).unwrap();
        let col = l[..l.find(word).unwrap()].chars().count() as u32 + 2;
        definition(&root, "dev-1", &main, &text, line, col)
            .map(|v| (v["uri"].as_str().unwrap_or_else(|| panic!("{word}: one answer, not {v}")).to_string(), v["range"]["start"]["line"].as_u64().unwrap()))
    };
    let uri = |p: &Path| crate::lsp::protocol::path_to_uri(&p.to_string_lossy());
    assert_eq!(go(4, "Client"), Some((uri(&stream), 0)));
    assert_eq!(go(4, "new"), Some((uri(&stream), 3)), "an item of the type before `::`");
    assert_eq!(go(5, "run"), Some((uri(&stream), 7)), "a method after `.`, of a type the file names");
    assert_eq!(go(4, "node"), Some((uri(&node_mod), 0)), "a module only this code declares: its file");
    assert_eq!(go(4, "stream"), Some((uri(&stream), 0)));
    assert_eq!([go(6, "r#type"), go(6, "r#gen"), go(6, "gen")], [Some((uri(&raw), 0)), Some((uri(&raw), 0)), Some((uri(&raw), 0))], "names written with `r#`");

    let active = text.replace(&format!("target_os = \"{other}\""), &format!("target_os = \"{}\"", std::env::consts::OS));
    let l = active.lines().nth(4).unwrap();
    let col = l[..l.find("Client").unwrap()].chars().count() as u32 + 2;
    assert!(definition(&root, "dev-1", &main, &active, 4, col).is_none(), "in code this platform compiles the index answers");
    let col = text.lines().nth(4).unwrap().find("Client").unwrap() as u32 + 2;
    assert!(definition(&root, "dev-2", &main, &text, 4, col).is_none(), "no list for that variant: nothing");
}
