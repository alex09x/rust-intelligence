/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The links of doc comments (issue #120): definition, declaration and hover on each name of the path lead to the item that this part of it
//! names.

use super::edited_questions_tests::{Edited, BROKEN};
use super::lock_indexer_test;
use serde_json::json;
use std::path::Path;

const LIB: &str = "//! Tools, see [`tools::make`] and [`Small`], or [`two`].

pub mod tools;
pub mod other;

/// See [`Kind::Slow::delay`], [`Kind::Fast`], [`Wide::grow`] and [`Self::size`].
#[derive(Default)]
pub struct Root {
    /// As [`Self::name`], [`str::len`], [u8] and [`slice::iter`].
    pub size: u8,
    pub name: String,
}

pub enum Kind {
    /// Not [`Self::Slow`].
    Fast,
    Slow {
        delay: u8,
    },
}

pub trait Wide {
    type Unit;
    /// Gives [`Self::Unit`], by [`Self::grow`].
    fn grow(&self) -> Self::Unit;
}

/// For [`Root`].
impl Wide for Root {
    type Unit = u8;
    /// Of [`Self::size`], [`Self::Unit`].
    fn grow(&self) -> u8 {
        self.size
    }
}

/// Another name of [`tools::Made`].
pub type Small = tools::Made;

/// Calls [`made!`], [`macro@made`] or [`made!()`].
#[macro_export]
macro_rules! made {
    () => {
        $crate::tools::make()
    };
}
";
const TOOLS: &str = "/// Makes one, see [`Made::size`] and [`other::Made`].
pub fn make() -> Made {
    Made { size: 1 }
}
pub struct Made {
    pub size: u8,
}
impl Made {
    /// Like [`make()`], [`Self::size`], [`Vec::push`].
    pub fn grown(&self) -> u8 {
        self.size + 1
    }
}
use crate::other;
";
const OTHER: &str = "/// Another one, see [`Made::size`] and [`Self::size`], or [the tools](crate::tools::make), [these][tools] and [made].
///
/// [tools]: super::tools
/// [made]: fn@crate::tools::make
pub struct Made {
    pub size: u16,
}
/**
 * See [`struct@Made`],
 * [`Made`](super::tools::Made), [the
 * maker
 * ](super::tools::make).
 */
pub fn beside() {}
";
const TWO: &str = "//! Uses [`one::tools::make`] and [the size](one::other::Made::size). The [new
//! one](Made).
#[cfg(not(test))]
use std::fmt;
#[cfg(any(doc, unknown))]
use one::other::Made;
#[cfg(not(doc))]
use std::fmt::Error as Made;

/// [`main`] and [`one::made!`], or [`Made`].
pub fn two() -> Result<(), fmt::Error> {
    Ok(())
}
";

/// Each mark, and what it leads to: a file and the text of the line there.
const LINKS: [(&str, &str, &str, &str); 48] = [
    ("lib", "too|ls::make", "tools", ""),
    ("lib", "tools::ma|ke", "tools", "pub fn make()"),
    ("lib", "[`Sm|all`]", "lib", "pub type Small"),
    ("lib", "[`Ki|nd::Slow::delay`]", "lib", "pub enum Kind"),
    ("lib", "[`Kind::Sl|ow::delay`]", "lib", "    Slow {"),
    ("lib", "[`Kind::Slow::del|ay`]", "lib", "        delay: u8"),
    ("lib", "[`Kind::Fa|st`]", "lib", "    Fast,"),
    ("lib", "[`Wi|de::grow`]", "lib", "pub trait Wide"),
    ("lib", "[`Wide::gr|ow`]", "lib", "    fn grow(&self) -> Self::Unit"),
    ("lib", "[`Wide::grow`] and [`Self::si|ze`]", "lib", "    pub size: u8"),
    ("lib", "[`Se|lf::name`]", "lib", "pub struct Root"),
    ("lib", "[`Self::na|me`]", "lib", "    pub name: String"),
    ("lib", "[`str::l|en`]", "mod", "    pub const fn len(&self)"),
    ("lib", "[u|8]", "primitive_docs", "u8"),
    ("lib", "[`slice::it|er`]", "mod", "    pub const fn iter(&self)"),
    ("lib", "[`Self::Sl|ow`]", "lib", "    Slow {"),
    ("lib", "[`Self::Un|it`], by", "lib", "    type Unit;"),
    ("lib", "by [`Self::gr|ow`]", "lib", "    fn grow(&self) -> Self::Unit"),
    ("lib", "[`Ro|ot`]", "lib", "pub struct Root"),
    ("lib", "Of [`Self::si|ze`]", "lib", "    pub size: u8"),
    ("lib", "size`], [`Self::Un|it`].", "lib", "    type Unit;"),
    ("lib", "[`tools::Ma|de`]", "tools", "pub struct Made"),
    ("lib", "[`ma|de!`]", "lib", "macro_rules! made"),
    ("lib", "[`macro@ma|de`]", "lib", "macro_rules! made"),
    ("lib", "[`ma|de!()`]", "lib", "macro_rules! made"),
    ("tools", "[`Ma|de::size`]", "tools", "pub struct Made"),
    ("tools", "[`Made::si|ze`]", "tools", "    pub size: u8"),
    ("tools", "[`oth|er::Made`]", "other", ""),
    ("tools", "[`other::Ma|de`]", "other", "pub struct Made"),
    ("tools", "[`ma|ke()`]", "tools", "pub fn make()"),
    ("tools", "[`Self::si|ze`]", "tools", "    pub size: u8"),
    ("tools", "[`Vec::pu|sh`]", "mod", "    pub fn push("),
    ("other", "[`Ma|de::size`]", "other", "pub struct Made"),
    ("other", "[`Made::si|ze`]", "other", "    pub size: u16"),
    ("other", "[`Self::si|ze`]", "other", "    pub size: u16"),
    ("other", "[the to|ols]", "tools", "pub fn make()"),
    ("other", "(crate::tools::ma|ke)", "tools", "pub fn make()"),
    ("other", "[the|se][tools]", "tools", ""),
    ("other", "and [ma|de]", "tools", "pub fn make()"),
    ("other", "[tools]: super::too|ls", "tools", ""),
    ("other", "[`struct@Ma|de`]", "other", "pub struct Made"),
    ("other", "[`Ma|de`](super::tools::Made)", "tools", "pub struct Made"),
    ("other", " * mak|er", "tools", "pub fn make()"),
    ("main", "one::tools::ma|ke", "tools", "pub fn make()"),
    ("main", "[the si|ze]", "other", "    pub size: u16"),
    ("main", "//! on|e](", "other", "pub struct Made"),
    ("main", "one](Ma|de)", "other", "pub struct Made"),
    ("main", "or [`Ma|de`]", "other", "pub struct Made"),
];

fn workspace(name: &str) -> Option<Edited> {
    let package = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}");
    let (one, two) = (package("one", ""), package("two", "[dependencies]\none = { path = \"../one\" }\n"));
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"one\", \"two\"]\nresolver = \"2\"\n"),
        ("one/Cargo.toml", &one),
        ("two/Cargo.toml", &two),
        ("one/src/lib.rs", LIB),
        ("one/src/tools.rs", TOOLS),
        ("one/src/other.rs", OTHER),
        ("two/src/main.rs", &format!("{TWO}fn main() {{}}\n")),
    ];
    Edited::of_files(name, &files)
}

