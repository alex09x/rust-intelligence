/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The public path to an item of another crate, read from that crate's sources: a `pub use` re-export, or a chain of
//! `pub mod` (in files or inline). What `Implement default members` qualifies a name with and what a completion's
//! auto-import writes.

use super::action_parse::{is_ident_byte, mask_comments_and_strings};
use ridx_format::raw_names;
use ridx_syntax::sema_fn::norm_ident;
use std::path::{Path, PathBuf};

/// Whether byte `p` of a module's masked text is at that module's own level: inside no braces but a macro call's
/// (`cfg_rt! { pub mod task; }`), not in a nested `mod prelude { … }`, `fn` or `impl`.
fn at_module_level(masked: &str, p: usize) -> bool {
    let b = masked.as_bytes();
    let (mut depth, mut i) = (0i32, p);
    while i > 0 {
        i -= 1;
        match b[i] {
            b'}' => depth += 1,
            b'{' if depth > 0 => depth -= 1,
            b'{' if masked[..i].trim_end().ends_with('!') => {}
            b'{' => return false,
            _ => {}
        }
    }
    true
}

/// Where the masked text `masked` declares a module `m`, named as in the index: the byte of its `mod` and the one behind
/// the name, which the source can write `r#m`.
fn declarations<'a>(masked: &'a str, m: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    raw_names::places(masked, m).filter_map(|name| {
        let before = masked[..name.start].strip_suffix("mod ")?;
        (!before.ends_with(|c: char| c.is_alphanumeric() || c == '_')).then_some((before.len(), name.end))
    })
}

