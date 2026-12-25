/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use crate::overlay::mapping::*;
use crate::overlay::DocumentOverlay;

#[test]
fn test_strip_whitespace_and_comments() {
    assert_eq!(strip_trailing_whitespace_and_comments("code; // comment\n  "), "code;");
    assert_eq!(strip_trailing_whitespace_and_comments("code; /* block */ "), "code;");
    assert_eq!(strip_trailing_whitespace_and_comments("get(\"https://a.b\"). // Then.\n  "), "get(\"https://a.b\").");
    assert_eq!(strip_trailing_whitespace_and_comments("a; /* https://a.b */"), "a;");
    assert_eq!(strip_trailing_whitespace_and_comments("r#\"one\n// two\"#. // Then.\n"), "r#\"one\n// two\"#.");
    assert_eq!(strip_trailing_whitespace_and_comments("let x = \"one\ntwo\"; // Then.\n"), "let x = \"one\ntwo\";");
    assert_eq!(strip_leading_whitespace_and_comments("  // comment\ncode;"), "code;");
    assert_eq!(strip_leading_whitespace_and_comments(" /* block */ code;"), "code;");
}

#[test]
fn test_the_code_before_a_place() {
    let text = "get(\"https://a.b\"). // It says \"now\".\n    // More.\n    /* Then. */ send(); 'a'. // Last.";
    let ov = DocumentOverlay::new("file:///t.rs", "/t.rs", 1, text.to_string());
    let before = |mark: &str| ov.code_before(text.find(mark).unwrap());
    assert_eq!(before("send"), "get(\"https://a.b\").");
    assert_eq!(ov.code_before(text.len()), text[..text.len() - " // Last.".len()].to_string());
    assert_eq!(before("says"), "get(\"https://a.b\").");
    // In another comment or a string it is the text of that.
    assert_eq!(before("Then"), text[..text.find(" Then").unwrap()].to_string());
    assert_eq!(before("//a.b"), "get(\"https:");
}

#[test]
fn test_is_byte_in_string_or_comment() {
    let line = "let x = \"hello\"; // comment";
    assert!(is_byte_in_string_or_comment(line, 9)); // inside "hello"
    assert!(is_byte_in_string_or_comment(line, 20)); // inside // comment
    assert!(!is_byte_in_string_or_comment(line, 4)); // at 'x'
}

#[test]
fn test_mapping_clean_and_dirty() {
    let base = "line1\nline2\nline3\n";
    let mut ov = DocumentOverlay::new("file:///test.rs", "/test.rs", 1, base.to_string());
    assert!(!ov.is_dirty());
    assert_eq!(ov.map_line_to_compiled(2), Some(2));
    assert_eq!(ov.map_compiled_line_to_live(2), Some(2));

    // Insert line at beginning
    let dirty = "inserted\nline1\nline2\nline3\n";
    ov.update(2, dirty.to_string());
    assert!(ov.is_dirty());
    assert_eq!(ov.map_line_to_compiled(3), Some(2));
    assert_eq!(ov.map_compiled_line_to_live(2), Some(3));
}

#[test]
fn test_has_modified_imports() {
    let base = "// common prefix\nuse std::collections::HashMap;\nfn test() {}\n";
    let mut ov = DocumentOverlay::new("file:///test.rs", "/test.rs", 1, base.to_string());
    assert!(!ov.has_modified_imports());

    ov.update(2, "// common prefix\nuse std::collections::HashSet;\nfn test() {}\n".to_string());
    assert!(ov.has_modified_imports());

    // pub use, mod, extern crate
    ov.update(3, "// common prefix\npub use std::path::Path;\nfn test() {}\n".to_string());
    assert!(ov.has_modified_imports());
    ov.update(4, "// common prefix\nmod my_mod;\nfn test() {}\n".to_string());
    assert!(ov.has_modified_imports());
    ov.update(5, "// common prefix\nextern crate my_crate;\nfn test() {}\n".to_string());
    assert!(ov.has_modified_imports());
}

#[test]
fn test_is_byte_in_string_or_comment_extended() {
    let s = "let a = /* comment */ 42; let b = \"escaped \\\" quote\"; let c = 'x';";
    assert!(is_byte_in_string_or_comment(s, 12)); // inside /* comment */
    assert!(is_byte_in_string_or_comment(s, 40)); // inside "escaped \" quote"
    assert!(is_byte_in_string_or_comment(s, 64)); // inside 'x'
    assert!(!is_byte_in_string_or_comment(s, 23)); // at '4'

    let unclosed_block = "/* unclosed block comment";
    assert!(is_byte_in_string_or_comment(unclosed_block, 10));
}

