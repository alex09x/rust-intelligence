/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the index calls the crates of the workspace. Cargo names a unit after those it is compiled against too. Mitts goes by
//! what the crate itself is compiled with: a program that asks for a feature of `base` has another `tool` than the other
//! targets, under the same name. The index took one for the other, and a save compiled the program against the wrong one. So a
//! crate that uses others of the workspace gets a name made of theirs and its own.

use super::libraries::{library_paths, link};
use crate::stand_in::value_of;
use crate::unit_key::hash_file_contents;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::{fs, io};

const OPTION: &str = "extra-filename=";

/// The directory of a run with the names of its libraries. A library is known by its content: each build has a directory of
/// its own with the libraries.
pub(super) struct Names(pub(super) PathBuf);

impl Names {
    /// Has `args` name their unit and the libraries it uses as the index does. The libraries are in `kept`, and get a file of
    /// that name there.
    pub(super) fn give(&self, args: &mut [String], kept: &Path) -> io::Result<()> {
        let mut used = BTreeSet::new();
        for (arg, start, _) in library_paths(args).into_iter().filter(|(.., searched)| !searched) {
            let library = PathBuf::from(&args[arg][start..]);
            let Some(name) = self.of(&library).filter(|_| library.starts_with(kept)) else { continue };
            let named = library.with_file_name(format!("{name}.{}", library.extension().unwrap_or_default().to_string_lossy()));
            if !named.exists() {
                link(&library, &named)?;
            }
            args[arg] = format!("{}{}", &args[arg][..start], named.display());
            used.insert(name);
        }
        let Some(own) = extra_filename(args).filter(|_| !used.is_empty()) else { return Ok(()) };
        let all: Vec<String> = std::iter::once(own.to_string()).chain(used).collect();
        let name = format!("-{:016x}", ridx_format::fnv1a_64(all.join("\0").as_bytes()));
        for (arg, start) in options(args) {
            args[arg].replace_range(start.., &name);
        }
        Ok(())
    }

    /// The name that the library `file` was given.
    fn of(&self, file: &Path) -> Option<String> {
        let names = self.0.join(file.file_stem()?);
        // Few of the libraries are of the workspace, and only those are read.
        let digest = names.is_dir().then(|| hash_file_contents(file))??;
        fs::read_to_string(names.join(format!("{digest:016x}"))).ok()
    }

    /// Notes for those that use the library compiled with `args` that the index calls it as `recorded` says.
    pub(super) fn note(&self, args: &[String], recorded: &[String]) -> Option<()> {
        let (dir, krate) = (value_of(args, "--out-dir")?, value_of(args, "--crate-name")?);
        let (given, name) = (extra_filename(args)?, extra_filename(recorded)?);
        for library in fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path()) {
            let is_library = library.extension().is_some_and(|extension| ["rmeta", "rlib", "so", "dylib", "dll"].iter().any(|known| extension == *known));
            let stem = library.file_stem().and_then(|stem| stem.to_str()).filter(|_| is_library).unwrap_or_default();
            let Some(prefix) = stem.strip_suffix(given).and_then(|stem| stem.strip_suffix(krate)) else { continue };
            let names = self.0.join(stem);
            let _ = fs::create_dir_all(&names);
            let _ = fs::write(names.join(format!("{:016x}", hash_file_contents(&library)?)), format!("{prefix}{krate}{name}"));
        }
        Some(())
    }
}

/// Where `args` say what comes after the name of the crate in those of its files: the argument, and the start of it there.
fn options(args: &[String]) -> Vec<(usize, usize)> {
    let of = |(i, arg): (usize, &String)| {
        let is_value = i > 0 && matches!(args[i - 1].as_str(), "-C" | "--codegen");
        let option = if is_value { arg } else { arg.strip_prefix("-C").or_else(|| arg.strip_prefix("--codegen="))? };
        Some((i, arg.len() - option.strip_prefix(OPTION)?.len()))
    };
    args.iter().enumerate().filter_map(of).collect()
}

