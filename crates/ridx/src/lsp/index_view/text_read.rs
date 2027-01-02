/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the text of a file declares and brings in, for a crate that is known by its texts alone.

use crate::lsp::editing::alias_names::{Parsed, Text};
use crate::lsp::editing::test_code::{builds_of, Builds};
use crate::lsp::navigation::declared::{header_of, variants_of};
use ridx_format::raw_names;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, TokenKind};
use std::collections::{BTreeSet, HashMap};

/// An item that a module or a block declares.
pub(super) struct Own {
    /// The start of the block or the module.
    pub scope: usize,
    pub name: String,
    /// The byte that the name starts at.
    pub at: usize,
    pub kind: K,
    /// Which builds have it, by its own attributes.
    pub builds: Builds,
}

/// What a `use` brings in: one name, or all of a module.
pub(super) struct Brought {
    /// The starts of the blocks around it, and last that of the module.
    pub scopes: Vec<usize>,
    pub path: Vec<String>,
    /// The name that it gives. `None` for a `*`.
    pub name: Option<String>,
    /// Whether the path starts with `::`, or the name of a crate is all of it.
    pub is_of_crate: bool,
    /// Which builds have it, by its own attributes.
    pub builds: Builds,
}

/// `mod name { … }`
pub(super) struct Inline {
    /// The byte that it starts at, that of the module around it, and that of the name.
    pub scope: usize,
    pub around: usize,
    pub at: usize,
    pub name: String,
}

/// A name that is declared in something, and the byte that it starts at.
pub(super) type Part = (String, usize);

/// An `impl` of a type that has a name.
pub(super) struct Impl {
    /// The path of the type, and the starts of the blocks around it, and last that of the module.
    pub path: Vec<String>,
    pub scopes: Vec<usize>,
    /// Whether the path starts with `::`.
    pub is_of_crate: bool,
    pub is_of_trait: bool,
    pub items: Vec<Part>,
}

/// What the text of a file declares and brings in.
pub(super) struct Read {
    pub own: Vec<Own>,
    pub brought: Vec<Brought>,
    /// Each `extern crate a as b;`, by the name that it gives and that of the crate.
    pub linked: Vec<(String, String)>,
    /// The modules that are written in it.
    pub inline: Vec<Inline>,
    pub impls: Vec<Impl>,
    /// The items of the traits and the variants of the enums, by the byte that the name of each starts at.
    pub parts: HashMap<usize, Vec<Part>>,
    /// The names of the macros that it declares with `macro_rules!`.
    pub macros: BTreeSet<String>,
    /// The names of what it declares, in small letters.
    names: BTreeSet<String>,
    /// The names that can be those of variables or type parameters somewhere.
    bound: BTreeSet<String>,
}

/// The names in patterns and of parameters, and all in the calls of macros: what these are is not known.
fn bound_in(tree: &SyntaxTree<'_>) -> BTreeSet<String> {
    let names = tree.descendants(tree.root()).flat_map(|node| match tree.kind(node) {
        K::IdentPat | K::TypeParam | K::ConstParam => tree.child(node, K::Name).map_or(&[][..], |name| tree.tokens_of(name)),
        K::TokenTree => tree.tokens_of(node),
        _ => &[],
    });
    names.filter(|token| matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent)).map(|token| raw_names::of_token(token.text(tree.src)).to_string()).collect()
}

/// The name that the `extern crate` `node` gives, and that of the crate.
fn linked_by(tree: &SyntaxTree<'_>, node: NodeId) -> Option<(String, String)> {
    let names = tree.own_tokens(node).skip_while(|(_, token)| token.kind != TokenKind::Crate);
    let names: Vec<String> =
        names.filter(|(_, token)| matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent)).map(|(_, token)| raw_names::of_token(token.text(tree.src)).to_string()).collect();
    Some((names.last()?.clone(), names.first()?.clone()))
}

/// The functions, constants and types that the `impl` or the trait `node` has.
fn items_of(tree: &SyntaxTree<'_>, text: &Text, node: NodeId) -> Vec<Part> {
    let items = tree.child(node, K::ItemList).into_iter().flat_map(|list| tree.children(list));
    let names = items.filter(|&item| matches!(tree.kind(item), K::Fn | K::Const | K::TypeAlias)).filter_map(|item| tree.child(item, K::Name));
    names.map(|name| (text.plain(&tree.range(name)).to_string(), tree.range(name).start)).collect()
}