#[test]
fn test_mapping_edge_cases() {
    // 1. compiled_text is None
    let mut ov_no_compiled = DocumentOverlay::new_with_provenance("file:///test.rs", "/test.rs", 1, "line1\nline2\n".to_string(), false);
    assert_eq!(ov_no_compiled.map_line_to_compiled(1), None);
    assert_eq!(ov_no_compiled.map_line_to_compiled(999), None);
    assert_eq!(ov_no_compiled.map_compiled_line_to_live(1), None);
    assert_eq!(ov_no_compiled.map_compiled_line_to_live(999), None);
    assert_eq!(ov_no_compiled.map_live_to_compiled(1, 5), None);
    assert_eq!(ov_no_compiled.map_compiled_to_live(1, 5), None);

    // 2. compiled_text equal to text
    ov_no_compiled.advance_compiled_baseline("line1\nline2\n".to_string());
    assert_eq!(ov_no_compiled.map_line_to_compiled(1), Some(1));
    assert_eq!(ov_no_compiled.map_line_to_compiled(999), None);
    assert_eq!(ov_no_compiled.map_compiled_line_to_live(1), Some(1));
    assert_eq!(ov_no_compiled.map_compiled_line_to_live(999), None);

    // 3. Middle modified lines return None
    let mut ov_diff = DocumentOverlay::new("file:///test.rs", "/test.rs", 1, "top\nmid_live\nbot\n".to_string());
    ov_diff.advance_compiled_baseline("top\nmid_comp1\nmid_comp2\nbot\n".to_string());
    assert_eq!(ov_diff.map_compiled_line_to_live(1), Some(1));
    assert_eq!(ov_diff.map_compiled_line_to_live(2), None);
    assert_eq!(ov_diff.map_compiled_line_to_live(3), None);
    assert_eq!(ov_diff.map_line_to_compiled(1), Some(1));
    assert_eq!(ov_diff.map_line_to_compiled(2), None);

    // 4. Nested block comment stripping
    assert_eq!(strip_leading_whitespace_and_comments("/* /* nested */ */ code"), "code");

    // 5. Multiple trailing block comments and unmatched */ (line 46)
    assert_eq!(strip_trailing_whitespace_and_comments("code; /* c1 */ /* c2 */ "), "code;");
    assert_eq!(strip_trailing_whitespace_and_comments("code; */ "), "code; */");

    // 6. has_modified_imports with None compiled_text and pure deletion (lines 280, 309)
    let ov_no_comp = DocumentOverlay::new_with_provenance("file:///test.rs", "/test.rs", 1, "text\n".to_string(), false);
    assert!(!ov_no_comp.has_modified_imports());

    let mut ov_del = DocumentOverlay::new("file:///test.rs", "/test.rs", 1, "use std::io;\nfn f() {}\n".to_string());
    ov_del.advance_compiled_baseline("use std::io;\nfn f() {}\n".to_string());
    ov_del.update(2, "fn f() {}\n".to_string());
    assert!(ov_del.has_modified_imports());
}

#[test]
fn test_overlay_query_additional_coverage() {
    // 1. get_ident_at on an empty line (line 145 in query.rs)
    let ov_empty = DocumentOverlay::new("file:///empty.rs", "src/empty.rs", 1, "\n\n".to_string());
    assert_eq!(ov_empty.get_ident_at(1, 1), None);

    // 2. find_local_binding_references with substring ident matches and shadowing (lines 241, 257)
    let code = "fn test() {\n    let val = 1;\n    let extra_val_var = 2;\n    { let val = 3; val; }\n    val;\n}\n";
    let ov_binding = DocumentOverlay::new("file:///binding.rs", "src/binding.rs", 1, code.to_string());
    let refs = ov_binding.find_local_binding_references(2, 9);
    assert!(!refs.is_empty());
}

#[test]
fn test_an_import_edit_blocks_the_index_only_for_the_names_it_imports() {
    let compiled = "use crate::pricing::Discount;\npub fn f(_: &dyn Discount) {}\nmod tests {\n    use super::*;\n    use std::collections::HashSet;\n    fn t() { let _s: HashSet<u8> = HashSet::new(); }\n}\n";
    let live = compiled.replace("    use std::collections::HashSet;\n", "").replace(" let _s: HashSet<u8> = HashSet::new(); ", " ");
    let mut ov = crate::overlay::DocumentOverlay::new("file:///x.rs", "/x.rs", 1, compiled.to_string());
    ov.update(2, live.clone());
    assert!(ov.has_modified_imports());
    assert!(!ov.imports_changed_for("Discount"), "an import of `mod tests` changes nothing for `Discount`");
    assert!(ov.imports_changed_for("HashSet"));
    assert!(!ov.imports_changed_at(2, 18), "`Discount` in the signature keeps its index answers");
    // A glob that changed may bring in any name.
    ov.update(3, live.replace("    use super::*;\n", ""));
    assert!(ov.imports_changed_for("Discount"));
}

