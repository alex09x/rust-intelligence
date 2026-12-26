/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Items that a module has once for each configuration: `#[cfg(unix)] fn page() {}` and `#[cfg(windows)] fn page() {}`, or two `use`s that give one
//! name, and fields and variants of a type. The code beside them names the one that is there, so a rename changes them together.

use super::conditions::{conditions_around, items_in, Macros};
use super::found::{documents_of, starts, Found};
use super::givers::place_in;
use super::places::{place, Place};
use super::setting::are_apart;
use super::uses::{text_of, uri_of};
use super::uses_left_out::Left;
use super::{about, byte_at, Asked, Handler, IndexView, World};
use crate::lsp::error::LspResult;
use crate::lsp::navigation::declared::conditional_parts;
use crate::lsp::protocol::uri_to_path;
use ridx_format::raw_names;
use ridx_syntax::name_res::can_leave_out;
use ridx_syntax::{use_leaves, NodeId, SyntaxKind as K, SyntaxTree};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::path::Path;

/// A file and the place of a name in it.
pub(super) type In = (String, Place);

impl IndexView {
    /// `answer`, that to a rename, with the edits of the items that other configurations have in place of the ones that it changes. `left`: what the
    /// answer has left.
    pub(super) fn with_alternatives(&mut self, msg: &Value, answer: Value, mut world: World<'_>, handler: &Handler<'_>, left: &mut Left) -> LspResult<Value> {
        let mut found = Found::new(msg, answer);
        // The edits whose alternatives were looked for, and those of the items that were asked about.
        let (mut seen, mut covered) = (HashSet::new(), HashSet::new());
        starts(&found.value, "", &mut covered);
        covered.retain(|place| !left.shared.contains(place));
        let mut refused: Vec<In> = Vec::new();
        loop {
            let mut others = self.in_other_lists(&found.value, &mut seen, &mut world);
            others.append(&mut left.others);
            others.retain(|other| !covered.contains(other));
            if others.is_empty() {
                // Code that is compiled names what this configuration has.
                let Some(place) = left.shared.pop_first() else { break };
                others.insert(place);
            }
            for (file, at) in others {
                let mut more = Left::default();
                let question = about(msg, &uri_of(&file, world.ov), at);
                let there = self.all_uses(&question, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler, &mut more);
                let there = there.ok().filter(|there| !documents_of(there).is_empty()).unwrap_or_default();
                if there.is_null() {
                    refused.push((file.clone(), at));
                }
                covered.insert((file, at));
                let mut changed = HashSet::new();
                starts(&there, "", &mut changed);
                covered.extend(changed.into_iter().filter(|place| !more.shared.contains(place)));
                left.add(more);
                left.shared.retain(|place| !covered.contains(place));
                found.add_moves(&there);
                for (uri, edits) in documents_of(&there) {
                    let file = uri_to_path(uri);
                    for edit in edits.as_array().into_iter().flatten() {
                        found.add_edit(&file, &uri_of(&file, world.ov), edit["range"].clone(), edit["newText"].as_str().unwrap_or_default());
                    }
                }
            }
        }
        if let Some((file, at)) = refused.first() {
            let text = now(file, &mut world);
            let name = raw_names::token_at(&text, byte_at(&text, *at)).map_or("", |name| raw_names::of_token(&text[name]));
            let root = world.mr.find_workspace_for_path(Path::new(file)).and_then(|ws| ws.workspace_root());
            let below =
                |file: &str| root.and_then(|root| Path::new(file).strip_prefix(root).ok()).map_or_else(|| file.to_string(), |file| file.display().to_string().replace('\\', "/"));
            let places: Vec<String> = refused.iter().map(|(file, at)| format!("{}:{}", below(file), at.0 + 1)).collect();
            self.messages.push(format!("Another configuration has something else called `{name}` that could not be renamed: {}.", places.join(", ")));
        }
        Ok(found.value)
    }

    /// The items that are written beside those that `answer` changes, for other configurations. `seen`: the edits that were looked at.
    fn in_other_lists(&self, answer: &Value, seen: &mut HashSet<In>, world: &mut World<'_>) -> BTreeSet<In> {
        let mut others = BTreeSet::new();
        for (uri, edits) in documents_of(answer) {
            let file = uri_to_path(uri);
            let edited: BTreeSet<Place> = edits.as_array().into_iter().flatten().filter_map(|edit| place(&edit["range"]["start"])).collect();
            if edited.iter().filter(|&&at| seen.insert((file.clone(), at))).count() > 0 {
                let (text, macros) = (now(&file, world), self.left_out.macros());
                let names: BTreeSet<usize> = edited.iter().map(|&at| byte_at(&text, at)).collect();
                others.extend(alternatives(&text, &names, macros).into_iter().map(|other| (file.clone(), place_in(&text, other.start))));
                for other in self.left_out.of_same_module(&file) {
                    let there = now(other, world);
                    others.extend(also_in(&there, &text, &names, macros).into_iter().map(|name| (other.clone(), place_in(&there, name.start))));
                }
            }
        }
        others
    }
}

