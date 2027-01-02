/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */
//! The crates of a workspace that are known by their texts alone: one that they need does not compile, so that they have no index. Which modules they
//! have, what these declare and bring in, and which other crates their code can name. [`super::by_text`] tells by that what a name stands for.

use super::behind::Behind;
use super::by_text::Members;
use super::closed::{id_of, root_of, IndexId, FRESH, WORKSPACES};
use super::names_left_out::{stamp, Stamp};
use super::text_read::{Brought, Read};
use super::typed::name_of;
use crate::live::NameTarget;
use crate::lsp::editing::declared_files::{declared_with, named_in, Named};
use crate::lsp::editing::test_code::{parts_for_tests, Builds};
use crate::lsp::in_threads::in_threads;
use crate::lsp::position_converter::Moved;
use crate::overlay::OverlayManager;
use ridx_format::workspace::TargetKind;
use ridx_format::{canonicalize_cached, is_source_of, raw_names, CrateByText, Lacks, WorkspaceIndex};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// A file with the text that it has now.
struct Source {
    text: String,
    named: Arc<Named>,
    read: OnceLock<Read>,
}

impl Source {
    fn new(text: String) -> Self {
        Self { named: Arc::new(named_in(&text)), text, read: OnceLock::new() }
    }

    fn read(&self) -> &Read {
        self.read.get_or_init(|| Read::of(&self.text))
    }
}

/// A module of a crate.
pub(super) struct Module {
    pub file: String,
    /// The byte that it starts at, 0 for one that has the file.
    pub scope: usize,
    /// The byte of its name, for one that is written in the text around it.
    pub at: Option<usize>,
    pub name: String,
    /// The one around it.
    pub up: Option<usize>,
    /// Those in it. Under several conditions two can have a name.
    pub below: BTreeMap<String, Vec<usize>>,
    /// Which builds have it, by the attributes of its line.
    pub builds: Builds,
}

/// What code of a crate has a name for.
pub(super) enum Used {
    /// A crate that has an index, by the file of its root.
    Indexed(String),
    /// One of [`TextCrates`], by its number.
    ByText(usize),
}

/// What the index has beside the code of a crate.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Beside {
    /// Nothing of the package.
    Nothing,
    /// Another target of the package.
    Package,
    /// The crate, by an older text.
    Older,
    /// All but the unit tests of the crate.
    Crate,
}

pub(super) struct Crate {
    pub name: String,
    pub root: PathBuf,
    pub beside: Beside,
    /// Whether it is in the list of what the index lacks. A new one is not.
    pub is_listed: bool,
    /// The first is the root, also when its file is gone.
    pub modules: Vec<Module>,
    pub names: BTreeMap<String, Used>,
    /// The crates outside the workspace that its code can name. What is in `names` too can be either.
    pub outside: BTreeSet<String>,
    /// Whether it is compiled with `cfg(test)`. `None` for one that is also compiled without.
    pub in_tests: Option<bool>,
    /// The names that can be something else in one of its two builds, with the tests or without them: those that only one of them has somewhere, and what
    /// imports bring in by these. `None` when a `*` can give any.
    by_build: Option<BTreeSet<String>>,
    /// The names of the macros that it declares.
    macros: BTreeSet<String>,
    /// Its files, without links.
    pub files: BTreeSet<PathBuf>,
}

/// What paths stand for in the crates that have an index, by the root and the path.
type Known = HashMap<(String, String), Option<NameTarget>>;

/// The crates of a workspace that are known by their texts, with these.
pub(crate) struct TextCrates {
    pub(super) crates: Vec<Crate>,
    sources: BTreeMap<String, Arc<Source>>,
    /// Those that no unit compiles.
    new: BTreeSet<String>,
    /// The modules that each file has: the crate, the start and the number there.
    modules: HashMap<String, Vec<(usize, usize, usize)>>,
    /// For the time of a question.
    pub(super) known: Mutex<Known>,
    /// The same.
    pub(super) members: Mutex<Members>,
}

impl TextCrates {
    pub(super) fn read(&self, file: &str) -> Option<&Read> {
        self.sources.get(file).map(|source| source.read())
    }

    pub fn text(&self, file: &str) -> Option<&str> {
        self.sources.get(file).map(|source| source.text.as_str())
    }

    pub fn files(&self) -> impl Iterator<Item = &String> {
        self.sources.keys()
    }

    /// The modules of `file` that start at `scope`, each with the number of its crate.
    pub fn modules_at(&self, file: &str, scope: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.modules.get(file).into_iter().flatten().filter(move |(_, start, _)| *start == scope).map(|&(krate, _, module)| (krate, module))
    }