#[test]
fn test_an_import_edit_reaches_paths_methods_local_uses_and_raw_names() {
    let edit = |compiled: &str, live: &str| {
        let mut ov = crate::overlay::DocumentOverlay::new("file:///x.rs", "/x.rs", 1, compiled.to_string());
        ov.update(2, live.to_string());
        ov
    };
    // `use v1::models` → `use v2::models`: `RemoteItem` in `models::RemoteItem` follows the changed first segment.
    let ov = edit("use crate::v1::models;\nfn f() { let _ = models::RemoteItem; }\n", "use crate::v2::models;\nfn f() { let _ = models::RemoteItem; }\n");
    assert!(ov.imports_changed_at(2, 28), "the path's first segment changed");
    // An anonymous trait import changes what a method call resolves to.
    let ov = edit("use a::Old as _;\nfn f(x: u8) { x.run(); }\n", "use a::New as _;\nfn f(x: u8) { x.run(); }\n");
    assert!(ov.imports_changed_at(2, 17), "`run` after `.`");
    // A function's own `use` counts as well.
    let ov = edit("fn f() { use a::Foo; let _ = Foo; }\n", "fn f() { use b::Foo; let _ = Foo; }\n");
    assert!(ov.imports_changed_for("Foo"));
    // A raw name compares without its `r#`.
    let ov = edit("use a::r#type;\nfn f() { r#type(); }\n", "use b::r#type;\nfn f() { r#type(); }\n");
    assert!(ov.imports_changed_at(2, 10));
    // A comment names nothing; adding another inline module above `mod tests` moves no key.
    let tests = "mod tests {\n    use super::*;\n}\n";
    let ov = edit(&format!("// use a::Foo;\nfn g() {{}}\n{tests}"), &format!("// use b::Foo;\nmod extra {{}}\nfn g() {{}}\n{tests}"));
    assert!(!ov.imports_changed_for("Foo") && !ov.imports_changed_for("g"), "no glob and no name changed");
}

#[test]
fn test_a_changed_trait_import_reaches_raw_and_wrapped_method_calls() {
    let edit = |compiled: &str, live: &str| {
        let mut ov = crate::overlay::DocumentOverlay::new("file:///x.rs", "/x.rs", 1, compiled.to_string());
        ov.update(2, live.to_string());
        ov
    };
    let ov = edit("use a::Old as _;\nfn f(x: u8) { x.r#match(); }\n", "use a::New as _;\nfn f(x: u8) { x.r#match(); }\n");
    assert!(ov.imports_changed_at(2, 19), "`match` of `x.r#match()`");
    let ov = edit("use a::Old as _;\nfn f(x: u8) {\n    x.\n        run();\n}\n", "use a::New as _;\nfn f(x: u8) {\n    x.\n        run();\n}\n");
    assert!(ov.imports_changed_at(4, 10), "`run` after a `.` on the line above");
}

/// A `use` of one module removed and another name added: the methods and fields of the lines the index compiled keep
/// their answers. A name imported from another path may change a receiver's type: those go without.
#[test]
fn test_a_name_only_added_or_removed_keeps_methods_and_fields() {
    let edit = |compiled: &str, live: &str| {
        let mut ov = crate::overlay::DocumentOverlay::new("file:///x.rs", "/x.rs", 1, compiled.to_string());
        ov.update(2, live.to_string());
        ov
    };
    let body = "fn f(s: &mut Store) {\n    s.items.push(1);\n}\n";
    let ov = edit(&format!("use crate::{{audit, checks}};\nuse fast::Map;\n{body}"), &format!("use crate::checks;\nuse fast::{{Map, Set}};\n{body}"));
    assert!(ov.has_modified_imports());
    assert!(!ov.imports_changed_at(4, 7), "the field `items`");
    assert!(!ov.imports_changed_at(4, 13), "the method `push`");
    assert!(ov.imports_changed_for("audit") && ov.imports_changed_for("Set"), "the names themselves did change");
    let ov = edit(&format!("use std::collections::HashMap as Map;\n{body}"), &format!("use fast::Map;\n{body}"));
    assert!(ov.imports_changed_at(3, 13), "`Map` now another type: `push` may be another method");
}
