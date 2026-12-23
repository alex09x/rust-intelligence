/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! SCIP symbol strings of what the index names by a compiler path. `a::Shape::area` of crate `app` becomes
//! `rust-intelligence cargo app 0.1.0 app/a/Shape#area().`, a method of a trait's implementation
//! `app/impl#[Shape][Area]area().`. A raw identifier keeps its `r#`: readers compare the name with the source text.

use ridx_format::{item_path, DefKind};
use scip::types::symbol_information::Kind;
use std::collections::HashMap;

pub(super) const SCHEME: &str = "rust-intelligence";

/// `path` cut at the `::` outside brackets: `<a::B as C>::d` is `<a::B as C>` and `d`. The arguments of a path in
/// expression form (`Vec::<u8>::new`) name nothing and are left out.
pub(super) fn segments(path: &str) -> Vec<&str> {
    let b = path.as_bytes();
    let (mut cuts, mut depth) = (vec![0], 0i32);
    for i in 0..b.len() {
        match b[i] {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if i > 0 && b[i - 1] == b'-' => {}
            b'>' | b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0 && b.get(i + 1) == Some(&b':') => cuts.push(i + 2),
            _ => {}
        }
    }
    let ends = cuts.iter().skip(1).map(|c| c - 2).chain([b.len()]);
    let parts = cuts.iter().zip(ends).map(|(&start, end)| (start, &path[start..end]));
    parts.filter(|(start, s)| *start == 0 || !s.starts_with('<') || s.starts_with("<impl ") || s.contains(" as ")).map(|(_, s)| s).collect()
}

/// The last segment of a path without the arguments of a generic (`fmt<T>`).
fn last_segment(path: &str) -> &str {
    let last = segments(path).last().copied().unwrap_or(path);
    if last.starts_with('<') {
        last
    } else {
        last.split('<').next().unwrap_or(last)
    }
}

/// The name a path ends with, without `r#`.
pub(super) fn last_name(path: &str) -> &str {
    let last = last_segment(path);
    last.strip_prefix("r#").unwrap_or(last)
}

fn escaped(name: &str) -> String {
    if !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'+' | b'-' | b'$')) {
        name.to_string()
    } else {
        format!("`{}`", name.replace('`', "``"))
    }
}

/// The descriptor of an item by its kind.
fn descriptor(name: &str, kind: DefKind) -> String {
    let n = escaped(name);
    match kind {
        DefKind::Mod => format!("{n}/"),
        DefKind::Fn | DefKind::AssocFn => format!("{n}()."),
        DefKind::Macro => format!("{n}!"),
        DefKind::Const | DefKind::Static | DefKind::AssocConst | DefKind::Field => format!("{n}."),
        _ => format!("{n}#"),
    }
}

/// The descriptor of a path segment before the last: an implementation (`<T as Trait>`, `<impl Trait for T>`), or the
/// item `kind` says; one of unknown kind by how Rust spells it, a type with a capital.
fn container(segment: &str, kind: Option<DefKind>) -> String {
    if let Some(inner) = segment.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        let (ty, of) = match inner.strip_prefix("impl ") {
            Some(rest) => rest.split_once(" for ").map_or((rest, None), |(t, ty)| (ty, Some(t))),
            None => inner.split_once(" as ").map_or((inner, None), |(ty, t)| (ty, Some(t))),
        };
        return format!("impl#[{}]{}", escaped(ty), of.map(|t| format!("[{}]", escaped(t))).unwrap_or_default());
    }
    let name = segment.split('<').next().unwrap_or(segment);
    let kind = kind.unwrap_or(if name.starts_with(char::is_uppercase) { DefKind::Struct } else { DefKind::Mod });
    descriptor(name, kind)
}

/// The package a symbol belongs to, as Cargo names it.
pub(super) struct Package {
    pub name: String,
    pub version: String,
}

/// The symbol of `path` in crate `krate` of `package`; `kind_of` gives the kind of the item at a path from the root of the
/// crate.
pub(super) fn symbol(package: &Package, krate: &str, path: &str, kind: DefKind, kind_of: impl Fn(&str) -> Option<DefKind>) -> String {
    let path = item_path::to_root(path, krate);
    let or_dot = |s: &str| if s.is_empty() { ".".to_string() } else { s.replace(' ', "  ") };
    let mut out = format!("{SCHEME} cargo {} {} {}/", or_dot(&package.name), or_dot(&package.version), escaped(krate));
    let parts = segments(path);
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        // A slice of `path`, so its end is the prefix's.
        let end = part.as_ptr() as usize + part.len() - path.as_ptr() as usize;
        out.push_str(&container(part, kind_of(&path[..end])));
    }
    if !path.is_empty() {
        out.push_str(&descriptor(last_segment(path), kind));
    }
    out
}

/// `symbol` for the `n`th further item of that name and kind (two targets of one name, `cfg` twins): a namespace of its
/// own before the name, so the name stays the last descriptor.
pub(super) fn disambiguated(symbol: &str, krate: &str, n: usize) -> String {
    let head = format!(" {}/", escaped(krate));
    match symbol.find(&head) {
        Some(at) => format!("{}+{n}/{}", &symbol[..at + head.len()], &symbol[at + head.len()..]),
        None => format!("{symbol}+{n}/"),
    }
}