/// The text that `file` has now.
pub(super) fn now(file: &str, world: &mut World<'_>) -> String {
    text_of(&Asked { uri: String::new(), file: file.to_string(), at: None }, world)
}

/// What an item has in common with others that have its name, as [`given`] tells it, where the name is, and whether other modules can use it.
struct Given {
    key: String,
    name: Range<usize>,
    is_seen: bool,
}

/// The names of `there` that its items have as those of `text` whose names start at one of `names`: both are the text of one module. What other modules
/// do not see each has for itself.
fn also_in(there: &str, text: &str, names: &BTreeSet<usize>, macros: &Macros) -> Vec<Range<usize>> {
    let seen_in = |text: &str| all_given(text, (0, macros)).into_iter().filter(|given| given.is_seen);
    let keys: BTreeSet<String> = seen_in(text).filter(|given| names.contains(&given.name.start)).map(|given| given.key).collect();
    seen_in(there).filter(|given| keys.contains(&given.key)).map(|given| given.name).collect()
}

/// The names that parts of `text` give in place of those that start at one of `names`: in the same list of items, and under conditions that never hold
/// together. `macros`: the ones that put conditions around what they are called with.
fn alternatives(text: &str, names: &BTreeSet<usize>, macros: &Macros) -> Vec<Range<usize>> {
    let mut lists = Vec::new();
    if text.contains("cfg") || macros.keys().any(|name| text.contains(name.as_str())) {
        add_conditional(text, (0, macros), &mut lists);
    }
    lists.retain(|parts| parts.iter().any(|given| names.contains(&given.name.start)));
    if lists.is_empty() {
        return Vec::new();
    }
    let tree = ridx_syntax::parse(text);
    let conditions = |given: &Given| conditions_around(&tree, given.name.start, macros);
    let mut found = Vec::new();
    for parts in &lists {
        let (renamed, others): (Vec<&Given>, Vec<&Given>) = parts.iter().partition(|given| names.contains(&given.name.start));
        for own in renamed {
            let twins = others.iter().filter(|other| other.key == own.key && are_apart(&conditions(own), &conditions(other)));
            found.extend(twins.map(|other| other.name.clone()));
        }
    }
    found
}

/// Adds what each list of items in `text`, which starts at the byte `base`, has under a condition.
fn add_conditional(text: &str, (base, macros): (usize, &Macros), lists: &mut Vec<Vec<Given>>) {
    let tree = ridx_syntax::parse(text);
    for list in tree.descendants(tree.root()).filter(|&node| matches!(tree.kind(node), K::SourceFile | K::ItemList | K::BlockExpr)) {
        let mut before = false;
        let mut parts = Vec::new();
        for part in tree.children(list) {
            if tree.kind(part) == K::Attr {
                before |= is_cfg(&tree, part);
                continue;
            }
            let own = tree.children(part).take_while(|&own| tree.kind(own) == K::Attr).any(|own| is_cfg(&tree, own));
            let called = items_in(&tree, part, macros);
            if let Some((start, text)) = called {
                add_conditional(text, (base + start, macros), lists);
            }
            if std::mem::take(&mut before) || own || called.is_some() {
                parts.extend(given(&tree, part, (base, macros)));
            }
        }
        lists.push(parts);
    }
    // `#[cfg(unix)] fd: i32` beside `#[cfg(windows)] fd: u64`.
    for item in tree.descendants(tree.root()) {
        let given = |(of, name): (&str, Range<usize>)| {
            let key = format!("{of}::{}", raw_names::of_token(&text[name.clone()]));
            Given { key, name: base + name.start..base + name.end, is_seen: true }
        };
        lists.push(conditional_parts(&tree, item).into_iter().map(given).collect());
    }
}

fn is_cfg(tree: &SyntaxTree<'_>, attribute: NodeId) -> bool {
    can_leave_out(tree.src, tree.tokens_of(attribute))
}

fn all_given(text: &str, at: (usize, &Macros)) -> Vec<Given> {
    let tree = ridx_syntax::parse(text);
    tree.children(tree.root()).flat_map(|item| given(&tree, item, at)).collect()
}

