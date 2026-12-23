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

fn crate_roots(first: &str, places: &[usize]) -> Vec<bool> {
    vec![matches!(first, "std" | "core" | "alloc" | "crate"); places.len()]
}

/// `doc` (cursor at `|`) once the assist's edits are applied, or `None` when it is not offered.
fn run(doc: &str) -> Option<String> {
    run_with(doc, &crate_roots)
}

fn run_with(doc: &str, crates_at: &CratesAt<'_>) -> Option<String> {
    let at = doc.find('|').unwrap();
    let text = doc.replace('|', "");
    let line0 = text[..at].matches('\n').count() as u32;
    let col = text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at].encode_utf16().count() as u32;
    let mut edits = qualified_use_edits(&text, line0, col, crates_at)?;
    let starts = line_starts_of(&text);
    let byte = |p: &Value| starts[p["line"].as_u64().unwrap() as usize] + p["character"].as_u64().unwrap() as usize;
    edits.sort_by_key(|e| std::cmp::Reverse(byte(&e["range"]["start"])));
    let mut out = text.clone();
    for e in edits {
        out.replace_range(byte(&e["range"]["start"])..byte(&e["range"]["end"]), e["newText"].as_str().unwrap());
    }
    Some(out)
}

const DOC: &str = "use std::path::Path;\n\nfn f(p: &Path) -> Option<String> {\n    let m = std::fs::metadata(p).ok()?;\n    let t = std::fs::read_to_string(p).ok()?;\n    let _ = m;\n    Some(t)\n}\n";

#[test]
fn test_first_segment_imports_the_whole_path() {
    let doc = DOC.replace("std::fs::read_to_string", "s|td::fs::read_to_string");
    let out = run(&doc).unwrap();
    assert!(out.contains("use std::fs::read_to_string;\n"), "{out}");
    assert!(out.contains("let t = read_to_string(p)"), "{out}");
    assert!(out.contains("std::fs::metadata(p)"), "another path keeps its qualifier: {out}");
}

#[test]
fn test_a_later_segment_imports_through_it_and_rewrites_every_use() {
    let doc = DOC.replace("std::fs::read_to_string", "std::f|s::read_to_string");
    let out = run(&doc).unwrap();
    assert!(out.contains("use std::fs;\n"), "{out}");
    assert!(out.contains("let m = fs::metadata(p)") && out.contains("let t = fs::read_to_string(p)"), "{out}");
}

#[test]
fn test_not_offered_where_the_result_may_not_compile() {
    // An associated item, a macro, a path not from a crate root, a use item.
    assert_eq!(run("fn f() -> String {\n    std::string::String::ne|w()\n}\n"), None);
    assert_eq!(run("fn f() {\n    std::print|ln!(\"x\");\n}\n"), None);
    assert_eq!(run("fn f() {\n    util::lo|ad();\n}\n"), None);
    assert_eq!(run("use std::f|s::read;\n"), None);
    assert_eq!(run("fn f() {\n    use s|td::fs::read;\n    std::fs::read(\"x\").ok();\n}\n"), None);
    assert_eq!(run("mod tests {\n    use s|td::fs::read;\n\n    fn f() {}\n}\n"), None);
    assert_eq!(run("fn f() {\n    std::mem::size_of|::<u8>();\n}\n"), None);
    // The name already means something here.
    let own = format!("{DOC}fn read_to_string() {{}}\n").replace("std::fs::read_to_string", "s|td::fs::read_to_string");
    assert_eq!(run(&own), None);
    let typed = DOC.replace("p: &Path", "p: &Path, of:read_to_string").replace("std::fs::read_to_string", "s|td::fs::read_to_string");
    assert_eq!(run(&typed), None);
    let local = DOC.replace("let m =", "let fs =").replace("let _ = m;", "let _ = fs;").replace("std::fs::read_to_string", "std::f|s::read_to_string");
    assert_eq!(run(&local), None);
}

/// Two modules of one file with the same path in both; `inner` is what the inline one starts with.
fn two_modules(inner: &str) -> String {
    format!("use std::path::Path;\n\nfn f(p: &Path) {{\n    std::fs::remove_file(p).ok();\n}}\n\nmod tests {{\n{inner}\n    fn g() {{\n        std::fs::remove_file(\"x\").ok();\n    }}\n}}\n")
}

#[test]
fn test_only_the_module_of_the_cursor_is_rewritten() {
    let doc = two_modules("    use std::path::PathBuf;\n");
    let out = run(&doc.replacen("std::fs::remove_file(p)", "s|td::fs::remove_file(p)", 1)).unwrap();
    assert!(out.starts_with("use std::path::Path;\nuse std::fs::remove_file;\n") && out.contains("    remove_file(p).ok();"), "{out}");
    assert!(out.contains("        std::fs::remove_file(\"x\").ok();"), "the inline module does not see that import: {out}");

    let out = run(&doc.replace("std::fs::remove_file(\"x\")", "s|td::fs::remove_file(\"x\")")).unwrap();
    assert!(out.contains("mod tests {\n    use std::path::PathBuf;\n    use std::fs::remove_file;\n") && out.contains("        remove_file(\"x\").ok();"), "{out}");
    assert!(out.starts_with("use std::path::Path;\n\nfn f(p: &Path) {\n    std::fs::remove_file(p).ok();"), "{out}");

    // No line of its own for a `use` in the module.
    assert_eq!(run("fn f() {}\nmod a { pub fn g() { std::fs::remove_f|ile(\"x\").ok(); } }\n"), None);
}