fn impl_at(parsed: &Parsed<'_>, node: NodeId) -> Option<Impl> {
    let (of_type, of_trait) = header_of(&parsed.tree, node)?;
    let (path, start) = parsed.names_to(of_type.start);
    Some(Impl {
        path: path.into_iter().map(str::to_string).collect(),
        scopes: parsed.scopes_around(start).into_iter().map(|(scope, _)| scope).collect(),
        is_of_crate: parsed.text.text[..start].trim_end().ends_with("::"),
        is_of_trait: of_trait.is_some(),
        items: items_of(&parsed.tree, parsed.text, node),
    })
}

impl Read {
    pub fn can_bind(&self, name: &str) -> bool {
        self.bound.contains(name)
    }

    /// Whether it can declare something that a search for `query`, in small letters, finds: the letters of that are in a name in this order.
    pub fn can_have(&self, query: &str) -> bool {
        let has_all = |name: &String| {
            let mut letters = name.chars();
            query.chars().all(|letter| letters.any(|own| own == letter))
        };
        self.names.iter().any(has_all)
    }

    pub fn of(text: &str) -> Self {
        let text = Text { file: String::new(), text: text.to_string() };
        let parsed = Parsed::new(&text);
        let tree = &parsed.tree;
        let own = parsed.declared.iter().filter_map(|(scope, name)| {
            let item = tree.parent(tree.covering(name.start))?;
            Some(Own { scope: *scope, name: text.plain(name).to_string(), at: name.start, kind: tree.kind(item), builds: builds_of(tree, item) })
        });
        let brought = parsed.imports.iter().filter(|import| !import.leaf.path.is_empty()).map(|import| {
            let start = import.leaf.path[0].start;
            let (path, mut name) = (parsed.path_of(import), import.name().map(|name| text.plain(name).to_string()));
            // `use one::made::{self};` gives `made`.
            if name.as_deref() == Some("self") {
                name = path.last().map(|last| last.to_string());
            }
            Brought {
                scopes: parsed.scopes_around(start).into_iter().map(|(scope, _)| scope).collect(),
                path: path.into_iter().map(str::to_string).collect(),
                name,
                is_of_crate: import.is_crate || text.text[..start].trim_end().ends_with("::"),
                builds: tree.covering_of(start, K::Use).map_or(Builds::ALL, |item| builds_of(tree, item)),
            }
        });
        let modules = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Module);
        let inline = modules.filter_map(|node| {
            let (items, name) = tree.child(node, K::ItemList).zip(tree.child(node, K::Name))?;
            let around = parsed.scopes_around(tree.range(node).start).last().map_or(0, |&(scope, _)| scope);
            Some(Inline { scope: tree.range(items).start, around, at: tree.range(name).start, name: text.plain(&tree.range(name)).to_string() })
        });
        let impls = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Impl).filter_map(|node| impl_at(&parsed, node));
        let parts: HashMap<usize, Vec<Part>> = tree
            .descendants(tree.root())
            .filter_map(|node| {
                let parts = match tree.kind(node) {
                    K::Trait => items_of(tree, &text, node),
                    K::Enum => variants_of(tree, node).map(|name| (text.plain(&name).to_string(), name.start)).collect(),
                    _ => return None,
                };
                Some((tree.range(tree.child(node, K::Name)?).start, parts))
            })
            .collect();
        let names = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Name).map(|name| tree.text(name).to_lowercase());
        // The tree has no node for a variant.
        let names = names.chain(parts.values().flatten().map(|(name, _)| name.to_lowercase()));
        let macros = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::MacroRules).filter_map(|node| tree.child(node, K::Name));
        Self {
            own: own.collect(),
            brought: brought.collect(),
            linked: tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::ExternCrate).filter_map(|node| linked_by(tree, node)).collect(),
            inline: inline.collect(),
            impls: impls.collect(),
            names: names.collect(),
            macros: macros.map(|name| text.plain(&tree.range(name)).to_string()).collect(),
            parts,
            bound: bound_in(tree),
        }
    }
}
