/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the bodies of macros among the uses of an item. One name there stands for all that the calls make of it, so a rename has
//! to be about all of these.

use super::qualified_path::extract_impl_trait;
use super::trait_impl_refs::strip_generics;
use super::*;
use crate::format::RefEntry;
use crate::raw_names::{is_token_of, is_width_of};
use crate::workspace::RenameRefusal;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The kinds of what is known inside an item alone: where it is declared tells which it is.
fn is_in_item(kind: DefKind) -> bool {
    matches!(kind, DefKind::Local | DefKind::TyParam | DefKind::ConstParam | DefKind::LifetimeParam)
}

/// Whether two names of files are of one, each as some shard has it: with its whole path, or from a folder on.
fn is_same_file(one: &str, other: &str) -> bool {
    let is_part = |of: &str, part: &str| !part.is_empty() && Path::new(of).ends_with(part);
    one == other || is_part(one, other) || is_part(other, one)
}

/// What a name stands for, by what every shard has of it alike.
#[derive(Debug, Clone)]
struct Meaning<'a> {
    path: Cow<'a, str>,
    kind: DefKind,
    file: Cow<'a, str>,
    place: (u32, u32),
}

impl Meaning<'_> {
    fn is_same(&self, other: &Self) -> bool {
        // All that one call makes is where the call is.
        self.place == other.place && is_same_file(&self.file, &other.file) && (is_in_item(self.kind) && is_in_item(other.kind) || self.path == other.path)
    }

    /// The trait whose item it is, or implements: for an item of a type, the type.
    fn owner(&self) -> Option<&str> {
        let is_item = matches!(self.kind, DefKind::AssocFn | DefKind::AssocConst | DefKind::AssocTy);
        let owner = extract_impl_trait(&self.path).or_else(|| Some(self.path.rsplit_once("::")?.0));
        owner.filter(|_| is_item).map(|owner| strip_generics(owner).trim_end_matches("::"))
    }

    /// How a message calls it.
    fn described(&self) -> String {
        if is_in_item(self.kind) {
            format!("{}, line {} of {}", self.path.rsplit("::").next().unwrap_or(&self.path), self.place.0, self.file)
        } else {
            self.path.to_string()
        }
    }

    /// Whether both are one item of a trait, as the trait or an implementation of it has it.
    fn is_of_one_trait(&self, other: &Self) -> bool {
        let is_implementation = |of: &Self| extract_impl_trait(&of.path).is_some();
        self.kind == other.kind && (is_implementation(self) || is_implementation(other)) && self.owner().is_some() && self.owner() == other.owner()
    }
}

/// The items that a search for references or a rename is about.
pub struct Items<'a> {
    all: Vec<Meaning<'a>>,
    /// Whether an item of a trait stands for that of the trait and of all that implements it.
    is_of_trait: bool,
}

impl Items<'_> {
    fn has(&self, of: &Meaning<'_>) -> bool {
        self.all.iter().any(|item| item.is_same(of) || self.is_of_trait && item.is_of_one_trait(of))
    }

    /// Whether `def` is one of them.
    pub fn has_definition(&self, ws: &WorkspaceIndex, def: &ResolvedDefinition<'_>) -> bool {
        self.has(&ws.meaning_of(def))
    }
}

/// A place in the body of a macro: the file, the line and the column.
type Place = (PathBuf, u32, u32);

/// What an entry of a shard says of a name: the shard, the entry and its target.
struct Found<'a> {
    reader: usize,
    entry: &'a RefEntry,
    meaning: Meaning<'a>,
}

