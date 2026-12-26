/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a source line holds the header of an `impl` block.

/// Strips the whole word `word` from the start of `s`.
fn strip_word<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(word)?;
    match rest.chars().next() {
        Some(c) if c.is_alphanumeric() || c == '_' => None,
        _ => Some(rest.trim_start()),
    }
}

/// Whether `line` starts an `impl` block: optional attributes, `default`, `unsafe`, then the
/// keyword `impl` as a whole word. `fn f(x: impl Trait)`, `impl_trait!(S)` and `implement(..)`
/// are no impl headers.
pub(super) fn is_impl_header(line: &str) -> bool {
    let mut rest = line.trim();
    while rest.starts_with("#[") {
        match rest.find(']') {
            Some(end) => rest = rest[end + 1..].trim_start(),
            None => return false,
        }
    }
    for word in ["default", "unsafe"] {
        if let Some(after) = strip_word(rest, word) {
            rest = after;
        }
    }
    strip_word(rest, "impl").is_some()
}

/// Whether the name that starts at the 0-based character `col` of an impl header stands where the
/// implemented trait or the self type stands: not in a generic argument or a bound
/// (`Wrapper<Tr>`, `impl<T: Tr>`) and not in the `where` clause. An item named there is used by
/// the impl, not implemented by it.
pub(super) fn is_head_position(line: &str, col: usize) -> bool {
    let before: String = line.chars().take(col).collect();
    if before.contains(" where ") || before.trim_start().starts_with("where ") {
        return false;
    }
    let (mut depth, mut prev) = (0i32, ' ');
    for c in before.chars() {
        match c {
            '<' => depth += 1,
            '>' if prev != '-' => depth -= 1,
            _ => {}
        }
        prev = c;
    }
    depth == 0
}

/// The byte range of the self type of the `impl` whose header holds byte `start` of the file `tree` was parsed from:
/// its last type before the `where` clause and the items (`Wrapper<T>` of `impl<T> Tr for Wrapper<T>`, `S` of
/// `impl S`). It is where rust-analyzer places an implementation (prod-code, m=20226: ridx gave the `impl`). The
/// syntax tree tells it, never the characters of the line: a comment, `r#where` or `for <'a>` is no keyword there
/// (review of 465e02ad). `None` when `start` is not on the line `line` (byte range) where the index placed it (a file
/// changed since may hold another impl on the next one: review of 7b3076a8), when no impl header holds it there (the
/// compiler may anchor an impl at its self type's line, which need not hold `impl`: review of a1311743), or when its
/// self type is none (`impl Tr for {}`, being typed: the parser's recovery); a type macro (`self_ty!()`) is one.
pub(super) fn self_type_range(tree: &ridx_syntax::SyntaxTree<'_>, start: usize, line: std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
    use ridx_syntax::SyntaxKind as K;
    if !line.contains(&start) {
        return None;
    }
    // The index may have the start of the line, for an impl that is indented.
    let start = line.end - tree.src[start..line.end].trim_start().len();
    let node = tree.covering(start);
    let imp = std::iter::once(node).chain(tree.ancestors(node)).find(|&n| tree.kind(n) == K::Impl)?;
    if tree.child(imp, K::ItemList).is_some_and(|items| start >= tree.range(items).start) {
        return None;
    }
    // The header begins after the impl's attributes and comments: an anchor on a line of attributes above it is no
    // anchor of this impl (review of aed1110c: an old anchor of the impl above now on `#[cfg(all())]`). A line that
    // holds the header's start, indented or after an attribute on it, is one.
    let header = tree
        .children(imp)
        .filter(|&c| tree.kind(c) != K::Attr)
        .map(|c| tree.range(c).start)
        .chain(tree.own_tokens(imp).filter(|(_, t)| !t.is_trivia()).map(|(_, t)| t.start as usize))
        .min()?;
    if start < header && header > line.end {
        return None;
    }
    self_type_of(tree, imp)
}

/// The byte range of the type that the `impl` `node` is for.
pub(in crate::lsp) fn self_type_of(tree: &ridx_syntax::SyntaxTree<'_>, node: ridx_syntax::NodeId) -> Option<std::ops::Range<usize>> {
    use ridx_syntax::SyntaxKind as K;
    let ty = tree.children(node).filter(|&c| !matches!(tree.kind(c), K::GenericParamList | K::WhereClause | K::ItemList | K::Attr | K::Visibility)).last()?;
    let range = tree.range(ty);
    ((tree.kind(ty).is_type() || tree.kind(ty) == K::MacroCall) && !range.is_empty()).then_some(range)
}

#[cfg(test)]
mod tests {
    use super::{is_head_position, is_impl_header, self_type_range};