    /// The numbers of the crates that have `file`.
    pub fn crates_of(&self, file: &str) -> BTreeSet<usize> {
        self.modules.get(file).into_iter().flatten().map(|&(krate, ..)| krate).collect()
    }

    /// Whether the code of the crate `krate` can have items of a crate that `is_it` holds for: its own, one that it names, or one behind these.
    pub(super) fn can_use(&self, krate: usize, is_it: impl Fn(&Used) -> bool) -> bool {
        let (mut seen, mut left) = (BTreeSet::from([krate]), vec![krate]);
        while let Some(number) = left.pop() {
            let names = &self.crates[number].names;
            if is_it(&Used::ByText(number)) || names.values().any(&is_it) {
                return true;
            }
            left.extend(names.values().filter_map(|used| if let Used::ByText(next) = used { Some(*next) } else { None }).filter(|next| seen.insert(*next)));
        }
        false
    }

    /// What the index has beside `file`: the most that it has for one of the crates with the file.
    pub(super) fn beside(&self, file: &str) -> Beside {
        let mut of = self.modules.get(file).into_iter().flatten().map(|&(krate, ..)| self.crates[krate].beside).collect::<Vec<_>>();
        of.sort_by_key(|beside| *beside as u8);
        of.pop().unwrap_or(Beside::Nothing)
    }

    /// Whether only the build with the tests, or only the one without, has the module `module` of the crate `krate`.
    pub(super) fn build_of(&self, krate: usize, module: usize) -> Option<bool> {
        let of = &self.crates[krate];
        only_build_of(&of.modules, module).or(of.in_tests)
    }

    /// Whether `code`, a part of `file`, has a name that can be something else in one of the builds of the crate: with the tests, or without them.
    pub(super) fn is_by_build(&self, file: &str, code: &str) -> bool {
        self.crates_of(file).into_iter().any(|krate| match &self.crates[krate].by_build {
            Some(names) => raw_names::has_one_of(code, names),
            None => !code.trim().is_empty(),
        })
    }

    /// The path of the module that `file` is, with the name of the crate in front.
    pub fn path_of_file(&self, file: &str) -> Option<String> {
        let (krate, mut at) = self.modules_at(file, 0).next()?;
        let of = &self.crates[krate];
        let mut path = Vec::new();
        while let Some(up) = of.modules[at].up {
            path.insert(0, of.modules[at].name.as_str());
            at = up;
        }
        path.insert(0, &of.name);
        Some(path.join("::"))
    }

    /// `names` with those that a `use … as` in one of the texts gives for one of them.
    pub fn with_aliases(&self, mut names: BTreeSet<String>) -> BTreeSet<String> {
        loop {
            let brought = self.sources.values().filter(|source| names.iter().any(|name| source.text.contains(name.as_str()))).flat_map(|source| &source.read().brought);
            let given = brought.filter(|import| import.path.last().is_some_and(|last| names.contains(last))).filter_map(|import| import.name.as_ref());
            let new: Vec<String> = given.filter(|name| *name != "_" && !names.contains(*name)).cloned().collect();
            if new.is_empty() {
                return names;
            }
            names.extend(new);
        }
    }

    /// Whether something in `file` or its crate gives `name` to another macro than the one of the standard library. A crate outside the workspace that has one of
    /// the name has it in place of that.
    pub fn is_other_macro(&self, file: &str, name: &str) -> bool {
        let crates: Vec<&Crate> = self.crates_of(file).into_iter().map(|krate| &self.crates[krate]).collect();
        let is_of_workspace = |first: &str| matches!(first, "crate" | "self" | "super") || crates.iter().any(|of| of.names.contains_key(first));
        let is_of_another = |import: &Brought| import.path.first().is_some_and(|first| is_of_workspace(first)) || import.path.last().is_some_and(|last| last != name);
        let mut brought = self.read(file).into_iter().flat_map(|read| &read.brought).filter(|import| import.name.as_deref() == Some(name));
        crates.iter().any(|of| of.macros.contains(name)) || brought.any(is_of_another)
    }