/// What `item` gives to the code around it, by what two of one name have alike: `page`, and `impl Shape page` for what it adds to a type. The text
/// of `tree` starts at the byte `base`.
fn given(tree: &SyntaxTree<'_>, item: NodeId, (base, macros): (usize, &Macros)) -> Vec<Given> {
    let is_seen = tree.child(item, K::Visibility).is_some();
    let named = |name: Range<usize>| Given { key: raw_names::of_token(&tree.src[name.clone()]).to_string(), name: base + name.start..base + name.end, is_seen };
    // What an item has between its braces, behind a word for that item.
    let inside = |of: &str| -> Vec<Given> {
        let own = tree.child(item, K::ItemList).into_iter().flat_map(|list| tree.children(list)).flat_map(|own| given(tree, own, (base, macros)));
        own.map(|own| Given { key: format!("{of} {}", own.key), ..own }).collect()
    };
    match tree.kind(item) {
        K::Use => {
            let names = use_leaves(tree, item).into_iter().filter(|leaf| !leaf.is_glob).filter_map(|leaf| leaf.alias.or_else(|| leaf.path.last().cloned()));
            names.map(named).collect()
        }
        K::Impl => {
            let words = tree.tokens_of(item).iter().filter(|token| !token.is_trivia()).map(|token| token.text(tree.src));
            inside(&words.skip_while(|word| *word != "impl").take_while(|word| *word != "{").collect::<Vec<_>>().join(" "))
        }
        // What code names in one `mod sys {}`, it names in the other one too.
        K::Module => {
            let Some(own) = tree.child(item, K::Name).map(|name| named(tree.range(name))) else { return Vec::new() };
            let inside = inside(&format!("mod {}", own.key));
            std::iter::once(own).chain(inside).collect()
        }
        K::MacroCall => items_in(tree, item, macros).map_or_else(Vec::new, |(start, text)| all_given(text, (base + start, macros))),
        K::ExprStmt | K::LetStmt => Vec::new(),
        _ => tree.child(item, K::Name).map(|name| named(tree.range(name))).into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::conditions::conditions_of_macros;
    use super::*;

    #[test]
    fn what_other_configurations_have_in_place_of_an_item() {
        let text = "#[cfg(unix)]\nfn page() {}\n#[cfg(windows)]\nfn page() {}\nfn other() {}\n#[cfg(unix)]\npub use a::{Handle, More as Less};\n#[cfg(windows)]\npub use b::Handle;\n#[cfg(windows)]\n\
                    struct Less;\nmod inner { #[cfg(windows)] fn page() {} }\n#[cfg(unix)]\nimpl Shape { fn area() {} }\n#[cfg(windows)]\nimpl Shape { fn area() {} fn page() {} }\n#[cfg(windows)]\nimpl Form { fn area() {} }\n\
                    struct File { #[cfg(unix)] fd: i32,\n#[cfg(windows)] pub(crate) fd: u64 }\nenum Kind { #[cfg(unix)] Fd(i32),\n#[cfg(windows)] Fd(u64),\nA { #[cfg(unix)] a: u8,\n#[cfg(windows)] a: u8 }, B { \
                    #[cfg(windows)] a: u8 } }\n#[cfg(windows)] mod doc { pub use a::Pipe2 as Pipe; }\n#[cfg(not(windows))] mod doc { pub struct Pipe; }\n\
                    enum Of { #[cfg(unix)] C { c: u8 },\n#[cfg(windows)] C { c: u16 } }\n#[cfg(unix)] mod signal;\n#[cfg(unix)] pub fn signal() {}\n";
        let lines = |mark: &str| -> Vec<usize> {
            let at = text.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap();
            alternatives(text, &BTreeSet::from([at]), &Macros::new()).into_iter().map(|name| text[..name.start].matches('\n').count() + 1).collect()
        };
        assert_eq!([lines("fn |page"), lines("a::{|Handle"), lines("as |Less"), lines("struct |Less")], [vec![4], vec![9], vec![11], vec![7]]);
        assert_eq!((lines("Shape { fn |area"), lines("Form { fn |area"), lines("fn |other"), lines("|More")), (vec![16], vec![], vec![], vec![]));
        assert_eq!((lines("|fd: i32"), lines("|Fd(i32)"), lines("A { #[cfg(unix)] |a")), (vec![20], vec![22], vec![24]));
        assert_eq!((lines("C { |c: u8"), lines("mod |signal"), lines("fn |signal")), (vec![28], vec![], vec![]));
        assert_eq!((lines("mod |doc { pub use"), lines("as |Pipe"), lines("mod |inner")), (vec![26], vec![26], vec![]));
    }
    #[test]
    fn items_in_calls_of_macros() {
        let text = "cfg_net! {\n    mod tcp;\n    pub use tcp::{Stream, Other as Listener};\n    impl Of { pub fn len() {} }\n}\ncfg_not_net! {\n    pub struct Stream;\n    other! { struct Listener; }\n    \
                    impl Of { fn len() {} }\n}\nstruct Listener;\n";
        let macros = conditions_of_macros("macro_rules! cfg_net { ($i:item) => { #[cfg(net)] $i } } macro_rules! cfg_not_net { ($i:item) => { #[cfg(not(net))] $i } }");
        let at = |mark: &str| BTreeSet::from([text.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap()]);
        let lines = |names: Vec<Range<usize>>| -> Vec<usize> { names.into_iter().map(|name| text[..name.start].matches('\n').count() + 1).collect() };
        assert_eq!([at("{|Stream"), at("fn |len"), at("as |Listener")].map(|names| lines(alternatives(text, &names, &macros))), [vec![7], vec![9], vec![]]);
        assert!(alternatives(text, &at("{|Stream"), &Macros::new()).is_empty());
        let there = "fn len() {}\nimpl Of {\n    pub fn len() {}\n}\nmod inner { pub struct Stream; }\npub struct Stream;\nstruct Listener;\n";
        let also = |mark: &str| -> Vec<usize> { also_in(there, text, &at(mark), &macros).into_iter().map(|name| there[..name.start].matches('\n').count() + 1).collect() };
        assert_eq!([also("{|Stream"), also("fn |len"), also("struct |Listener")], [vec![6], vec![3], vec![]]);
    }
}