/// Whether the syntax tree has a node for the whole declaration.
pub(super) fn is_item(kind: DefKind) -> bool {
    !matches!(kind, DefKind::Variant | DefKind::Field)
}

/// `SymbolInformation.kind`. `of_trait`: the item is declared in a trait.
pub(super) fn information_kind(kind: DefKind, of_trait: bool, takes_self: bool) -> Kind {
    match kind {
        DefKind::Mod => Kind::Module,
        DefKind::Struct | DefKind::StructCtor => Kind::Struct,
        DefKind::Union => Kind::Union,
        DefKind::Enum => Kind::Enum,
        DefKind::Variant | DefKind::VariantCtor => Kind::EnumMember,
        DefKind::Trait | DefKind::TraitAlias => Kind::Trait,
        DefKind::TyAlias => Kind::TypeAlias,
        DefKind::ForeignTy => Kind::Type,
        DefKind::AssocTy => Kind::AssociatedType,
        DefKind::Fn => Kind::Function,
        DefKind::AssocFn if of_trait => Kind::TraitMethod,
        DefKind::AssocFn if takes_self => Kind::Method,
        DefKind::AssocFn => Kind::StaticMethod,
        DefKind::Const | DefKind::AssocConst => Kind::Constant,
        DefKind::Static => Kind::StaticVariable,
        DefKind::Field => Kind::Field,
        DefKind::Macro => Kind::Macro,
        _ => Kind::UnspecifiedKind,
    }
}

/// The symbols given out so far, each to one item.
#[derive(Default)]
pub(super) struct Symbols {
    by_text: HashMap<String, u32>,
    pub list: Vec<String>,
}

impl Symbols {
    /// The id of a symbol of its own: another one when `symbol` is taken.
    pub fn unique(&mut self, symbol: String, krate: &str) -> u32 {
        let mut text = symbol.clone();
        for n in 1.. {
            if !self.by_text.contains_key(&text) {
                break;
            }
            text = disambiguated(&symbol, krate, n);
        }
        self.shared(text)
    }

    /// The id of `symbol`, the same one each time.
    pub fn shared(&mut self, symbol: String) -> u32 {
        if let Some(&id) = self.by_text.get(&symbol) {
            return id;
        }
        let id = self.list.len() as u32;
        self.list.push(symbol.clone());
        self.by_text.insert(symbol, id);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_symbols_of_compiler_paths() {
        let package = Package { name: "my-app".into(), version: "0.1.0".into() };
        let kinds = |p: &str| match p {
            "a" => Some(DefKind::Mod),
            "a::Shape" => Some(DefKind::Enum),
            "outer" | "my_app" => Some(DefKind::Fn),
            _ => None,
        };
        let s = |path: &str, kind| symbol(&package, "my_app", path, kind, kinds).strip_prefix("rust-intelligence cargo my-app 0.1.0 my_app/").unwrap().to_string();
        assert_eq!(s("a::Shape", DefKind::Enum), "a/Shape#");
        assert_eq!(s("a::Shape::area", DefKind::AssocFn), "a/Shape#area().");
        assert_eq!(s("a::Shape::Circle", DefKind::Variant), "a/Shape#Circle#");
        assert_eq!(s("a::Shape::Square::side", DefKind::Field), "a/Shape#Square#side.");
        assert_eq!(s("outer::inner", DefKind::Fn), "outer().inner().");
        assert_eq!(s("twice", DefKind::Macro), "twice!");
        assert_eq!(s("<a::Shape as core::fmt::Display>::fmt", DefKind::AssocFn), "impl#[`a::Shape`][`core::fmt::Display`]fmt().");
        assert_eq!(s("a::<impl Tr for Fn(u8) -> u8>::f", DefKind::AssocFn), "a/impl#[`Fn(u8) -> u8`][Tr]f().");
        assert_eq!(s("a::r#type", DefKind::Fn), "a/`r#type`().");
        assert_eq!(s("r#mod::f", DefKind::Fn), "`r#mod`/f().");
        assert_eq!(s("", DefKind::Mod), "");
        // What starts with the name of the crate is complete: the `f` at the root, and an item named like the crate.
        assert_eq!((s("my_app", DefKind::Mod), s("my_app::f", DefKind::Fn)), (String::new(), "f().".to_string()));
        assert_eq!((s("my_app::my_app", DefKind::Fn), s("my_app::my_app::f", DefKind::Fn)), ("my_app().".to_string(), "my_app().f().".to_string()));
    }

    #[test]
    fn test_two_items_of_one_path_have_two_symbols() {
        let mut symbols = Symbols::default();
        let of = |s: &mut Symbols| s.unique("rust-intelligence cargo a 1 a/Foo#".into(), "a") as usize;
        let ids = [of(&mut symbols), of(&mut symbols), of(&mut symbols)];
        assert_eq!(ids.map(|i| symbols.list[i].rsplit(' ').next().unwrap().to_string()), ["a/Foo#", "a/+1/Foo#", "a/+2/Foo#"]);
        assert_eq!(symbols.shared("rust-intelligence cargo a 1 a/Foo#".into()), 0);
    }

    #[test]
    fn test_the_name_a_path_ends_with() {
        for (path, name) in [("a::b", "b"), ("a::r#fn", "fn"), ("<A as B<c::D>>::e", "e"), ("A::<u8>::new", "new"), ("m::f<T>", "f"), ("x", "x")] {
            assert_eq!(last_name(path), name, "{path}");
        }
    }
}