    /// The text of `file` for a search in it, with what the index lacks of it as new. `now`: what is known of the text that was indexed. `None` when
    /// the index lacks nothing of it.
    pub fn moved(self: &Arc<Self>, file: &str, now: Option<&Moved>) -> Option<Moved> {
        let text = self.text(file)?.to_string();
        let moved = match self.beside(file) {
            // That a file is for the tests alone can be told in another one.
            _ if self.new.contains(file) => Moved::unindexed(text),
            // What the library has can be something else in the tests.
            Beside::Crate => {
                let is_by_build = self.is_by_build(file, &text);
                Moved::new(without_tests(now.map_or(text.as_str(), |moved| &moved.indexed)), text).with_unsure(is_by_build)
            }
            // A changed import reaches lines that stayed.
            Beside::Older => {
                let moved = Moved::new(now?.indexed.clone(), text);
                let is_changed = moved.changed_imports().is_some();
                moved.with_unsure(is_changed)
            }
            Beside::Nothing | Beside::Package => Moved::unindexed(text),
        };
        Some(moved.with_texts(Arc::clone(self)))
    }
}

/// `names` with those that `imports` bring in by a path with one of them. `None` when a `*` can give any.
fn with_brought(mut names: BTreeSet<String>, imports: &[&Brought]) -> Option<BTreeSet<String>> {
    loop {
        let before = names.len();
        for import in imports {
            if import.path.iter().any(|name| names.contains(name)) {
                names.insert(import.name.clone()?);
            }
        }
        if names.len() == before {
            return Some(names);
        }
    }
}

/// Whether only the build with the tests, or only the one without, has the module `module`, by the lines of it and of those around it.
fn only_build_of(modules: &[Module], module: usize) -> Option<bool> {
    std::iter::successors(Some(module), |&module| modules[module].up).find_map(|module| modules[module].builds.only())
}

/// `text` with nothing on the lines that have code of the unit tests, also when other code is there too.
fn without_tests(text: &str) -> String {
    let (parts, mut start) = (parts_for_tests(&ridx_syntax::parse(text)), 0);
    let mut kept = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (from, to) = (start + line.len() - line.trim_start().len(), start + line.trim_end().len());
        let is_of_tests = parts.iter().any(|part| part.start < to && from < part.end);
        kept.push_str(if is_of_tests { "\n" } else { line });
        start += line.len();
    }
    kept
}

/// The [`TextCrates`] of the workspaces, kept from one question to the next.
#[derive(Default)]
pub(super) struct AllTextCrates {
    of: HashMap<PathBuf, (IndexId, Instant, Option<Arc<TextCrates>>)>,
    behind: Behind,
    /// The code of the tests in the file that was asked about last.
    tests: Option<ForTests>,
    /// The files as they were read last, those that are open with no stamp.
    sources: HashMap<String, (Option<Stamp>, Arc<Source>)>,
}

/// Which code of a text only the tests have.
struct ForTests {
    file: String,
    text: String,
    index: IndexId,
    /// `None` when the index has another text of the file.
    parts: Option<Vec<Range<usize>>>,
}

impl AllTextCrates {
    /// Whether the index can lack what stands at the byte `at` of `text`, the file `file`. It is asked wherever the cursor rests, and
    /// tells that without reading the crates.
    pub fn can_be_asked(&mut self, ws: &WorkspaceIndex, ov: &OverlayManager, (file, text): (&str, &str), at: usize) -> bool {
        if self.behind.of(ws, ov).is_empty() && ws.not_indexed().is_none_or(|missing| missing.is_empty()) {
            return false;
        }
        let is_known = |known: &&ForTests| known.index == id_of(ws) && known.file == file && known.text == text;
        if self.tests.as_ref().filter(is_known).is_none() {
            // The index has all of a file that is as it was, but for the tests.
            let is_as_it_was = ws.compiled_hash(file).is_some_and(|hash| is_source_of(hash, text.as_bytes()));
            let parts = is_as_it_was.then(|| parts_for_tests(&ridx_syntax::parse(text)));
            self.tests = Some(ForTests { file: file.to_string(), text: text.to_string(), index: id_of(ws), parts });
        }
        let parts = self.tests.as_ref().and_then(|known| known.parts.as_ref());
        parts.is_none_or(|parts| parts.iter().any(|part| part.contains(&at)))
    }