fn extra_filename(args: &[String]) -> Option<&str> {
    options(args).last().map(|&(arg, start)| &args[arg][start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tool` is compiled in two builds, against `base` with a feature and without, and `it` in each against that `tool`.
    #[test]
    fn test_a_crate_is_named_after_the_crates_it_uses() {
        let dir = std::env::temp_dir().join(format!("ridx_keep_names_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let names = Names(dir.join("kept/names/1"));
        // Compiles the unit `name` in the build `build` against `uses`, and says what the index calls it and them.
        let compile = |build: &str, name: &str, content: &str, uses: &[&str]| {
            let (kept, stage) = (dir.join("kept/libs").join(build), dir.join("stage"));
            let (krate, hash) = name.split_once('-').unwrap();
            let _ = fs::remove_dir_all(&stage);
            [&kept, &stage].into_iter().for_each(|dir| fs::create_dir_all(dir).unwrap());
            let mut args = ["rustc", "--crate-name", krate, "--out-dir", stage.to_str().unwrap(), "-C", &format!("extra-filename=-{hash}")].map(String::from).to_vec();
            args.push(format!("-Ldependency={}", kept.display()));
            args.extend(uses.iter().flat_map(|used| ["--extern".to_string(), format!("{}={}", used.split('-').next().unwrap(), kept.join(format!("lib{used}.rmeta")).display())]));
            let mut recorded = args.clone();
            names.give(&mut recorded, &dir.join("kept")).unwrap();

            for (file, content) in [(format!("lib{name}.rmeta"), content), (format!("{krate}{hash}.d"), "")] {
                fs::write(stage.join(file), content).unwrap();
            }
            names.note(&args, &recorded).unwrap();
            fs::copy(stage.join(format!("lib{name}.rmeta")), kept.join(format!("lib{name}.rmeta"))).unwrap();
            let used: Vec<PathBuf> = library_paths(&recorded).into_iter().filter(|(.., searched)| !searched).map(|(arg, start, _)| recorded[arg][start..].into()).collect();
            assert!(used.iter().all(|library| library.is_file() && library.starts_with(&kept)), "{used:?}");
            (
                format!("{krate}{}", extra_filename(&recorded).unwrap()),
                used.iter().map(|library| library.file_stem().unwrap().to_str().unwrap()[3..].to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(compile("plain", "base-1", "base", &[]).0, "base-1");
        assert_eq!(compile("more", "base-2", "base with more", &[]).0, "base-2");
        let (plain, uses) = compile("plain", "tool-3", "tool", &["base-1"]);
        assert_eq!(uses, ["base-1"]);
        let (more, uses) = compile("more", "tool-3", "tool of the other", &["base-2"]);
        assert_eq!(uses, ["base-2"]);
        assert!(plain != more && ![&plain, &more].contains(&&"tool-3".to_string()), "{plain} {more}");

        let (first, uses) = compile("plain", "it-4", "it", &["base-1", "tool-3"]);
        assert_eq!(uses, ["base-1".to_string(), plain.clone()]);
        let (second, uses) = compile("more", "it-4", "it of the other", &["base-2", "tool-3"]);
        assert_eq!(uses, ["base-2".to_string(), more]);
        assert_ne!(first, second);

        // The same when it is compiled again, in a build that found the library in the cache of Mitts too.
        assert_eq!(compile("plain", "tool-3", "tool", &["base-1"]).0, plain);
        fs::create_dir_all(dir.join("kept/libs/third")).unwrap();
        fs::copy(dir.join("kept/libs/plain/libtool-3.rmeta"), dir.join("kept/libs/third/libtool-3.rmeta")).unwrap();
        assert_eq!(compile("third", "app-5", "app", &["tool-3"]).1, [plain]);
        // One of another workspace, or of a registry.
        fs::write(dir.join("kept/libs/third/libeither-6.rmeta"), "either").unwrap();
        assert_eq!(compile("third", "app-5", "app", &["either-6"]), ("app-5".to_string(), vec!["either-6".to_string()]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_the_name_in_each_spelling_of_the_option() {
        let args = ["rustc", "-Cextra-filename=-1", "-C", "extra-filename=-2", "--codegen=extra-filename=-3", "--cfg", "extra-filename=-4"].map(String::from);
        let found: Vec<&str> = options(&args).into_iter().map(|(arg, start)| &args[arg][start..]).collect();
        assert_eq!((found, extra_filename(&args)), (vec!["-1", "-2", "-3"], Some("-3")));
        assert_eq!(extra_filename(&args[..1]), None);
    }
}