    /// prod-code, m=20226: rust-analyzer places an implementation at the impl's self type.
    #[test]
    fn the_self_type_of_an_impl_header_is_found() {
        let ty = |src: &str| {
            let tree = ridx_syntax::parse(src);
            let start = src.find("impl").unwrap();
            let line = src[..start].rfind('\n').map_or(0, |i| i + 1)..src[start..].find('\n').map_or(src.len(), |i| start + i);
            self_type_range(&tree, start, line).map(|r| src[r].to_string())
        };
        assert_eq!(ty("impl Shape for Circle {}").as_deref(), Some("Circle"));
        assert_eq!(ty("impl<T: Clone> Tr<T> for Wrapper<T> where T: Copy {}").as_deref(), Some("Wrapper<T>"));
        assert_eq!(ty("impl Config {}").as_deref(), Some("Config"));
        assert_eq!(ty("impl<T> Vec<T> {}").as_deref(), Some("Vec<T>"));
        assert_eq!(ty("unsafe impl Send for S {}").as_deref(), Some("S"));
        assert_eq!(ty("impl Fn() -> u8 for F {}").as_deref(), Some("F"));
        assert_eq!(ty("impl<T> From<T> for Box<dyn Fn(T) -> T> {}").as_deref(), Some("Box<dyn Fn(T) -> T>"));
        assert_eq!(ty("impl<'a> Tr for &'a S {}").as_deref(), Some("&'a S"));
        assert_eq!(ty("fn f(x: impl Tr) {}"), None);
        // Review of 465e02ad: a comment, a raw identifier and a binder with a space are no keywords.
        assert_eq!(ty("impl Tr for /* where { */ S {}").as_deref(), Some("S"));
        assert_eq!(ty("impl Tr for r#where {}").as_deref(), Some("r#where"));
        assert_eq!(ty("impl Tr for Box<dyn for <'a> Fn(&'a u8)> {}").as_deref(), Some("Box<dyn for <'a> Fn(&'a u8)>"));
        assert_eq!(ty("impl Tr\n    for S\n{}").as_deref(), Some("S"), "a header on several lines");
        // Review of 7b3076a8: no type typed yet is no place; a line that holds no impl any more holds none.
        assert_eq!(ty("impl Tr for {}"), None);
        // Review of a1311743: a type macro is a self type; the compiler's anchor on the self type's line is in the header.
        assert_eq!(ty("impl Tr for self_ty!() {}").as_deref(), Some("self_ty!()"));
        let src = "impl Tr\nfor S {}\n";
        assert_eq!(self_type_range(&ridx_syntax::parse(src), 8, 8..16).map(|r| &src[r]), Some("S"));
        let src = "//x\nimpl Other for B {}\n";
        let tree = ridx_syntax::parse(src);
        assert_eq!(self_type_range(&tree, 3, 0..3), None, "the line of the index, not the next one");
        // Review of aed1110c: a line of attributes above the header is not in it; the header's own line is, indented or
        // after an attribute on it.
        let src = "#[cfg(all())]\nimpl Other for B {}\n";
        assert_eq!(self_type_range(&ridx_syntax::parse(src), 0, 0..13), None);
        let src = "/// doc\n#[cfg(all())]\n    impl Other for B {}\n";
        assert_eq!(self_type_range(&ridx_syntax::parse(src), 8, 8..21), None);
        assert_eq!(self_type_range(&ridx_syntax::parse(src), 22, 22..45).map(|r| &src[r]), Some("B"));
        let src = "#[cfg(all())] impl Other for B {}\n";
        assert_eq!(self_type_range(&ridx_syntax::parse(src), 0, 0..33).map(|r| &src[r]), Some("B"));
    }

    #[test]
    fn impl_headers_are_found() {
        for line in [
            "impl Tr for S {}",
            "    impl<T> Tr for Vec<T> {",
            "unsafe impl Send for S {}",
            "#[cfg(test)] impl Tr for S {}",
            "default unsafe impl<T> Tr for T {}",
            "impl<T: Clone> Tr for T where T: Copy {",
        ] {
            assert!(is_impl_header(line), "{line}");
        }
    }

    #[test]
    fn an_impl_keyword_elsewhere_or_a_longer_word_is_no_header() {
        for line in ["fn take(x: impl Tr) {}", "impl_tr!(S);", "implement(Tr);", "// impl Tr for S", "let f: Box<dyn Tr> = make();"] {
            assert!(!is_impl_header(line), "{line}");
        }
    }

    #[test]
    fn a_name_in_an_argument_a_bound_or_a_where_clause_is_not_at_the_head() {
        let at = |line: &str, name: &str| is_head_position(line, line.find(name).unwrap());
        assert!(at("impl Tr for S {}", "Tr"));
        assert!(at("impl<T: Send> Tr for S<T> {", "Tr"));
        assert!(at("unsafe impl Other for Tr {}", "Tr"));
        assert!(!at("impl Wrapper<Tr> for S {}", "Tr"));
        assert!(!at("impl<T: Tr> Other for T {}", "Tr"));
        assert!(!at("impl S where S: Tr {}", "Tr"));
        assert!(!at("impl Other for Vec<Tr> {", "Tr"));
        assert!(at("impl Fn() -> u8 for Tr {}", "Tr"));
    }
}
