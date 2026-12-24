/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is known of a file when an item in it was typed or edited: all that the index has of the others, what macros made of their
//! calls too (issue #142).

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::json;
use std::path::PathBuf;

const TOOLS: &str = "#[macro_export]
macro_rules! made {
    ($(#[$meta:meta])* $vis:vis struct $name:ident<$($life:lifetime),*; $($param:ident $(: $bound:path)?),*> { $($field:ident: $ty:ty),* $(,)? }) => {
        $crate::made! { @struct [$(#[$meta])* $vis] $name [$($life),*] [$($param $(: $bound)?),*] { $($field: $ty),* } }
    };
    (@struct [$($head:tt)*] $name:ident [$($life:lifetime),*] [$($param:ident $(: $bound:path)?),*] { $($field:ident: $ty:ty),* }) => {
        $($head)* struct $name<$($life,)* $($param $(: $bound)?),*> { $($field: $ty),* }
        impl<$($life,)* $($param $(: $bound)?),*> $name<$($life,)* $($param),*> {
            pub fn both(&self) -> ($(&$ty,)*) {
                ($(&self.$field,)*)
            }
        }
    };
}
";
/// Writes a struct with the name and the field that it is given, and a method.
const PROCS: &str = "use proc_macro::TokenStream;

#[proc_macro]
pub fn shown(input: TokenStream) -> TokenStream {
    let given = input.to_string();
    let (name, field) = given.split_once(',').unwrap();
    format!(\"pub struct {name} {{ pub {field}: u8 }} impl {name} {{ pub fn twice(&self) -> u16 {{ 2 }} }}\").parse().unwrap()
}
";
const LIB: &str = "tools::made! {
    /// Held.
    pub struct Held<'a; T: Clone, U> { first: &'a T, second: U }
}
procs::shown!(Shown, value);

mod chosen;
pub use self::chosen::Chosen;

pub enum Kind {
    Small(u8),
    Large,
}
use Kind::*;

pub struct Only<T>(pub T);

impl<T: Copy> Only<T> {
    pub fn copied(&self) -> T {
        self.0
    }
}

#[allow(dead_code)]
impl<T> Only<T> {
    pub fn held(&self) -> &T {
        &self.0
    }

    pub fn again(&self) -> &T
    where
        T: Copy,
    {
        self.held()
    }
}

pub trait Twin {
    fn twin(&self) {}
}
impl<T: Copy> Twin for Only<T> {}

pub struct Never;

pub struct Parts {
    #[cfg(any())]
    pub off: u8,
    #[cfg(any())]
    pub size: u8,
    #[cfg(all())]
    pub size: u16,
}

pub fn uses(held: Held<'_, u8, u16>, shown: Shown, chosen: Chosen, only: Only<Never>, parts: Parts, kind: Kind) {
    let near = held.second;
    let both = held.both();
    let given = shown.value;
    let twice = shown.twice();
    let wide = chosen.wide;
    let kept = only.held();
    let size = parts.size;
    if let Small(small) = kind {
        let small = small;
    }
}
";
/// The modules of a call that the compiler expands by itself, under a condition that only the target tells.
const CHOSEN: &str = "cfg_select! {
    target_feature = \"none\" => {
        mod none;
        use none as imp;
    }
    any(
        target_feature = \"neon\",
        // Of the other targets that this is tested on.
        target_feature = \"sse2\",
    ) => {
        mod some;
        use some as imp;
    }
    _ => {
        mod none;
        use none as imp;
    }
}
pub use self::imp::Chosen;
";
const SOME: &str = "use super::super::Never;

pub struct Chosen {
    pub wide: u32,
}

impl Chosen {
    pub fn never(&self) -> Never {
        let near = Never;
        near
    }
}
";

struct Project {
    server: Server,
    lib: PathBuf,
    _dir: TestDir,
}

impl Project {
    fn new() -> Option<Self> {
        let driver = find_driver_binary()?;
        let dir = new_test_dir("ridx_item_edit");
        let root = dir.0.canonicalize().unwrap().join("ws");
        let package = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{more}");
        write(&root, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"tools\", \"procs\"]\nresolver = \"2\"\n");
        write(&root, "tools/Cargo.toml", &package("tools", ""));
        write(&root, "tools/src/lib.rs", TOOLS);
        write(&root, "procs/Cargo.toml", &package("procs", "\n[lib]\nproc-macro = true\n"));
        write(&root, "procs/src/lib.rs", PROCS);
        write(&root, "app/Cargo.toml", &package("app", "\n[dependencies]\ntools = { path = \"../tools\" }\nprocs = { path = \"../procs\" }\n"));
        write(&root, "app/src/lib.rs", LIB);
        write(&root, "app/src/chosen/mod.rs", CHOSEN);
        write(&root, "app/src/chosen/some.rs", SOME);
        try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
        Some(Self { server: Server::start(&root), lib: root.join("app/src/lib.rs"), _dir: dir })
    }

    /// The types that hover shows for the variables of the last function of `text`.
    fn types(&mut self, text: &str) -> Vec<String> {
        self.types_of(text, &["near", "both", "given", "twice", "wide", "kept", "size", "small"])
    }

    /// Each is on a line that is new: the index has no type for it.
    fn types_of(&mut self, text: &str, names: &[&str]) -> Vec<String> {
        let text = &text.replace(";\n", "; // now\n");
        let uri = self.server.open_with(&self.lib, text);
        let mut shown = |name: &str| {
            let (line, character) = place(text, &format!("let |{name} ="));
            let answer =
                self.server.send(json!({ "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } } }));
            let value = answer["result"]["contents"]["value"].as_str().unwrap_or_default();
            value.lines().find_map(|line| line.strip_prefix(&format!("let {name}: "))).unwrap_or("-").to_string()
        };
        names.iter().copied().map(&mut shown).collect()
    }

    fn members(&mut self, text: &str, mark: &str) -> Vec<String> {
        let items = self.server.ask("completion", &self.lib, text, mark);
        let mut labels: Vec<String> =
            items["items"].as_array().unwrap().iter().filter(|item| matches!(item["kind"].as_u64(), Some(2 | 5))).map(|item| item["label"].as_str().unwrap().to_string()).collect();
        labels.retain(|label| !label.contains("(as ") || label.contains("Twin"));
        labels.sort();
        labels
    }
}

#[test]
fn what_macros_made_is_known_after_an_item_was_typed() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    let all = ["u16", "(&&u8, &u16)", "u8", "u16", "u32", "&Never", "u16", "u8"];
    assert_eq!(project.types(LIB), all);
    let added = format!("{LIB}\npub struct Added {{\n    pub new: u8,\n}}\n");
    assert_eq!(project.types(&added), all);
    // Also below other items, and with a body edited.
    let above = format!("pub fn above() {{}}\n\n{}", LIB.replace("&self.0\n", "let of = &self.0;\n        of\n"));
    assert_eq!(project.types(&above), all);
    for text in [LIB, &added, &above] {
        // The bounds of an `impl` count: `Never` is not `Copy`. So do those that a method has for itself.
        assert_eq!(project.members(text, "only.|held()"), ["again", "held"], "{text}");
        assert_eq!(project.members(text, "self.|held()"), ["again", "copied", "held", "twin(as Twin)"], "{text}");
        assert_eq!(project.members(text, "&self.|0"), ["0", "again", "held"], "{text}");
        assert_eq!(project.members(text, "shown.|value"), ["twice", "value"], "{text}");
        assert_eq!(project.members(text, "parts.|size"), ["size"], "{text}");
    }
}

#[test]
fn a_module_of_a_call_has_its_place_after_an_item_was_typed() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    project.lib = project.lib.with_file_name("chosen/some.rs");
    for text in [SOME, &format!("pub fn above() {{}}\n\n{SOME}")] {
        assert_eq!(project.types_of(text, &["near"]), ["Never"], "{text}");
    }
}

#[test]
fn a_call_that_is_edited_has_what_it_still_names() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    // A field more in the call of a macro that ridx expands, and another one in that of one that it cannot.
    let held = LIB.replace("second: U }", "third: U, second: U }");
    assert_eq!(project.types(&held)[..4], ["u16", "(&&u8, &u16)", "u8", "u16"]);
    assert_eq!(project.members(&held, "held.|second"), ["both", "first", "second"]);
    let shown = LIB.replace("(Shown, value)", "(Shown, other)");
    assert_eq!(project.types(&shown)[..4], ["u16", "(&&u8, &u16)", "-", "u16"]);
    assert_eq!(project.members(&shown, "shown.|value"), ["twice"]);
}

#[test]
fn an_edited_item_has_what_the_text_gives_it() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    let text = LIB.replace("    #[cfg(any())]\n    pub off: u8,\n", "    #[cfg(any())]\n    pub off: u8,\n    pub new: u64,\n");
    assert_eq!(project.members(&text, "parts.|size"), ["new", "size"]);
    assert_eq!(project.types(&text)[6], "u16");
    assert_eq!(project.types(&LIB.replace("pub size: u16", "pub size: u32"))[6], "u32");
    // The attribute is still the same.
    let text = LIB.replace("    pub fn again", "    pub fn newer(&self) {}\n\n    pub fn again");
    assert_eq!(project.members(&text, "only.|held()"), ["again", "held", "newer"]);
}