    /// Those of `ws` by the texts of now. `None` when the index has all of its crates as they are.
    pub fn of(&mut self, ws: &WorkspaceIndex, ov: &OverlayManager) -> Option<Arc<TextCrates>> {
        let behind = self.behind.of(ws, ov);
        if behind.is_empty() && ws.not_indexed().is_none_or(|missing| missing.is_empty()) {
            return None;
        }
        let (root, id) = (root_of(ws), id_of(ws));
        let has_all = |of: &TextCrates| behind.iter().all(|krate| of.crates.iter().any(|known| known.root == krate.root));
        let is_same = |of: &TextCrates| has_all(of) && of.sources.iter().all(|(file, source)| ov.get(file).is_none_or(|open| open.text == source.text));
        if let Some((_, _, known)) = self.of.get(root).filter(|(known, at, _)| *known == id && at.elapsed() < FRESH) {
            if known.as_ref().map_or(behind.is_empty(), |of| is_same(of)) {
                if let Some(of) = known {
                    of.known.lock().unwrap_or_else(|e| e.into_inner()).clear();
                    of.members.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
                return known.clone();
            }
        }
        if self.of.len() >= WORKSPACES {
            self.of.clear();
            self.sources.clear();
        }
        let found = Some(self.read(ws, behind, ov)).filter(|of| !of.crates.is_empty()).map(Arc::new);
        self.of.insert(root.to_path_buf(), (id, Instant::now(), found.clone()));
        found
    }

    /// The client reported a change.
    pub fn look_again(&mut self) {
        self.of.clear();
        self.behind.look_again();
    }

    fn read(&mut self, ws: &WorkspaceIndex, behind: Vec<CrateByText>, ov: &OverlayManager) -> TextCrates {
        let open: HashMap<PathBuf, String> = ov.open_file_paths().into_iter().map(|file| (canonicalize_cached(Path::new(&file)), file)).collect();
        let below = ws.workspace_root().map(|root| (root, canonicalize_cached(root)));
        let name = |path: &Path| {
            let as_it_is = || below.as_ref().and_then(|(root, real)| Some(root.join(path.strip_prefix(real).ok()?)));
            open.get(path).cloned().unwrap_or_else(|| name_of(as_it_is().as_deref().unwrap_or(path)))
        };
        // A build script is linked with other crates than the code of its package: its unit tells nothing of that.
        let can_tell = |unit: &usize| !ws.is_reader_external(*unit) && ws.target_kind_at(*unit) != Some(TargetKind::CustomBuild);
        let own = (0..ws.readers().len()).filter(can_tell).filter_map(|unit| ws.source_root_at(unit));
        let packages: BTreeSet<PathBuf> = own.map(canonicalize_cached).collect();
        let mut all = ws.crates_by_text();
        let listed = all.len();
        all.extend(behind);
        let mut found =
            TextCrates { crates: Vec::new(), sources: BTreeMap::new(), new: BTreeSet::new(), modules: HashMap::new(), known: Mutex::default(), members: Mutex::default() };
        let mut declared = Vec::new();
        for of in &all {
            let sources = std::cell::RefCell::new(&mut *self);
            let named_of = |path: &Path| {
                let real = canonicalize_cached(path);
                let source = sources.borrow_mut().source(&name(&real), ov)?;
                Some((real, Arc::clone(&source.named)))
            };
            declared.push(declared_with((&of.root, true), named_of, |_, _| {}));
        }
        for path in declared.iter().flat_map(BTreeMap::keys) {
            let file = name(path);
            if let Some((_, source)) = self.sources.get(&file) {
                found.sources.insert(file, Arc::clone(source));
            }
        }
        if all.iter().any(|of| of.lacks != Lacks::All) {
            found.new = found.sources.keys().filter(|file| ws.compiled_hash(file).is_none()).cloned().collect();
        }
        in_threads(&Vec::from_iter(found.sources.values()), |source| {
            source.read();
        });
        for (of, files) in all.iter().zip(declared) {
            let own = files.keys().cloned().collect();
            let files = files.into_iter().map(|(file, line)| (name(&file), line.map(|(file, at)| (name(&file), at)))).collect();
            let modules = modules_of(&found.sources, &name(&of.root), &files);
            for (number, module) in modules.iter().enumerate() {
                found.modules.entry(module.file.clone()).or_default().push((found.crates.len(), module.scope, number));
            }
            let used = |root: &PathBuf| match all.iter().position(|other| other.root == *root && other.lacks == Lacks::All) {
                Some(number) => Used::ByText(number),
                None => Used::Indexed(name(root)),
            };
            let beside = match of.lacks {
                Lacks::Tests => Beside::Crate,
                Lacks::Changes => Beside::Older,
                Lacks::All if packages.contains(&of.package) => Beside::Package,
                Lacks::All => Beside::Nothing,
            };
            let by_build = modules.iter().filter_map(|module| found.read(&module.file)).try_fold(BTreeSet::new(), |mut names, read| {
                names.extend(read.own.iter().filter(|own| own.builds.only().is_some()).map(|own| own.name.clone()));
                for import in read.brought.iter().filter(|import| import.builds.only().is_some()) {
                    names.insert(import.name.clone()?);
                }
                Some(names)
            });
            // What a module of one build alone brings in is for no code that both have.
            let of_both = modules.iter().enumerate().filter(|(number, _)| only_build_of(&modules, *number).is_none());
            let imports = of_both.filter_map(|(_, module)| Some((module.scope, found.read(&module.file)?)));
            let imports: Vec<&Brought> = imports.flat_map(|(scope, read)| read.brought.iter().filter(move |import| import.scopes.last() == Some(&scope))).collect();
            let by_build = by_build.and_then(|names| with_brought(names, &imports));
            let macros = modules.iter().filter(|module| module.scope == 0).filter_map(|module| found.read(&module.file)).flat_map(|read| read.macros.iter().cloned()).collect();
            let CrateByText { name, names, root, outside, in_tests, .. } = of;
            let names = names.iter().map(|(name, root)| (name.clone(), used(root))).collect();
            found.crates.push(Crate {
                name: name.clone(),
                root: root.clone(),
                beside,
                is_listed: found.crates.len() < listed,
                modules,
                names,
                outside: outside.clone(),
                in_tests: *in_tests,
                by_build,
                macros,
                files: own,
            });
        }
        found
    }

    /// The text that `file` has now, as it was read before when it is the same.
    fn source(&mut self, file: &str, ov: &OverlayManager) -> Option<Arc<Source>> {
        let open = ov.get(file).map(|open| &open.text);
        let now = if open.is_some() { None } else { Some(stamp(file)?) };
        if let Some((_, source)) = self.sources.get(file).filter(|(at, source)| *at == now && open.is_none_or(|open| *open == source.text)) {
            return Some(Arc::clone(source));
        }
        let source = Arc::new(Source::new(open.cloned().or_else(|| std::fs::read_to_string(file).ok())?));
        self.sources.insert(file.to_string(), (now, Arc::clone(&source)));
        Some(source)
    }
}

/// The modules of the crate with the root `root`. `files`: each with the file and the byte of the line that leads to it.
fn modules_of(sources: &BTreeMap<String, Arc<Source>>, root: &str, files: &BTreeMap<String, Option<(String, usize)>>) -> Vec<Module> {
    let mut modules: Vec<Module> = Vec::new();
    let mut at: HashMap<(&str, usize), usize> = HashMap::new();
    // One without a line is included somewhere, and what is around it there is not known.
    let with_line = files.iter().filter(|(file, line)| *file != root && line.is_some()).map(|(file, _)| file.as_str());
    for file in std::iter::once(root).chain(with_line) {
        // The one of the root is there without its file, which can be gone for a moment.
        let inline = sources.get(file).into_iter().flat_map(|source| &source.read().inline).map(|module| (module.scope, Some(module.at)));
        for (scope, name) in std::iter::once((0, None)).chain(inline) {
            at.insert((file, scope), modules.len());
            modules.push(Module { file: file.to_string(), scope, at: name, name: String::new(), up: None, below: BTreeMap::new(), builds: Builds::ALL });
        }
    }
    let mut links = Vec::new();
    for (&(file, scope), &number) in &at {
        let Some(source) = sources.get(file) else { continue };
        let builds_at = |source: &Source, at: usize| source.read().own.iter().find(|own| own.at == at).map_or(Builds::ALL, |own| own.builds);
        if let Some(module) = source.read().inline.iter().find(|module| module.scope == scope) {
            links.push((number, (file, module.around), module.name.clone(), builds_at(source, module.at)));
        } else if let Some((parent, line)) = files.get(file).and_then(Option::as_ref).filter(|_| file != root) {
            let of = sources.get(parent).and_then(|source| source.read().own.iter().find(|own| own.at == *line));
            // One in the call of a macro is none of the items: the module around that is taken for the whole file.
            let named = || sources.get(parent)?.named.modules.iter().filter_map(|names| names.last()).find(|module| module.at == *line).map(|module| module.name.clone());
            let (scope, name, builds) = of.map_or_else(|| (0, named().unwrap_or_default(), Builds::ALL), |own| (own.scope, own.name.clone(), own.builds));
            links.push((number, (parent.as_str(), scope), name, builds));
        }
    }
    links.sort_by(|one, other| (one.0, one.1, &one.2).cmp(&(other.0, other.1, &other.2)));
    for (number, around, name, builds) in links {
        let Some(&up) = at.get(&around) else { continue };
        modules[number].up = Some(up);
        modules[number].name = name.clone();
        modules[number].builds = builds;
        modules[up].below.entry(name).or_default().push(number);
    }
    modules
}
