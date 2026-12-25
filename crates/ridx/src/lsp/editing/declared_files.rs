/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files of a crate that has no index, as its texts name them. Most lie below the root, but `#[path = "../shared.rs"] mod shared;`
//! does not, and beside a build script is the whole package.

use super::safe_delete_scan::string_value;
use ridx_format::canonicalize_best_effort;
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::TokenKind as T;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What a text names of other files.
#[derive(Debug, Default, PartialEq)]
struct Named {
    /// The modules: the folders that those are which are written around the line in the text, its name, and the paths that attributes
    /// give. Each platform can have a path of its own.
    modules: Vec<(Vec<Vec<String>>, String, Vec<String>)>,
    /// What it includes.
    includes: Vec<String>,
}

/// Reads the tokens, so also what is in a call of a macro, as of `cfg_if!`.
fn named_in(text: &str) -> Named {
    let tokens: Vec<_> = ridx_syntax::lex(text).into_iter().filter(|token| !token.is_trivia()).collect();
    let at = |i: usize| tokens.get(i).map_or("", |token| token.text(text));
    let name_at = |i: usize| tokens.get(i).filter(|token| matches!(token.kind, T::Ident | T::RawIdent)).map(|token| norm_ident(token.text(text)).to_string());
    let string_at = |i: usize| tokens.get(i).filter(|token| token.kind.is_literal()).and_then(|token| string_value(token.text(text)));
    let (mut named, mut around, mut paths) = (Named::default(), Vec::new(), Vec::new());
    for i in 0..tokens.len() {
        match (at(i), at(i + 1), at(i + 2)) {
            ("path", "=", _) => paths.extend(string_at(i + 2)),
            ("include", "!", _) => named.includes.extend(string_at(i + 3)),
            ("mod", _, ";") => named.modules.extend(name_at(i + 1).map(|name| (around.iter().flatten().cloned().collect(), name, std::mem::take(&mut paths)))),
            ("{", ..) => {
                let name = i.checked_sub(2).filter(|&before| at(before) == "mod").and_then(|before| name_at(before + 1));
                around.push(name.map(|name| std::mem::take(&mut paths).into_iter().chain([name]).collect()));
                paths.clear();
            }
            ("}", ..) => {
                around.pop();
                paths.clear();
            }
            (";", ..) => paths.clear(),
            _ => {}
        }
    }
    named
}

/// The files of the crate with the root `root`, without links: each that `text_of` has a text of, and that one of them names.
pub(in crate::lsp) fn declared_files(root: &Path, text_of: impl Fn(&Path) -> Option<String>) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    // Each with whether its modules are beside it, as those of `mod.rs` are, or in the folder of its name.
    let mut left = vec![(root.to_path_buf(), true)];
    while let Some((file, are_beside)) = left.pop() {
        let Some((text, beside)) = text_of(&file).zip(file.parent()) else { continue };
        if !files.insert(canonicalize_best_effort(&file)) {
            continue;
        }
        let own = if are_beside { beside.to_path_buf() } else { file.with_extension("") };
        let named = named_in(&text);
        left.extend(named.includes.iter().map(|path| (beside.join(path), true)));
        for (around, name, paths) in named.modules {
            let inside = |folders: Vec<PathBuf>, names: &Vec<String>| folders.iter().flat_map(|folder| names.iter().map(|name| folder.join(name))).collect();
            for folder in around.iter().fold(vec![own.clone()], inside) {
                let from = if around.is_empty() { beside } else { &folder };
                left.extend(paths.iter().map(|path| (from.join(path), true)));
                left.extend([(folder.join(format!("{name}.rs")), false), (folder.join(&name).join("mod.rs"), true)]);
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_names_its_modules() {
        let of = |text: &str| {
            let named = named_in(text);
            let around = |around: &[Vec<String>]| around.iter().map(|names| names.join("|") + "/").collect::<String>();
            let modules = named.modules.iter().map(|(outer, name, paths)| format!("{}{name}{}", around(outer), paths.join("|")));
            modules.chain(named.includes.iter().map(|path| format!("+{path}"))).collect::<Vec<_>>().join(" ")
        };
        for (text, expected) in [
            ("mod a;\npub(crate) mod r#type ;\n// mod b;\nmod c { fn f() {} }", "a type"),
            ("mod a { mod b { mod c; } mod d; } mod e;", "a/b/c a/d e"),
            ("#[path = \"x/y.rs\"]\npub mod a;\nmod b;", "ax/y.rs b"),
            ("#[cfg_attr(unix, path = \"unix.rs\")]\n#[cfg_attr(windows, path = \"win.rs\")]\nmod a;", "aunix.rs|win.rs"),
            ("#[path = \"other\"] mod a { mod b; } mod c { mod d; }", "other|a/b c/d"),
            ("cfg_if! { if #[cfg(unix)] { mod a; } else { mod b; } }", "a b"),
            ("fn f() { let path = \"x\"; }\nmod a;\ninclude!(\"b.inc\");\ninclude!(concat!(\"c\"));", "a +b.inc"),
        ] {
            assert_eq!(of(text), expected, "{text}");
        }
    }

    #[test]
    fn the_files_of_a_crate_are_those_its_texts_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonicalize_best_effort(dir.path());
        for (file, text) in [
            ("p/build.rs", "mod parts;\n#[path = \"../shared/all.rs\"]\nmod shared;\nfn main() {}\ninclude!(\"more.inc\");\n"),
            ("p/parts/mod.rs", "mod one;\nmod gone;\n#[cfg_attr(unix, path = \"on_unix\")]\n#[cfg_attr(windows, path = \"on_windows\")]\nmod inside { mod deep; }\n"),
            ("p/parts/on_unix/deep.rs", ""),
            ("p/parts/on_windows/deep.rs", ""),
            ("p/parts/one.rs", "mod two;\n"),
            ("p/parts/one/two.rs", ""),
            ("p/parts/inside/deep.rs", "#[path = \"../../one.rs\"]\nmod again;\n"),
            ("p/more.inc", "fn more() {}\n"),
            ("p/other.rs", "mod parts;\n"),
            ("p/parts/other.rs", ""),
            ("shared/all.rs", "mod beside;\n"),
            ("shared/beside.rs", ""),
            ("shared/all/beside.rs", ""),
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let files = declared_files(&root.join("p/build.rs"), |file| std::fs::read_to_string(file).ok());
        let below: Vec<String> = files.iter().map(|file| file.strip_prefix(&root).unwrap().display().to_string().replace('\\', "/")).collect();
        let deep = ["inside", "on_unix", "on_windows"].map(|folder| format!("p/parts/{folder}/deep.rs"));
        let mut expected = ["p/build.rs", "p/more.inc", "p/parts/mod.rs", "p/parts/one/two.rs", "p/parts/one.rs", "shared/all.rs", "shared/beside.rs"].map(str::to_string).to_vec();
        expected.extend(deep);
        expected.sort_by_key(|file| PathBuf::from(file));
        assert_eq!(below, expected);
    }
}
