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
use crate::lsp::intelligence::completion_edits::mark_decl;
use crate::lsp::intelligence::completion_edits::tests::{accept, run, with_snippets};

/// A list's item for the macro `name` that `file` declares from its 1-based `line` on, with the signature that a procedural one has.
fn item(name: &str, file: &Path, line: u32) -> Value {
    let mut item = json!({ "label": name, "kind": MACRO_KIND, "detail": "fn(proc_macro::TokenStream)" });
    mark_decl(&mut item, file, line);
    item
}

/// What accepting each of the macros `names`, declared in `declared`, makes of `line`, where `¦` is typed.
fn accepted(line: &str, declared: &str, names: &[&str]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("macros.rs");
    std::fs::write(&file, declared).unwrap();
    let line_of = |name: &str| declared.lines().position(|line| line.contains(&format!(" {name}")) && !line.starts_with("//")).expect(name) as u32 + 1;
    let line = line.replace('¦', "|");
    let items = run(&line, names.iter().map(|name| item(name, &file, line_of(name))).collect(), None);
    items.iter().map(|item| accept(&line, item)).collect()
}

const MACROS: &str = r#"
/// Prints. `shout! {a}` is never written so.
///
/// `my_shout![1]` and `shout!(a)`, or `shout!(b)`.
macro_rules! shout { () => {}; }

/// ```
/// let made = list![1, 2];
/// let made = list!(1);
/// let made = list![];
/// ```
#[macro_export]
macro_rules! list { () => {}; }

/// Declares: `locals! { a }`.
macro_rules! locals { () => {}; }

/// Nothing tells.
macro_rules! plain { () => {}; }

// One without docs, with its uses.
macro_rules! used { () => {}; }
fn uses() {
    used![1];
    used!(1);
    used![2];
}

/// One of each: `even!(1)`, `even![1]`, `even!{1}`.
macro_rules! even { () => {}; }
"#;

#[test]
fn a_macro_gets_the_brackets_that_its_docs_and_uses_have() {
    with_snippets(true);
    let names = ["shout", "list", "locals", "plain", "used", "even"];
    let expected = ["shout!($0)", "list![$0]", "locals! {$0}", "plain!($0)", "used![$0]", "even!($0)"].map(|call| format!("    {call}"));
    assert_eq!(accepted("    x¦", MACROS, &names), expected);
    let items = run("    x|", json!([{ "label": "vec", "kind": MACRO_KIND }]), None);
    assert_eq!(
        (&items[0]["label"], &items[0]["filterText"], &items[0]["kind"], &items[0]["detail"]),
        (&json!("vec!(…)"), &json!("vec!"), &json!(3), &json!("macro vec")),
        "without a declaration"
    );
    // Without docs the uses in the file that is typed in go first.
    let doc = "fn a() {\n    used! { b }\n}\n    us\n";
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("macros.rs");
    std::fs::write(&file, MACROS).unwrap();
    let here = run("    us|", json!([item("used", &file, 22), item("list", &file, 13)]), Some(doc));
    assert_eq!([&here[0]["label"], &here[1]["label"], &here[0]["detail"]], ["used! {…}", "list![…]", "macro_rules! used"]);
}

#[test]
fn what_stands_behind_the_name_is_not_written_twice() {
    with_snippets(true);
    for (line, expected) in [
        ("    sh¦!(1);", "    shout!(1);"),
        ("    sh¦out!(1);", "    shout!(1);"),
        ("    sh¦ !(1);", "    shout !(1);"),
        ("    sh¦(1);", "    shout!(1);"),
        ("    sh¦[1];", "    shout![1];"),
        ("    let is_it = sh¦ != 3;", "    let is_it = shout!($0) != 3;"),
        ("    if sh¦ {}", "    if shout!($0) {}"),
        ("use crate::sh¦;", "use crate::shout;"),
        ("pub(crate) use sh¦;", "pub(crate) use shout;"),
    ] {
        assert_eq!(accepted(line, MACROS, &["shout"]), [expected], "{line}");
    }
    assert_eq!(accepted("    lo¦ { a }", MACROS, &["locals"]), ["    locals! { a }"], "braces, as it is written with them");
    with_snippets(false);
    assert_eq!(accepted("    sh¦", MACROS, &["shout"]), ["    shout!"]);
    with_snippets(true);
    // Before a `!` stands the name of a macro, and nothing else.
    let kinds = |line: &str| run(line, json!([{ "label": "shout", "kind": MACRO_KIND }, { "label": "shut", "kind": 3, "detail": "fn()" }]), None).len();
    assert_eq!((kinds("    sh|!()"), kinds("    sh| != 1"), kinds("    sh|")), (1, 2, 2));
}

#[test]
fn a_raw_name_stays_raw() {
    with_snippets(true);
    let declared = "/// `r#try!(a)`, or `r#try! { b }`, or `r#try! { c }`.\nmacro_rules! r#try { () => {}; }\n";
    assert_eq!(accepted("    t¦", declared, &["r#try"]), ["    r#try! {$0}"]);
    assert_eq!(accepted("    r#t¦", declared, &["r#try"]), ["    r#try! {$0}"]);
}