/// Where the answer to a request at `mark` leads to: the name of the file and the text of the line.
fn target(e: &mut Edited, method: &str, file: &Path, mark: &str) -> Option<(String, String)> {
    let found = e.ask(&format!("textDocument/{method}"), file, mark, json!({}))["result"].clone();
    let found = if found.is_array() { found[0].clone() } else { found };
    let of = std::path::PathBuf::from(crate::lsp::protocol::uri_to_path(found["uri"].as_str()?));
    let text = e.texts.get(&of).cloned().or_else(|| std::fs::read_to_string(&of).ok())?;
    let line = text.lines().nth(found["range"]["start"]["line"].as_u64()? as usize)?.to_string();
    Some((of.file_stem()?.to_str()?.to_string(), line))
}

#[test]
fn each_name_of_a_link_leads_to_its_item() {
    let _lock = lock_indexer_test();
    let Some(mut e) = workspace("ridx_doc_links") else { return };
    let files: Vec<_> = e.texts.clone().into_iter().collect();
    let mut wrong = Vec::new();
    for state in ["closed", "open", "moved", "edited"] {
        for (file, text) in &files {
            let text = match state {
                "moved" => text.replacen("\n\n", "\n\n// A line more.\n\n", 1),
                "edited" => {
                    text.lines()
                        .map(|line| if line.trim_start().starts_with(['/', '*', '#']) || line.is_empty() { format!("{line}\n") } else { format!("{line} //\n") })
                        .collect::<String>()
                        + BROKEN
                }
                _ => text.clone(),
            };
            if state != "closed" {
                e.edit(file, &text);
            }
        }
        for (file, mark, of, line) in LINKS {
            let path = files.iter().find(|(path, _)| path.file_stem().is_some_and(|stem| stem == file)).unwrap().0.clone();
            let found = target(&mut e, "definition", &path, mark);
            if !found.as_ref().is_some_and(|(stem, found)| stem == of && (line.is_empty() || found.contains(line))) {
                wrong.push(format!("{state}: definition of {mark} in {file}: {found:?}"));
            }
            let hover = e.ask("textDocument/hover", &path, mark, json!({}))["result"]["contents"]["value"].as_str().unwrap_or_default().to_string();
            // What it shows of the item is in the line that declares that.
            let shown = line.trim().trim_end_matches(['{', ',', '(', ';']).trim();
            if !hover.contains(shown.strip_prefix("pub ").unwrap_or(shown)) || hover.is_empty() {
                wrong.push(format!("{state}: hover of {mark} in {file}: {hover}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_link_leads_to_the_declaration() {
    let _lock = lock_indexer_test();
    let Some(mut e) = workspace("ridx_doc_link_declarations") else { return };
    let lib = e.lib.clone();
    let declared = |e: &mut Edited, mark: &str| target(e, "declaration", &lib, mark).unwrap_or_else(|| panic!("{mark}"));
    assert_eq!(declared(&mut e, "too|ls::make"), ("lib".to_string(), "pub mod tools;".to_string()));
    assert_eq!(declared(&mut e, "tools::ma|ke"), ("tools".to_string(), "pub fn make() -> Made {".to_string()));
    assert_eq!(declared(&mut e, "size`], [`Self::Un|it`]."), ("lib".to_string(), "    type Unit;".to_string()));
}

#[test]
fn what_is_no_link_leads_nowhere() {
    let _lock = lock_indexer_test();
    let text = "/// The size of [made](https://example.com/size) is a [size], not [`missing::Made`], size or `[size]`.\n///\n/// ```\n/// let a = [size];\n/// ```\npub struct Made {\n    pub size: u8,\n}\npub fn size() {}\n";
    let Some(mut e) = Edited::with("ridx_no_doc_links", text) else { return };
    let lib = e.lib.clone();
    for mark in ["The si|ze", "[ma|de](", "com/si|ze", "missing::Ma|de", "mis|sing", ", si|ze or", "`[si|ze]`", "a = [si|ze]"] {
        for method in ["definition", "declaration", "hover"] {
            let found = e.ask(&format!("textDocument/{method}"), &lib, mark, json!({}))["result"].clone();
            assert!(found.is_null(), "{mark}: {method} {found}");
        }
    }
    assert_eq!(target(&mut e, "definition", &lib, "a [si|ze]"), Some(("lib".to_string(), "pub fn size() {}".to_string())));
}