/// The body of the module whose name ends at the byte `name_end` of `text`, between its braces, when it is declared inline
/// (`mod m { … }`). `masked` is `text` with comments and strings blanked, at the same offsets.
fn inline_module_body(text: &str, masked: &str, name_end: usize) -> Option<String> {
    let open = masked.len() - masked[name_end..].trim_start().strip_prefix('{')?.len();
    let mut depth = 1usize;
    for (i, c) in masked[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 1 => return Some(text[open..open + i].to_string()),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// A path that reaches `full` (`krate::m1::m2::Item`) from another crate, read from the defining crate's sources rooted
/// at `root_file`: the crate root's `pub use` re-export of `Item` when it has one, else `full` itself when every
/// module on the way is declared `pub mod`; `None` when neither can be shown.
pub(crate) fn public_path(root_file: &Path, full: &str) -> Option<String> {
    reachable_path(root_file, full, false)
}

/// A path that reaches `full` (`krate::m1::Item`) from anywhere inside its own crate: as `public_path`, but a module
/// the crate root declares privately (`mod m1;`) or one restricted to the crate (`pub(crate) mod`) is on the way too.
pub(crate) fn crate_path(root_file: &Path, full: &str) -> Option<String> {
    reachable_path(root_file, full, true)
}

/// Whether the module text `masked` declares `pub use` items one of which is known as `name` (`pub use a::{B as
/// Name}` exports `Name`, not `B`), at its own level. The tree is read masked: a comment in it names nothing.
fn reexports(masked: &str, name: &str) -> bool {
    masked.match_indices("pub use ").any(|(p, _)| {
        let b = masked.as_bytes();
        let tree = masked[p + 8..].split(';').next().unwrap_or("");
        (p == 0 || !is_ident_byte(b[p - 1])) && at_module_level(masked, p) && crate::lsp::intelligence::use_tree::use_leaves(tree).iter().any(|l| l.name.as_deref() == Some(name))
    })
}

/// Whether the module text `masked` re-exports everything of its module `m` (`pub use m::*;`, `pub use self::m::*;`).
fn reexports_all_of(masked: &str, m: &str) -> bool {
    masked.match_indices("pub use ").any(|(p, _)| {
        let tree = masked[p + 8..].split(';').next().unwrap_or("");
        at_module_level(masked, p) && crate::lsp::intelligence::use_tree::use_leaves(tree).iter().any(|l| l.glob && (l.path == m || l.path == format!("self::{m}")))
    })
}

/// Where `masked` declares module `m` at its own level: the byte of the `mod` and the one behind the name, for each declaration (every
/// `#[cfg]` can have one) with `pub mod m`, or, `in_crate`, also `pub(crate) mod m` and friends, and a private `mod m` when
/// `private_ok` (a module of the crate root is seen by the whole crate).
fn seen_declarations(masked: &str, m: &str, in_crate: bool, private_ok: bool) -> Vec<(usize, usize)> {
    let is_seen = |&(p, _): &(usize, usize)| {
        let line_start = masked[..p].rfind('\n').map_or(0, |i| i + 1);
        let vis = masked[line_start..p].trim();
        let vis = vis.rsplit(']').next().unwrap_or(vis).trim(); // after an attribute on the same line
        at_module_level(masked, p) && (vis == "pub" || in_crate && vis.starts_with("pub(") || private_ok && vis.is_empty())
    };
    declarations(masked, m).filter(is_seen).collect()
}

/// A module on the way to an item.
struct OnTheWay {
    text: String,
    /// Where the files of its modules are, and where a `#[path]` of theirs starts.
    dir: PathBuf,
    file_dir: PathBuf,
}

impl OnTheWay {
    /// The module `m`, declared by the `mod` at the byte `at` of the text with its name up to `name_end`. `masked` is the text with
    /// comments and strings blanked.
    fn step(&self, masked: &str, m: &str, (at, name_end): (usize, usize)) -> Option<Self> {
        // The file has no `r#` in its name: `mod r#type;` is in `type.rs`.
        let file_name = norm_ident(m);
        let sub = self.dir.join(file_name);
        if let Some(text) = inline_module_body(&self.text, masked, name_end) {
            return Some(Self { text, dir: sub.clone(), file_dir: sub });
        }
        // A file a `#[path = "…"]` names (`#[path = "../../../src/api/mod.rs"] pub mod api;`, a crate taking its
        // modules from another package's sources) holds its own submodules beside it.
        let named = path_attribute(&self.text, masked, at).map(|path| self.file_dir.join(path)).filter(|file| file.is_file());
        let is_named = named.is_some();
        let file = named.or_else(|| [self.dir.join(format!("{file_name}.rs")), sub.join("mod.rs")].into_iter().find(|file| file.is_file()))?;
        let file_dir = file.parent()?.to_path_buf();
        Some(Self { text: std::fs::read_to_string(&file).ok()?, dir: if is_named { file_dir.clone() } else { sub }, file_dir })
    }
}

fn reachable_path(root_file: &Path, full: &str, in_crate: bool) -> Option<String> {
    let segs: Vec<&str> = full.split("::").collect();
    if segs.len() <= 2 {
        return Some(full.to_string());
    }
    let dir = root_file.parent()?.to_path_buf();
    let root = OnTheWay { text: std::fs::read_to_string(root_file).ok()?, file_dir: dir.clone(), dir };
    path_through(&root, &segs, 1, in_crate)
}

/// The path to the item at the end of `segs` through `module`, which is that of the first `k` of them.
fn path_through(module: &OnTheWay, segs: &[&str], k: usize, in_crate: bool) -> Option<String> {
    if k + 1 == segs.len() {
        return Some(segs.join("::"));
    }
    let (m, item, masked) = (segs[k], segs[segs.len() - 1], mask_comments_and_strings(&module.text));
    let here = || format!("{}::{item}", segs[..k].join("::"));
    // A module that re-exports the item by name (`pub use join_set::JoinSet;`) gives the shortest public path,
    // whichever `cfg` makes the module below public (`mod join_set;` in one branch, `pub mod` in another).
    if reexports(&masked, item) {
        return Some(here());
    }
    let declared = seen_declarations(&masked, m, in_crate, in_crate && k == 1);
    if declared.is_empty() {
        // A private module whose items the module above re-exports (`mod access; pub use access::*;`): the item is
        // reached there.
        return reexports_all_of(&masked, m).then(here);
    }
    // The item can be behind any of the declarations.
    declared.into_iter().find_map(|declaration| path_through(&module.step(&masked, m, declaration)?, segs, k + 1, in_crate))
}

/// The file the attribute `#[path = "…"]` of the `mod` at the byte `p` of `text` names (`masked`: `text` with comments and
/// strings blanked, at the same offsets).
fn path_attribute<'a>(text: &'a str, masked: &str, p: usize) -> Option<&'a str> {
    // The item with its attributes: from the end of the one before.
    let start = masked[..p].rfind([';', '}', '{']).map_or(0, |i| i + 1);
    let at = masked[start..p].find("#[path")? + start;
    text[at..p].split('"').nth(1)
}

#[cfg(test)]
mod tests {
    use super::public_path;