#[test]
fn test_a_name_of_another_module_blocks_it_only_where_the_import_is_seen() {
    let own = |inner: &str| two_modules(inner).replacen("std::fs::remove_file(p)", "s|td::fs::remove_file(p)", 1).replace("std::fs::remove_file(\"x\")", "remove_file(\"x\")");
    assert!(run(&own("    use std::fs::*;\n")).is_some(), "the inline module does not see the file's imports");
    assert_eq!(run(&own("    use super::*;\n    use std::fs::*;\n")), None, "two globs would bring the name in");
    assert!(run(&own("    use super::*;\n    use std::fs::remove_file;\n")).is_some(), "its own import goes first");
}

#[test]
fn test_an_import_of_the_name_from_elsewhere_blocks_it() {
    let doc = DOC.replace("std::fs::read_to_string", "s|td::fs::read_to_string");
    assert_eq!(run(&format!("use other::read_to_string;\n{doc}")), None);
    assert_eq!(run(&format!("use other::load as read_to_string;\n{doc}")), None);
    let out = run(&format!("use std::fs::{{self, read_to_string}};\n{doc}")).unwrap();
    assert_eq!(out.matches("use std::fs").count(), 1, "{out}");
    assert!(out.contains("let t = read_to_string(p)"), "{out}");
}

#[test]
fn test_a_place_where_the_first_name_is_no_crate_stays() {
    let doc = "fn f() -> u32 {\n    con|fig::load()\n}\n\nfn g() -> u32 {\n    use crate::settings as config;\n    config::load()\n}\n";
    let text = doc.replace('|', "");
    let shadowed = text.rfind("config::load").unwrap();
    let out = run_with(doc, &|_, places| places.iter().map(|&at| at != shadowed).collect()).unwrap();
    assert_eq!(out, "use config::load;\nfn f() -> u32 {\n    load()\n}\n\nfn g() -> u32 {\n    use crate::settings as config;\n    config::load()\n}\n");
    // At that place itself there is nothing to import.
    assert_eq!(run_with(&format!("{}|{}", &text[..shadowed + 3], &text[shadowed + 3..]), &|_, places| places.iter().map(|&at| at != shadowed).collect()), None);
}

#[test]
fn test_methods_of_the_same_name_do_not_block_it() {
    let doc = "fn f(mut r: impl std::io::Read, p: &str) -> String {\n    let mut s = String::new();\n    r.read_to_string(&mut s).ok();\n    std::fs::read_to_st|ring(p).unwrap_or(s)\n}\n";
    let out = run(doc).unwrap();
    assert!(out.contains("use std::fs::read_to_string;\n") && out.contains("    read_to_string(p).unwrap_or(s)") && out.contains("r.read_to_string(&mut s)"), "{out}");
}

/// `f` writes `std::fmt::Write`, and so does `g`, where a `use` brings in the `Write` of `io`.
#[test]
fn test_a_block_with_an_import_of_the_name_stays() {
    let doc = "fn f(w: &mut impl std::fmt::Write) {\n    std::fmt::Write::write_str(w, \"f\").ok();\n}\n\nfn g(w: &mut String) {\n    use std::io::Write;\n    std::io::stdout().flush().ok();\n    std::fmt::Write::write_str(w, \"g\").ok();\n}\n";
    let out = run(&doc.replacen("std::fmt::Write::write_str(w, \"f\")", "std::fmt::Wri|te::write_str(w, \"f\")", 1)).unwrap();
    assert!(out.starts_with("use std::fmt::Write;\nfn f(w: &mut impl Write) {\n    Write::write_str(w, \"f\").ok();\n}\n"), "{out}");
    assert!(out.ends_with("    std::fmt::Write::write_str(w, \"g\").ok();\n}\n"), "it would be `io::Write` there: {out}");
    assert_eq!(run(&doc.replace("std::fmt::Write::write_str(w, \"g\")", "std::fmt::Wri|te::write_str(w, \"g\")")), None);
    // The same path imported in the block names the same item.
    let same = doc.replace("use std::io::Write;\n    std::io::stdout().flush().ok();", "use std::fmt::Write;");
    let out = run(&same.replace("std::fmt::Write::write_str(w, \"g\")", "std::fmt::Wri|te::write_str(w, \"g\")")).unwrap();
    assert!(out.ends_with("    use std::fmt::Write;\n    Write::write_str(w, \"g\").ok();\n}\n"), "{out}");
}
