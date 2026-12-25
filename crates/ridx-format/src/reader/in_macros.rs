/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the bodies of macros (`macro_rules!`), each with what it stands for in the code that a call makes. They are kept apart from
//! the references: those of code that a macro made are where the macro is called.

use super::IndexReader;
use crate::format::*;

impl<B: AsRef<[u8]>> IndexReader<B> {
    /// The names in the bodies of macros, by the hash of the path of what they stand for. The macro can be one of another crate: then the
    /// file is, too, and has its absolute path.
    pub fn names_in_macros(&self) -> &[RefEntry] {
        let header = self.header();
        let size = std::mem::size_of::<RefEntry>();
        let start = header.refs_offset as usize + header.refs_count as usize * size;
        let count = header.names_in_macros_count as usize;
        let Some(table) = self.bytes().get(start..start + count * size).filter(|table| !table.is_empty()) else { return &[] };
        // SAFETY: the table has `count` entries, and the ends of both tables were checked when the file was opened.
        unsafe { std::slice::from_raw_parts(table.as_ptr() as *const RefEntry, count) }
    }

    /// The names in the bodies of macros that stand for `target_path`.
    pub fn names_in_macros_of(&self, target_path: &str) -> &[RefEntry] {
        let names = self.names_in_macros();
        let hash = fnv1a_64(target_path.as_bytes());
        let path = |name: &RefEntry| self.get_str(name.target_path_offset());
        let from = names.partition_point(|name| fnv1a_64(path(name).as_bytes()) < hash);
        // Paths of one hash stand behind one another.
        let first = names[from..].iter().position(|name| path(name) == target_path);
        let first = first.filter(|&first| names[from..from + first].iter().all(|name| fnv1a_64(path(name).as_bytes()) == hash));
        let Some(first) = first.map(|first| from + first) else { return &[] };
        let offset = names[first].target_path_offset();
        &names[first..first + names[first..].partition_point(|name| name.target_path_offset() == offset)]
    }

    /// The path of a file of another crate, where a macro of that is.
    pub(super) fn file_of_other_crate(&self, file_id: u32) -> Option<&str> {
        (file_id & FILE_OF_OTHER_CRATE != 0).then(|| self.get_str(file_id & !FILE_OF_OTHER_CRATE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::{IndexWriter, PlaceInMacro, RawReference};

    fn name(file: &str, line: u32, target: &str) -> RawReference {
        RawReference {
            file: file.into(),
            start_line: line,
            start_col: 9,
            end_line: line,
            end_col: 9 + target.rsplit("::").next().unwrap().len() as u32,
            target_def_id: None,
            target_path: target.into(),
            target_file: Some("src/lib.rs".into()),
            target_unit: Some("unit".into()),
            target_line: 1,
            target_col: 5,
            kind: DefKind::Fn,
            is_write: false,
            is_macro_expansion: false,
        }
    }

    #[test]
    fn test_names_in_macros_are_found_by_what_they_stand_for() {
        let mut writer = IndexWriter::new("w", "0.1.0");
        writer.add_reference(name("src/lib.rs", 3, "w::made"));
        let (own, other) = (PlaceInMacro { is_of_other_crate: false, is_declaration: false }, PlaceInMacro { is_of_other_crate: true, is_declaration: true });
        writer.add_name_in_macro(name("src/macros.rs", 7, "w::made"), Written::Name, own);
        writer.add_name_in_macro(name("/other/src/lib.rs", 5, "w::made"), Written::Name, other);
        writer.add_name_in_macro(name("src/macros.rs", 7, "w::left::made"), Written::Name, own);
        for number in 0..40 {
            writer.add_name_in_macro(name("src/macros.rs", 20 + number, &format!("w::item_{number}")), Written::OtherName, own);
        }
        let mut file = std::io::Cursor::new(Vec::new());
        writer.write_to(&mut file).unwrap();
        // Written again, they are the same.
        let mut again = std::io::Cursor::new(Vec::new());
        writer.write_to(&mut again).unwrap();
        assert_eq!(file.get_ref(), again.get_ref());
        let words: Vec<u64> = file.into_inner().chunks(8).map(|bytes| u64::from_ne_bytes(std::array::from_fn(|at| bytes.get(at).copied().unwrap_or(0)))).collect();
        // SAFETY: the words are as long as the slice, and any byte is valid.
        let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr() as *const u8, words.len() * 8) };
        let reader = IndexReader::from_buffer(bytes).unwrap();
        assert_eq!((reader.references().len(), reader.names_in_macros().len()), (1, 43));
        let of = |path: &str| {
            let names = reader.names_in_macros_of(path).iter();
            let mut found: Vec<_> = names.map(|name| (reader.get_file(name.span().file_id()), name.span().start_line(), name.is_declared_in_macro(), name.written())).collect();
            found.sort_by_key(|name| name.1);
            found
        };
        assert_eq!(of("w::made"), [("/other/src/lib.rs", 5, true, Written::Name), ("src/macros.rs", 7, false, Written::Name)]);
        assert_eq!(of("w::left::made"), [("src/macros.rs", 7, false, Written::Name)]);
        assert_eq!(of("w::nothing"), []);
        for number in 0..40 {
            assert_eq!(of(&format!("w::item_{number}")), [("src/macros.rs", 20 + number, false, Written::OtherName)]);
        }
        // A file of another crate is none of this one.
        let files: Vec<&str> = (0..reader.files_count()).map(|id| reader.get_file(id)).collect();
        assert_eq!(files, ["src/lib.rs", "src/macros.rs"]);
    }
}