#[test]
fn a_macro_of_an_attribute_is_no_call() {
    with_snippets(true);
    let declared = "/// Calls.\n#[proc_macro]\npub fn made_call(input: TokenStream) -> TokenStream { input }\n\n#[proc_macro_attribute]\n/// Its docs.\npub fn made_attribute(_: TokenStream, item: TokenStream) -> TokenStream { item }\n\n#[proc_macro_derive(\n    Made,\n    attributes(made)\n)]\npub fn made_derive(_: TokenStream) -> TokenStream { TokenStream::new() }\n\npub macro Printed($item:item) {}\npub macro kept($item:item) {}\npub macro called($e:expr) {}\n";
    let names = ["made_call", "made_attribute", "made_derive", "Printed", "kept", "called"];
    let offered = |line: &str| -> Vec<String> {
        let typed = line.split_once('¦').unwrap();
        let strip = |made: String| made[typed.0.len()..].strip_suffix(typed.1).unwrap().to_string();
        accepted(line, declared, &names).into_iter().map(strip).collect()
    };
    assert_eq!(offered("    ¦"), ["made_call!($0)", "called!($0)"]);
    assert_eq!(offered("    vec![1, ¦]"), ["made_call!($0)", "called!($0)"]);
    for attribute in ["#[¦]", "#![¦]", "# [ ¦", "#[cfg_attr(test, ¦)]", "#[cfg_attr(all(test, unix), inline, ¦"] {
        assert_eq!(offered(attribute), ["made_attribute", "kept"], "{attribute}");
    }
    for derive in ["#[derive(¦)]", "#[derive(Clone, ¦", "#[cfg_attr(test, derive(Debug, ¦))]"] {
        assert_eq!(offered(derive), ["Printed"], "{derive}");
    }
    assert_eq!(offered("#[doc(¦)]"), ["made_call!($0)", "called!($0)"]);
    assert_eq!(offered("use made::¦;"), ["made_call", "made_attribute", "Printed", "kept", "called"]);
    // The derive by its own name, as a `use` brings it in.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("macros.rs");
    std::fs::write(&file, declared).unwrap();
    let mut made = item("Made", &file, 13);
    made["data"][DECL_KEY]["name"] = json!("made_derive");
    assert_eq!(accept("#[derive(M|)]", &run("#[derive(M|)]", json!([made]), None)[0]), "#[derive(Made)]");
    // A path can lead to an attribute, and a derive has the name of its trait.
    let others =
        json!([{ "label": "tokio", "kind": 9 }, { "label": "Clone", "kind": 8 }, { "label": "made", "kind": 3 }, { "label": "crate::", "kind": 14, "insertText": "crate::" }]);
    let labels = |line: &str| -> Vec<String> { run(line, others.clone(), None).iter().map(|item| item["label"].as_str().unwrap().to_string()).collect() };
    assert_eq!(labels("#[|]"), ["tokio", "crate::"]);
    assert_eq!(labels("#[derive(|)]"), ["tokio", "Clone", "crate::"]);
    let both = run("#[derive(P|)]", json!([item("Printed", &file, 16), { "label": "Printed", "kind": 8 }]), None);
    assert_eq!(both.len(), 1, "a derive that is known, and its trait: {both:?}");
    assert_eq!(labels("    |"), ["tokio", "Clone", "made", "crate::"]);
}

#[test]
fn a_function_that_takes_tokens_is_a_macro_by_its_attribute() {
    with_snippets(true);
    let declared = "#[proc_macro] pub fn made_short(input: TokenStream) -> TokenStream { input }
#[inline] #[proc_macro_attribute] pub fn made_mark(_: TokenStream, item: TokenStream) -> TokenStream { item }

/// Not `#[proc_macro]`.
pub fn made_from(tokens: TokenStream) -> Made { Made }

#[proc_macro_derive(
    Made
)]
// A note between them.
#[doc = \"[\"]
#[allow(clippy::all)]
pub fn made_long(_: TokenStream) -> TokenStream { TokenStream::new() }
#[proc_macro]
pub const MADE: [u8; 0] = [];
pub fn made_after(tokens: TokenStream) {}
";
    let names = ["made_short", "made_mark", "made_from", "made_long", "made_after"];
    let expected = ["made_short!($0)", "made_from(${1:tokens})$0", "made_after(${1:tokens})$0"].map(|call| format!("    {call}"));
    assert_eq!(accepted("    ¦", declared, &names), expected);
    assert_eq!(accepted("#[¦]", declared, &names), ["#[made_mark]"]);
    assert_eq!(accepted("    ¦!()", declared, &names), ["    made_short!()"]);
}

#[test]
fn a_function_of_another_crate_that_takes_tokens_can_be_a_macro() {
    let tokens = Some("fn(proc_macro::TokenStream) -> proc_macro::TokenStream");
    assert_eq!(kind_of(DefKind::Fn, tokens, true), MACRO_KIND);
    assert_eq!(kind_of(DefKind::Fn, tokens, false), 3, "a function in its own crate");
    assert_eq!(kind_of(DefKind::Fn, Some("fn(u8)"), true), 3);
    assert_eq!(kind_of(DefKind::Fn, None, true), 3);
    assert_eq!(kind_of(DefKind::Macro, None, false), MACRO_KIND);
}