    #[test]
    fn test_public_path_through_pub_modules_or_root_reexport() {
        let dir = std::env::temp_dir().join(format!("ridx_pubpath_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src/de")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "mod sink;\npub mod de;\npub use crate::sink::{Sink, SinkError};\npub mod inline {\n    pub struct Shown;\n    mod deep { pub struct Deeper; }\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/sink.rs"), "pub struct Sink;\npub struct SinkError;\npub struct Hidden;\n").unwrap();
        std::fs::write(dir.join("src/de/mod.rs"), "pub struct Unexpected;\n").unwrap();
        let root = dir.join("src/lib.rs");
        assert_eq!(public_path(&root, "searcher::sink::SinkError").as_deref(), Some("searcher::SinkError"), "root re-export");
        assert_eq!(public_path(&root, "searcher::de::Unexpected").as_deref(), Some("searcher::de::Unexpected"), "pub module chain");
        assert_eq!(public_path(&root, "searcher::sink::Hidden"), None, "private module, no re-export");
        assert_eq!(public_path(&root, "searcher::inline::Shown").as_deref(), Some("searcher::inline::Shown"), "an inline pub module");
        assert_eq!(public_path(&root, "searcher::inline::deep::Deeper"), None, "a private module inside an inline one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `gen` is a keyword from edition 2024 on: a crate of that edition declares its module `r#gen`, in the file `gen.rs`.
    #[test]
    fn test_modules_declared_with_a_raw_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib.rs");
        std::fs::write(
            &root,
            "pub mod r#gen;\npub mod r#type {\n    pub mod r#made { pub struct Deep; }\n}\nmod r#fn;\npub use r#fn::*;\n#[path = \"other.rs\"]\npub mod r#async;\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("gen.rs"), "pub struct Made;\n").unwrap();
        std::fs::write(dir.path().join("other.rs"), "pub mod r#gen { pub struct Far; }\n").unwrap();
        for path in ["app::gen::Made", "app::r#type::made::Deep", "app::async::gen::Far"] {
            assert_eq!(public_path(&root, path).as_deref(), Some(path));
        }
        assert_eq!(public_path(&root, "app::r#fn::Hidden").as_deref(), Some("app::Hidden"));
        // One declaration for each `#[cfg]`: the item can be behind any of them.
        std::fs::write(dir.path().join("gen.rs"), "pub mod deep { pub struct Made; }\n").unwrap();
        for other in ["mod gen {}", "pub mod gen {}", "pub mod gen { pub mod other {} }"] {
            for (first, second) in [(other, "pub mod gen;"), ("pub mod gen;", other)] {
                std::fs::write(&root, format!("#[cfg(not(feature = \"api\"))]\n{first}\n#[cfg(feature = \"api\")]\n{second}\n")).unwrap();
                for path_of in [public_path, super::crate_path] {
                    assert_eq!(path_of(&root, "app::gen::deep::Made").as_deref(), Some("app::gen::deep::Made"), "{first} {second}");
                }
            }
        }
        assert_eq!(public_path(&root, "app::r#match::None"), None);
    }

    #[test]
    fn test_aliased_reexports_and_paths_inside_the_crate() {
        let dir = std::env::temp_dir().join(format!("ridx_pubpath_alias_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let lib = "mod sink;\npub(crate) mod inner;\npub use crate::sink::{Sink as Drain};\n";
        std::fs::write(dir.join("src/lib.rs"), lib).unwrap();
        std::fs::write(dir.join("src/sink.rs"), "pub struct Sink;\nmod deep { pub struct Deep; }\n").unwrap();
        std::fs::write(dir.join("src/inner.rs"), "pub struct Inner;\n").unwrap();
        let root = dir.join("src/lib.rs");
        assert_eq!(public_path(&root, "app::sink::Sink"), None, "`Sink as Drain` exports `Drain`, not `Sink`");
        assert_eq!(public_path(&root, "app::sink::Drain").as_deref(), Some("app::Drain"));
        assert_eq!(super::crate_path(&root, "app::sink::Sink").as_deref(), Some("app::sink::Sink"), "the crate sees its root's private module");
        assert_eq!(super::crate_path(&root, "app::inner::Inner").as_deref(), Some("app::inner::Inner"));
        assert_eq!(super::crate_path(&root, "app::sink::deep::Deep"), None, "a private module of a module is not seen from the crate");
        assert_eq!(public_path(&root, "app::inner::Inner"), None, "nor is a `pub(crate)` one from outside");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A crate whose root takes its modules from another package's sources by `#[path]`: an item there was reached by
    /// no path, so completion did not offer it.
    #[test]
    fn test_a_module_a_path_attribute_names_is_read_from_that_file() {
        let dir = tempfile::tempdir().unwrap();
        let w = dir.path();
        std::fs::create_dir_all(w.join("crates/core/src")).unwrap();
        std::fs::create_dir_all(w.join("src/api/orders")).unwrap();
        let lib = "#[macro_use]\nextern crate log;\n\n// shared with the root package\n#[path = \"../../../src/api/mod.rs\"]\npub mod api;\n";
        std::fs::write(w.join("crates/core/src/lib.rs"), lib).unwrap();
        std::fs::write(w.join("src/api/mod.rs"), "#[cfg(feature = \"orders\")]\npub mod orders;\nmod hidden;\n").unwrap();
        std::fs::write(w.join("src/api/orders/mod.rs"), "pub enum Kind { Place }\n").unwrap();
        let root = w.join("crates/core/src/lib.rs");
        assert_eq!(super::crate_path(&root, "core::api::orders::Kind").as_deref(), Some("core::api::orders::Kind"));
        assert_eq!(public_path(&root, "core::api::orders::Kind").as_deref(), Some("core::api::orders::Kind"));
        assert_eq!(super::crate_path(&root, "core::api::hidden::Kind"), None, "a private module of a module");
        std::fs::write(w.join("crates/core/src/lib.rs"), "pub mod api;\n").unwrap();
        assert_eq!(super::crate_path(&root, "core::api::orders::Kind"), None, "without the attribute: no file beside the root");
    }
}