impl WorkspaceIndex {
    /// The places in the bodies of macros that have the name `name`, each with all that it stands for there.
    fn names_in_macros<'a>(&'a self, name: &str) -> BTreeMap<Place, Vec<Found<'a>>> {
        let mut files: HashMap<(usize, u32), PathBuf> = HashMap::new();
        let mut found: BTreeMap<Place, Vec<Found<'a>>> = BTreeMap::new();
        for (idx, reader) in self.readers.iter().enumerate().filter(|(_, reader)| !reader.names_in_macros().is_empty()) {
            if self.is_reader_external(idx) {
                continue;
            }
            for entry in reader.names_in_macros() {
                let span = entry.span();
                // Most names have another length, and that costs no look at the texts.
                if !is_width_of((span.end_col() - span.start_col()) as usize, name) {
                    continue;
                }
                let path = reader.get_str(entry.target_path_offset());
                if entry.written() != crate::format::Written::Name || !is_token_of(path.rsplit("::").next().unwrap_or(path), name) {
                    continue;
                }
                let file = files.entry((idx, span.file_id())).or_insert_with(|| self.path_of_file(idx, reader.get_file(span.file_id())));
                let kind = DefKind::from(entry.kind);
                let path = if is_in_item(kind) { Cow::Borrowed(path) } else { reader.complete(path) };
                let of = reader.get_str(entry.target_file_offset());
                // Only its place tells which one it is, and another crate can have a file of this name.
                let of = if is_in_item(kind) { Cow::Owned(self.path_of_file(idx, of).to_string_lossy().into_owned()) } else { Cow::Borrowed(of) };
                let meaning = Meaning { path, kind, file: of, place: (entry.target_line(), entry.target_col()) };
                found.entry((file.clone(), span.start_line(), span.start_col())).or_default().push(Found { reader: idx, entry, meaning });
            }
        }
        found
    }

    /// The path of `file`, which the shard of reader `idx` has.
    fn path_of_file(&self, idx: usize, file: &str) -> PathBuf {
        let path = Path::new(file);
        match self.folder_of(idx).filter(|_| !path.is_absolute()) {
            Some(folder) => crate::format::join_resolving_overlap(folder, path),
            None => path.to_path_buf(),
        }
    }

    fn meaning_of<'a>(&self, def: &ResolvedDefinition<'a>) -> Meaning<'a> {
        let (path, file) = if is_in_item(def.kind) {
            (Cow::Borrowed(def.path), Cow::Owned(def.resolved_path().to_string_lossy().into_owned()))
        } else {
            (self.full_path(def), Cow::Borrowed(def.file))
        };
        Meaning { path, kind: def.kind, file, place: (def.start_line, def.start_col) }
    }

    fn reference_in_macro<'a>(&'a self, found: &Found<'a>) -> WorkspaceReference<'a> {
        let (reader, span) = (&self.readers[found.reader], found.entry.span());
        WorkspaceReference {
            crate_name: reader.crate_name(),
            file: reader.get_file(span.file_id()),
            span,
            kind: found.meaning.kind,
            is_write: false,
            is_macro_expansion: false,
            written: found.entry.written(),
            source_root: self.folder_of(found.reader),
            unit_key: self.unit_keys.get(found.reader).and_then(|unit| unit.as_deref()),
        }
    }

    /// What the references of `def` are uses of. One of an implementation is listed with what names it alone, and one of a trait with all that
    /// implements it.
    pub fn items_of_references<'a>(&self, def: &ResolvedDefinition<'a>) -> Items<'a> {
        let item = self.meaning_of(def);
        Items { is_of_trait: extract_impl_trait(&item.path).is_none(), all: vec![item] }
    }

    /// What a rename of `def` is about: also what the body of a macro declares at the place where it declares `def`.
    pub fn items_of_rename<'a>(&'a self, def: &ResolvedDefinition<'a>) -> Items<'a> {
        self.renamed_with(def, &self.names_in_macros(def.name)).0
    }

    /// The same, and those declared in the body of a macro with `def`, each with where an index has it. `places`: those of the name.
    fn renamed_with<'a>(&self, def: &ResolvedDefinition<'a>, places: &BTreeMap<Place, Vec<Found<'a>>>) -> (Items<'a>, Vec<(usize, &'a RefEntry)>) {
        let (mut items, mut beside) = (Items { all: vec![self.meaning_of(def)], is_of_trait: true }, Vec::new());
        let declared: Vec<Vec<&Found<'a>>> = places.values().map(|all| of_role(all, def.kind).filter(|of| of.entry.is_declared_in_macro()).collect()).collect();
        loop {
            let before = items.all.len();
            for all in &declared {
                if all.iter().any(|of| items.has(&of.meaning)) {
                    for of in all {
                        if !items.has(&of.meaning) {
                            items.all.push(of.meaning.clone());
                            beside.push((of.reader, of.entry));
                        }
                    }
                }
            }
            if items.all.len() == before {
                return (items, beside);
            }
        }
    }

    /// Adds the names in the bodies of macros that stand for `def` to its references.
    pub(super) fn add_names_in_macros<'a>(&'a self, def: &ResolvedDefinition<'a>, refs: &mut Vec<WorkspaceReference<'a>>) {
        let items = self.items_of_references(def);
        let places = self.names_in_macros(def.name);
        let edited = places.iter().filter(|((file, ..), _)| !self.is_external_path(file)).map(|(_, all)| all);
        let found = edited.filter_map(|all| all.iter().find(|of| items.has(&of.meaning))).map(|of| self.reference_in_macro(of));
        add_new(refs, found.collect());
    }

    /// Adds what a rename of `def` changes for the bodies of macros: the names there, and the uses of what they declare beside it. It is
    /// refused when one of the names stands for something else, too. Tells whether a body declares `def`.
    pub(super) fn add_renamed_in_macros<'a>(&'a self, def: &ResolvedDefinition<'a>, refs: &mut Vec<WorkspaceReference<'a>>) -> Result<bool, RenameRefusal> {
        let places = self.names_in_macros(def.name);
        let (items, beside) = self.renamed_with(def, &places);
        let (mut found, mut is_declared) = (Vec::new(), false);
        for ((file, line, _), all) in &places {
            let Some(first) = of_role(all, def.kind).find(|of| items.has(&of.meaning)) else { continue };
            self.check_macro_file(def.name, file, *line)?;
            if let Some(other) = of_role(all, def.kind).find(|of| !items.has(&of.meaning)) {
                return Err(RenameRefusal::NameInMacro { name: def.name.to_string(), file: file.display().to_string(), line: *line, other: other.meaning.described() });
            }
            is_declared |= all.iter().any(|of| of.entry.is_declared_in_macro() && items.all[0].is_same(&of.meaning));
            found.push(self.reference_in_macro(first));
        }
        // One name that a call is given can declare a trait and a macro.
        for twin in self.declared_by_one_name(def) {
            found.extend(self.find_references_for_unit_with_target(twin.path, twin.unit_key, Some((twin.file, twin.start_line, twin.kind, twin.name))));
        }
        for (idx, entry) in beside {
            let reader = &self.readers[idx];
            let explicit = (reader.get_str(entry.target_file_offset()), entry.target_line(), DefKind::from(entry.kind), def.name);
            let unit = Some(reader.target_unit(entry));
            found.extend(self.find_references_for_unit_with_target(reader.get_str(entry.target_path_offset()), unit, Some(explicit)));
        }
        add_new(refs, found);
        Ok(is_declared)
    }

    /// Refuses the rename of `name` that would change the body of a macro in a dependency.
    fn check_macro_file(&self, name: &str, file: &Path, line: u32) -> Result<(), RenameRefusal> {
        let is_edited = !self.is_external_path(file);
        is_edited.then_some(()).ok_or_else(|| RenameRefusal::NameInOtherMacro { name: name.to_string(), file: file.display().to_string(), line })
    }

    /// The other items that the name declares by which `def` is declared, in the call of a macro.
    fn declared_by_one_name<'a>(&'a self, def: &ResolvedDefinition<'a>) -> Vec<ResolvedDefinition<'a>> {
        let Some(idx) = def.reader_idx.filter(|_| !def.is_macro_expansion) else { return Vec::new() };
        let reader = &self.readers[idx];
        let Some(file) = reader.find_file_id(def.file) else { return Vec::new() };
        let there = self.unit_match.defs_in_file_up_to(idx, file, def.start_line).iter().rev().take_while(|&&(_, line, _)| line == def.start_line);
        let there = there.filter_map(|&(_, _, number)| reader.definitions().get(number as usize)).filter(|other| {
            let is_other = (DefKind::from(other.kind), reader.get_str(other.path_offset())) != (def.kind, def.path);
            other.span().start_col() == def.start_col && is_other && !other.is_macro_expansion() && reader.get_str(other.name_offset()) == def.name
        });
        there.map(|other| self.make_resolved_definition(idx, other)).collect()
    }

    /// The names in the bodies of macros that stand for the variable, the parameter or the lifetime `name` that `file` declares at `place`, and
    /// why it cannot be renamed, if one cannot be changed. The other places of such a name are all in its item, and the text tells them.
    pub fn names_in_macros_of<'a>(&'a self, name: &'a str, file: &'a str, place: (u32, u32)) -> (Vec<WorkspaceReference<'a>>, Option<RenameRefusal>) {
        let item = Meaning { path: Cow::Borrowed(name), kind: DefKind::Local, file: Cow::Borrowed(file), place };
        let (mut found, mut refusal) = (Vec::new(), None);
        for ((file, line, _), all) in &self.names_in_macros(name) {
            let Some(first) = of_role(all, DefKind::Local).find(|of| item.is_same(&of.meaning)) else { continue };
            let other = of_role(all, DefKind::Local).find(|of| !item.is_same(&of.meaning));
            let is_changed = self.check_macro_file(name, file, *line).and_then(|()| match other {
                Some(other) => Err(RenameRefusal::NameInMacro { name: name.to_string(), file: file.display().to_string(), line: *line, other: other.meaning.described() }),
                None => Ok(()),
            });
            refusal = refusal.or(is_changed.err());
            found.push(self.reference_in_macro(first));
        }
        (found, refusal)
    }

    /// A place that has the name of `def`, which a macro made: where it is used, or in the body that declares it. Its own place is where the
    /// macro is called.
    pub fn place_of_made<'a>(&'a self, def: &ResolvedDefinition<'a>) -> Option<WorkspaceReference<'a>> {
        let explicit = Some((def.file, def.start_line, def.kind, def.name));
        let uses = self.find_references_for_unit_with_target(def.path, def.unit_key, explicit);
        // What a macro is called with can name other items too: `$name` and `other::$name` of its body.
        let is_alone = |r: &WorkspaceReference<'a>| {
            let there = self.find_definition_at(&r.resolved_path().to_string_lossy(), r.span.start_line(), r.span.start_col());
            !r.is_macro_expansion && there.is_some_and(|there| (there.path, there.kind) == (def.path, def.kind))
        };
        uses.into_iter().find(is_alone).or_else(|| {
            let (item, places) = (self.meaning_of(def), self.names_in_macros(def.name));
            let declared = places.values().flatten().find(|of| of.entry.is_declared_in_macro() && item.is_same(&of.meaning));
            declared.map(|of| self.reference_in_macro(of))
        })
    }

    /// The variable, the parameter or the lifetime of the code around a macro or its call that the name in the body at this place stands for.
    pub fn declared_around_macro<'a>(&'a self, file: &str, line: u32, col: u32) -> Option<ResolvedDefinition<'a>> {
        let def = self.definition_in_macro_at(file, line, col).filter(|def| is_in_item(def.kind))?;
        let declared = self.definition_in_macro_at(def.file, def.start_line, def.start_col);
        declared.is_none().then_some(def)
    }

    /// Whether the name that starts at this place of `file`, in the body of a macro, stands for something in the code of a call.
    pub fn is_known_in_macro(&self, file: &str, line: u32, col: u32) -> bool {
        let is_there = |reader: &IndexReader<memmap2::Mmap>, span: crate::format::Span| {
            (span.start_line(), span.start_col()) == (line, col) && is_same_file(reader.get_file(span.file_id()), file)
        };
        self.readers.iter().any(|reader| reader.names_in_macros().iter().any(|entry| is_there(reader, entry.span())))
    }

    /// What the name in the body of a macro at this place stands for: the first of its meanings that the workspace has, if there are several.
    pub(crate) fn definition_in_macro_at<'a>(&'a self, file: &str, line: u32, col: u32) -> Option<ResolvedDefinition<'a>> {
        let mut found: Vec<(usize, &RefEntry)> = Vec::new();
        for (idx, reader) in self.readers.iter().enumerate() {
            let is_there = |entry: &&RefEntry| {
                let span = entry.span();
                span.start_line() == line && (span.start_col()..=span.end_col()).contains(&col) && is_same_file(reader.get_file(span.file_id()), file)
            };
            found.extend(reader.names_in_macros().iter().filter(is_there).map(|entry| (idx, entry)));
        }
        let path = |(idx, entry): &(usize, &RefEntry)| self.readers[*idx].get_str(entry.target_path_offset());
        // On the end of one name another one can start, and a field stands before the variable that is its value.
        let is_later = |of: &(usize, &RefEntry)| (std::cmp::Reverse(of.1.span().start_col()), DefKind::from(of.1.kind) != DefKind::Field, path(of).to_string());
        found.sort_by_cached_key(is_later);
        let resolve = |&(idx, entry): &(usize, &'a RefEntry)| self.finalize_reader_resolution(idx, self.readers[idx].resolve_ref_definition(entry));
        let first = found.first().map(resolve)?;
        let is_own = |def: &ResolvedDefinition<'_>| !self.is_external_target(def.file, &def.resolved_path(), def.unit_key);
        if is_own(&first) {
            return Some(first);
        }
        Some(found.iter().skip(1).map(resolve).find(is_own).unwrap_or(first))
    }
}

/// What a rename of something that is a `kind` has to do with: `Config { size }` is the field and its value, and a rename is about one of them.
fn of_role<'f, 'a>(all: &'f [Found<'a>], kind: DefKind) -> impl Iterator<Item = &'f Found<'a>> {
    all.iter().filter(move |of| (of.meaning.kind == DefKind::Field) == (kind == DefKind::Field))
}

/// Adds those of `found` to `refs` whose places it does not have.
fn add_new<'a>(refs: &mut Vec<WorkspaceReference<'a>>, found: Vec<WorkspaceReference<'a>>) {
    let place = |r: &WorkspaceReference<'_>| (r.resolved_path(), r.span.start_line(), r.span.start_col());
    let mut known: HashSet<_> = if found.is_empty() { HashSet::new() } else { refs.iter().map(place).collect() };
    refs.extend(found.into_iter().filter(|r| known.insert(place(r))));
}
