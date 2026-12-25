/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Moving the targets of a shard's references to where their definitions now are, without compiling the crate again.
//! A reference records the line and column of the definition it resolved to (`RefEntry::target_line`/`target_col`),
//! and references, rename and safe delete compare them with the definition's current position: when a crate is edited
//! without a change of what its dependents see, only these numbers in the dependents' shards are out of date. And those of the names in the
//! bodies of its macros, which a dependent's shard has for the calls there.

use crate::format::{RefEntry, FILE_OF_OTHER_CRATE};
use crate::reader::IndexReader;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::mem::offset_of;
use std::path::Path;

/// Where the definition a reference targets is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Where it was: the reference stays as it is.
    Same,
    /// At this line and column (1-based, the column in characters as the driver records it).
    Moved(u32, u32),
    /// Cannot be told: the shard is not rewritten, the crate is to be compiled.
    Unknown,
}

/// Rewrites the target position of each reference of the shard at `path` as `place` says, given the reference's target
/// file (as recorded) and its target line and column; a reference with no target line is left as it is. For a name in the
/// body of another crate's macro its own place is rewritten, too. The file is replaced whole (written next to it, then
/// renamed over it), so a server holding the old one mapped keeps reading it. Returns how many references moved, or `None`
/// when `place` answered [`Placement::Unknown`] for one: nothing is then written.
pub fn relocate_reference_targets(path: &Path, mut place: impl FnMut(&str, u32, u32) -> Placement) -> io::Result<Option<usize>> {
    let reader = IndexReader::open(path)?;
    let refs_offset = reader.header().refs_offset as usize;
    // The numbers to write, each with where it is in the file, and how many references they are of.
    let (mut writes, mut moved): (Vec<(usize, u32)>, usize) = (Vec::new(), 0);
    // Many references share a target: each is placed once.
    let mut placed: HashMap<(u32, u32, u32), Placement> = HashMap::new();
    let mut moved_to = |file: u32, line: u32, col: u32| match *placed.entry((file, line, col)).or_insert_with(|| place(reader.get_str(file), line, col)) {
        Placement::Moved(to_line, to_col) => Ok(Some((to_line, to_col)).filter(|to| *to != (line, col))),
        Placement::Same => Ok(None),
        Placement::Unknown => Err(()),
    };
    // The names in macros stand right behind the references.
    for (number, r) in reader.references().iter().chain(reader.names_in_macros()).enumerate() {
        let (entry, span) = (refs_offset + number * std::mem::size_of::<RefEntry>(), r.span());
        let target = if r.target_line() == 0 { Ok(None) } else { moved_to(r.target_file_offset(), r.target_line(), r.target_col()) };
        let is_elsewhere = span.file_id() & FILE_OF_OTHER_CRATE != 0;
        let own = if is_elsewhere { moved_to(span.file_id() & !FILE_OF_OTHER_CRATE, span.start_line(), span.start_col()) } else { Ok(None) };
        let (Ok(target), Ok(own)) = (target, own) else { return Ok(None) };
        if let Some((line, col)) = target {
            writes.extend([(entry + offset_of!(RefEntry, target_line), line), (entry + offset_of!(RefEntry, target_col), col)]);
        }
        if let Some((line, col)) = own {
            let start = [(offset_of!(RefEntry, span.start_line), line), (offset_of!(RefEntry, span.start_col), col)];
            let end = [(offset_of!(RefEntry, span.end_line), line), (offset_of!(RefEntry, span.end_col), col + span.end_col() - span.start_col())];
            writes.extend(start.into_iter().chain(end).map(|(at, number)| (entry + at, number)));
        }
        moved += usize::from(target.is_some() || own.is_some());
    }
    drop(reader);
    if moved == 0 {
        return Ok(Some(0));
    }
    let mut bytes = fs::read(path)?;
    for (at, number) in writes {
        bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
    }
    let tmp = path.with_extension(format!("ridx.relocate.{}", std::process::id()));
    if let Err(e) = fs::write(&tmp, &bytes).and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(Some(moved))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::{IndexWriter, PlaceInMacro, RawReference};
    use crate::Written;

    fn reference(line: u32, target_file: &str, target_line: u32, target_col: u32) -> RawReference {
        RawReference {
            file: "src/lib.rs".into(),
            start_line: line,
            start_col: 5,
            end_line: line,
            end_col: 9,
            target_def_id: None,
            target_path: "a::f".into(),
            target_file: Some(target_file.into()),
            target_unit: Some("unit-a".into()),
            target_line,
            target_col,
            kind: crate::DefKind::Fn,
            is_write: false,
            is_macro_expansion: false,
        }
    }

    fn shard(dir: &Path, refs: Vec<RawReference>) -> std::path::PathBuf {
        let mut w = IndexWriter::new("b", "0.1.0");
        for r in refs {
            w.add_reference(r);
        }
        let path = dir.join("b.ridx");
        w.write_to(&mut fs::File::create(&path).unwrap()).unwrap();
        path
    }

    #[test]
    fn test_reference_targets_move_and_the_rest_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            shard(dir.path(), vec![reference(1, "a/src/lib.rs", 3, 8), reference(2, "a/src/lib.rs", 3, 8), reference(3, "other.rs", 3, 8), reference(4, "a/src/lib.rs", 0, 0)]);
        let mut asked = Vec::new();
        let moved = relocate_reference_targets(&path, |file, line, col| {
            asked.push((file.to_string(), line, col));
            if file == "a/src/lib.rs" {
                Placement::Moved(13, 8)
            } else {
                Placement::Same
            }
        })
        .unwrap();
        assert_eq!(moved, Some(2), "both references of the moved definition");
        assert_eq!(asked, [("a/src/lib.rs".to_string(), 3, 8), ("other.rs".to_string(), 3, 8)], "each target placed once, none without a line");
        let reader = IndexReader::open(&path).unwrap();
        let targets: Vec<(u32, u32)> = reader.references().iter().map(|r| (r.target_line(), r.target_col())).collect();
        assert_eq!(targets, [(13, 8), (13, 8), (3, 8), (0, 0)]);
        assert_eq!(reader.references()[0].target_path_offset(), reader.references()[2].target_path_offset(), "paths, by which the target index hashes, stay");
    }

    #[test]
    fn test_an_unknown_target_leaves_the_shard_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = shard(dir.path(), vec![reference(1, "a/src/lib.rs", 3, 8), reference(2, "a/src/lib.rs", 9, 1)]);
        let before = fs::read(&path).unwrap();
        let moved = relocate_reference_targets(&path, |_, line, _| if line == 3 { Placement::Moved(4, 8) } else { Placement::Unknown }).unwrap();
        assert_eq!(moved, None);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn test_a_name_in_a_macro_of_another_crate_moves() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = IndexWriter::new("b", "0.1.0");
        w.add_reference(reference(1, "a/src/lib.rs", 3, 8));
        for (file, line, is_of_other_crate) in [("src/lib.rs", 3, false), ("/a/src/lib.rs", 3, true)] {
            let name = RawReference { file: file.into(), target_file: Some("a/src/lib.rs".into()), ..reference(line, "", 30, 8) };
            w.add_name_in_macro(name, Written::Name, PlaceInMacro { is_of_other_crate, is_declaration: false });
        }
        let path = dir.path().join("b.ridx");
        w.write_to(&mut fs::File::create(&path).unwrap()).unwrap();
        let moved = relocate_reference_targets(&path, |file, line, col| if file.ends_with("a/src/lib.rs") { Placement::Moved(line + 2, col + 1) } else { Placement::Same });
        assert_eq!(moved.unwrap(), Some(3));
        let reader = IndexReader::open(&path).unwrap();
        let mut names: Vec<_> =
            reader.names_in_macros().iter().map(|r| (reader.get_file(r.span().file_id()), r.span().start_line(), r.span().start_col(), r.span().end_col())).collect();
        names.sort();
        assert_eq!(names, [("/a/src/lib.rs", 5, 6, 10), ("src/lib.rs", 3, 5, 9)]);
        assert!(reader.names_in_macros().iter().all(|r| (r.target_line(), r.target_col()) == (32, 9)));
        assert_eq!((reader.references()[0].target_line(), reader.references()[0].span().start_line()), (5, 1));
    }
}
