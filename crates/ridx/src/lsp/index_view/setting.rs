/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A configuration beside the one that is compiled, and the text that a file has there: `*` stands in it for each flag that is set in place of
//! one that is not, and `_` for the other way round.

use super::conditions::{conditions, Condition, Flag, Placed};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// The systems that are no Unix. What this list does not have is one.
const NOT_UNIX: [&str; 9] = ["windows", "wasi", "unknown", "none", "uefi", "cuda", "hermit", "xous", "zkvm"];
/// The systems that are tried where a condition does not name one, the last of them a Unix that none does.
const SYSTEMS: [&str; 6] = ["linux", "macos", "windows", "wasi", "none", "(other)"];
/// The keys that have one value.
const SINGLE: [&str; 6] = ["target_arch", "target_env", "target_vendor", "target_endian", "target_pointer_width", "panic"];
/// How many settings are tried where a condition holds in several, and how many before two conditions count as apart.
const MAX_WAYS: usize = 16;
const ALL_WAYS: usize = 1024;

/// A search for the settings in which conditions hold.
struct Search<'a> {
    /// What is compiled has the flag.
    is_set: &'a dyn Fn(&Flag) -> bool,
    most: usize,
    /// Whether some were not tried.
    is_cut: Cell<bool>,
    /// The systems that the conditions name.
    systems: BTreeSet<&'a str>,
}

impl<'a> Search<'a> {
    fn new(conditions: impl Iterator<Item = &'a Condition>, is_set: &'a dyn Fn(&Flag) -> bool, most: usize) -> Self {
        let mut systems = BTreeSet::new();
        conditions.for_each(|one| one.add_systems(&mut systems));
        Self { is_set, most, is_cut: Cell::new(false), systems }
    }

    fn first(&self, ways: impl Iterator<Item = Setting>) -> Vec<Setting> {
        let mut found: Vec<Setting> = ways.take(self.most + 1).collect();
        self.is_cut.set(self.is_cut.get() || found.len() > self.most);
        found.truncate(self.most);
        found
    }
}

/// A configuration beside the one that is compiled, by the flags that are others there.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Setting {
    flags: BTreeMap<Flag, bool>,
    system: Option<String>,
    /// Conditions without a flag that hold nowhere, `any()`, and do here.
    forced: BTreeSet<Condition>,
}

impl Setting {
    /// What `flag` was made here.
    fn made(&self, (name, value): &Flag) -> Option<bool> {
        // Another value of the same key can hold.
        let is_other = || SINGLE.contains(&name.as_str()) && self.flags.iter().any(|((key, _), &is_set)| is_set && key == name);
        self.flags.get(&(name.clone(), value.clone())).copied().or_else(|| is_other().then_some(false))
    }

    /// What `flag` is here, if this tells it.
    fn value(&self, (name, value): &Flag) -> Option<bool> {
        if let Some(made) = self.made(&(name.clone(), value.clone())) {
            return Some(made);
        }
        let (system, value) = (self.system.as_deref()?, value.as_deref());
        let is_unix = !NOT_UNIX.contains(&system);
        Some(match (name.as_str(), value) {
            ("unix", None) | ("target_family", Some("unix")) => is_unix,
            ("windows", None) | ("target_family", Some("windows")) => system == "windows",
            ("target_family", Some("wasm")) => matches!(system, "wasi" | "emscripten" | "unknown"),
            ("target_os", Some(value)) => value == system,
            ("target_vendor", Some(value)) => value == if system == "windows" { "pc" } else { "unknown" },
            ("target_env", Some(value)) => (system, value) == ("windows", "msvc") || (system, value) == ("linux", "gnu"),
            _ => return None,
        })
    }

    /// Whether `condition` holds here. `is_set`: what is compiled has the flag.
    pub fn holds(&self, condition: &Condition, is_set: &dyn Fn(&Flag) -> bool) -> bool {
        match condition {
            _ if self.forced.contains(condition) => true,
            Condition::Is(flag) => self.value(flag).unwrap_or_else(|| is_set(flag)),
            Condition::All(all) => all.iter().all(|one| self.holds(one, is_set)),
            Condition::Any(all) => all.iter().any(|one| self.holds(one, is_set)),
            Condition::Not(one) => !self.holds(one, is_set),
        }
    }

    /// This one, changed so that `condition` holds, or does not: in each way that what is told here already does not rule out.
    fn ways(&self, condition: &Condition, holds: bool, search: &Search<'_>) -> Vec<Self> {
        if self.holds(condition, search.is_set) == holds {
            return vec![self.clone()];
        }
        let mut changed: Vec<Self> = match condition {
            _ if holds && !condition.has_flag() => {
                let mut there = self.clone();
                there.forced.insert(condition.clone());
                vec![there]
            }
            Condition::Is(flag) => self.with_flag(flag, holds, &search.systems),
            Condition::Not(one) => self.ways(one, !holds, search),
            Condition::All(all) | Condition::Any(all) if matches!(condition, Condition::All(_)) == holds => self.in_turn(all, holds, search),
            Condition::All(all) | Condition::Any(all) => search.first(all.iter().flat_map(|one| self.ways(one, holds, search))),
        };
        changed.retain(|changed| changed.holds(condition, search.is_set) == holds);
        changed
    }

    /// This one, changed so that each of `conditions` holds, or does not: in each way.
    fn in_turn<'c>(&self, conditions: impl IntoIterator<Item = &'c Condition>, holds: bool, search: &Search<'_>) -> Vec<Self> {
        let mut conditions: Vec<&Condition> = conditions.into_iter().collect();
        // Those that name a system come first: `not(windows)` alone can be any.
        conditions.sort_by_key(|one| !(holds && one.names_system()));
        let is_there = |there: &Self| conditions.iter().all(|one| there.holds(one, search.is_set) == holds);
        let with = |known: Vec<Self>, one: &&Condition| search.first(known.iter().flat_map(|known| known.ways(one, holds, search)));
        let mut known = vec![self.clone()];
        // One that held by itself can need more when another one was made to hold.
        while !known.iter().all(is_there) {
            known = search.first(known.into_iter().flat_map(|there| if is_there(&there) { vec![there] } else { conditions.iter().fold(vec![there], with) }));
        }
        known
    }

    pub fn with(&self, conditions: &BTreeSet<Condition>, is_set: &dyn Fn(&Flag) -> bool) -> Option<Self> {
        self.in_turn(conditions, true, &Search::new(conditions.iter(), is_set, MAX_WAYS)).into_iter().next()
    }

    /// The ways to make `flag` another one, the usual one first. `systems`: those that can be asked for.
    fn with_flag(&self, flag: &Flag, holds: bool, systems: &BTreeSet<&str>) -> Vec<Self> {
        // A system has a usual vendor and environment, and can have another one.
        let is_usual = matches!(flag.0.as_str(), "target_env" | "target_vendor");
        if self.made(flag).is_some() || !is_usual && self.value(flag).is_some() {
            return Vec::new();
        }
        if !matches!((flag.0.as_str(), &flag.1), ("unix" | "windows", None) | ("target_family" | "target_os", Some(_))) {
            let mut there = self.clone();
            there.flags.insert(flag.clone(), holds);
            return vec![there];
        }
        if self.system.is_some() {
            return Vec::new();
        }
        let named = flag.1.as_deref().filter(|_| flag.0 == "target_os").into_iter().chain(SYSTEMS).chain(systems.iter().copied());
        let mut found: Vec<Self> = Vec::new();
        for system in named {
            let there = Self { system: Some(system.to_string()), ..self.clone() };
            if there.value(flag) == Some(holds) && !found.contains(&there) {
                found.push(there);
            }
        }
        found
    }

    /// Whether a flag of `condition` is another one here.
    pub fn changes(&self, condition: &Condition, is_set: &dyn Fn(&Flag) -> bool) -> bool {
        match condition {
            _ if self.forced.contains(condition) => true,
            Condition::Is(flag) => self.value(flag).is_some_and(|value| value != is_set(flag)),
            Condition::All(all) | Condition::Any(all) => all.iter().any(|one| self.changes(one, is_set)),
            Condition::Not(one) => self.changes(one, is_set),
        }
    }

    /// `text` with what the flags are here in their place. All that stays is at the same bytes.
    pub fn text(&self, text: &str, is_set: &dyn Fn(&Flag) -> bool) -> Option<String> {
        let mut there = text.to_string();
        let mut put = |place: &Range<usize>, value: bool| {
            let word = if value { '*' } else { '_' };
            let blank = |(at, byte): (usize, u8)| match byte {
                _ if at == 0 => word,
                b'\n' => '\n',
                _ => ' ',
            };
            there.replace_range(place.clone(), &text[place.clone()].bytes().enumerate().map(blank).collect::<String>());
        };
        for Placed { flags, fixed, .. } in conditions(text, &ridx_syntax::lex(text)) {
            for (condition, place) in &fixed {
                let value = self.holds(condition, is_set);
                if value != Self::default().holds(condition, is_set) {
                    put(place, value);
                }
            }
            for (flag, place) in &flags {
                self.value(flag).filter(|&value| value != is_set(flag)).into_iter().for_each(|value| put(place, value));
            }
        }
        (there != text).then_some(there)
    }
}

/// Whether `a` and `b` hold nowhere together, and each does somewhere.
pub(super) fn are_apart(a: &BTreeSet<Condition>, b: &BTreeSet<Condition>) -> bool {
    let can_hold = |conditions: &BTreeSet<Condition>| Setting::default().with(conditions, &|_| false).is_some();
    let both: BTreeSet<Condition> = a.union(b).cloned().collect();
    let search = Search::new(a.union(b), &|_| false, ALL_WAYS);
    Setting::default().in_turn(&both, true, &search).is_empty() && !search.is_cut.get() && can_hold(a) && can_hold(b)
}

/// Whether there is a configuration in which `conditions` hold, and none of `others` does as a whole.
pub(in crate::lsp) fn can_be_without(conditions: &BTreeSet<Condition>, others: &[BTreeSet<Condition>]) -> bool {
    let is_always = |other: &BTreeSet<Condition>| other.iter().all(|one| !one.has_flag() && Setting::default().holds(one, &|_| false));
    let not_all = |other: &BTreeSet<Condition>| Condition::Not(Box::new(Condition::All(other.iter().cloned().collect())));
    let all = conditions.iter().cloned().chain(others.iter().map(not_all)).collect();
    !others.iter().any(is_always) && Setting::default().with(&all, &|_| false).is_some()
}

/// Settings that between them have each set of `all` hold, as few as that takes, each with the sets that hold there.
pub(super) fn settings(all: impl Iterator<Item = BTreeSet<Condition>>, is_set: &dyn Fn(&Flag) -> bool) -> Vec<(Setting, Vec<BTreeSet<Condition>>)> {
    let mut found: Vec<(Setting, Vec<BTreeSet<Condition>>)> = Vec::new();
    for conditions in all {
        let with = |setting: &Setting| setting.with(&conditions, is_set);
        let known = found.iter().enumerate().find_map(|(at, (setting, others))| {
            let there = with(setting)?;
            others.iter().flatten().all(|one| there.holds(one, is_set)).then_some((at, there))
        });
        match known {
            Some((at, there)) => {
                found[at].0 = there;
                found[at].1.push(conditions);
            }
            None => found.push((with(&Setting::default()).unwrap_or_default(), vec![conditions])),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::conditions::conditions_in;
    use super::*;

    /// What is compiled here: macOS without features.
    fn is_set(flag: &Flag) -> bool {
        [("unix", None), ("target_os", Some("macos")), ("target_family", Some("unix")), ("debug_assertions", None)].contains(&(&*flag.0, flag.1.as_deref()))
    }

    fn with(setting: &Setting, condition: Condition) -> Option<Setting> {
        setting.with(&BTreeSet::from([condition]), &is_set)
    }

    fn condition(text: &str) -> Condition {
        conditions_in(&format!("#[cfg({text})]")).pop_first().unwrap()
    }

    #[test]
    fn a_setting_where_a_condition_holds() {
        for (text, expected) in [
            ("windows", "windows=1 unix=0 linux=0 macos=0"),
            ("not(unix)", "windows=1 unix=0 linux=0 macos=0"),
            ("target_os = \"linux\"", "windows=0 unix=1 linux=1 macos=0"),
            ("not(target_os = \"macos\")", "windows=0 unix=1 linux=1 macos=0"),
            ("not(target_os = \"linux\")", "windows=0 unix=1 linux=0 macos=1"),
            ("any(target_os = \"macos\", windows)", "windows=0 unix=1 linux=0 macos=1"),
            ("all(feature = \"extra\", any(windows, target_os = \"linux\"))", "windows=1 unix=0 linux=0 macos=0"),
            ("not(debug_assertions)", "windows=0 unix=1 linux=0 macos=1"),
        ] {
            let of = condition(text);
            let setting = with(&Setting::default(), of).unwrap_or_else(|| panic!("{text}"));
            let is = |text: &str| u8::from(setting.holds(&condition(text), &is_set));
            let found = format!("windows={} unix={} linux={} macos={}", is("windows"), is("unix"), is("target_os = \"linux\""), is("target_os = \"macos\""));
            assert_eq!((found.as_str(), is(text)), (expected, 1), "{text}");
        }
        // The host can be Windows, too.
        let on_windows = |flag: &Flag| [("windows", None), ("target_os", Some("windows"))].contains(&(&*flag.0, flag.1.as_deref()));
        for text in ["all(not(windows), target_os = \"netbsd\")", "all(not(windows), not(target_os = \"linux\"))", "all(not(windows), any(target_os = \"ios\", feature = \"a\"))"] {
            let of = BTreeSet::from([condition(text)]);
            assert!(Setting::default().with(&of, &on_windows).is_some_and(|there| there.holds(&condition(text), &on_windows)), "{text}");
        }
        let windows = with(&Setting::default(), condition("windows")).unwrap();
        assert!(with(&windows, condition("target_os = \"linux\"")).is_none());
        assert!(with(&windows, condition("all(loom, not(unix))")).is_some());
        assert!(with(&Setting::default(), condition("all(loom, not(loom))")).is_none());
        // The first of two ways can be ruled out further on.
        assert!(with(&Setting::default(), condition("all(any(a, b), not(a))")).is_some());
        assert!(with(&windows, condition("target_env = \"gnu\"")).is_some_and(|there| !there.holds(&condition("target_env = \"msvc\""), &is_set)));
        let never = with(&Setting::default(), condition("any(any())")).unwrap();
        assert_eq!(never.text("#[cfg(any(any()))] #[cfg(any())] fn a() {}", &is_set).unwrap(), "#[cfg(*         )] #[cfg(any())] fn a() {}");
        let inside = with(&Setting::default(), condition("all(a, any())")).unwrap();
        assert_eq!(inside.text("#[cfg(all(a, any()))] #[cfg(not(any(a, any())))] fn a() {}", &is_set).unwrap(), "#[cfg(all(*, *    ))] #[cfg(not(any(*, *    )))] fn a() {}");
        let accent = with(&Setting::default(), condition("feature = \"é\"")).unwrap();
        assert_eq!(accent.text("#[cfg(feature = \"é\")] fn a() {}", &is_set).unwrap(), "#[cfg(*             )] fn a() {}");
    }

    #[test]
    fn conditions_that_go_together() {
        let set = |texts: &str| texts.split_whitespace().map(condition).collect::<BTreeSet<_>>();
        for (a, b) in [("unix", "windows"), ("a", "not(a)"), ("any(a,b)", "not(any(b,a))"), ("target_os=\"linux\"", "not(unix)"), ("all(a,unix)", "all(a,windows)")] {
            assert!(are_apart(&set(a), &set(b)) && are_apart(&set(b), &set(a)), "{a} {b}");
        }
        for (a, b) in [
            ("unix", "unix"),
            ("", "windows"),
            ("a", "b"),
            ("unix", "not(windows)"),
            ("any(a,b)", "not(a)"),
            ("unix", "target_os=\"macos\""),
            ("unix windows", "a"),
            ("any(not(a),b)", "a"),
            ("all(any(not(a),b),any(a,c))", "not(c)"),
            ("unix", "any(target_os=\"freebsd\",windows)"),
            ("unix not(target_os=\"linux\")", "not(any(target_os=\"macos\",target_os=\"freebsd\"))"),
        ] {
            assert!(!are_apart(&set(a), &set(b)) && !are_apart(&set(b), &set(a)), "{a} {b}");
        }
        // More than a few ways have to be tried.
        let of = |count: usize| (1..=count).map(|at| format!("f{at}")).collect::<Vec<_>>().join(",");
        let (many, fewer) = (set(&format!("any({})", of(20))), set(&format!("not(any({}))", of(18))));
        assert!(!are_apart(&many, &fewer) && are_apart(&many, &set(&format!("not(any({}))", of(20)))));
        let can = |a: &str, others: &[&str]| can_be_without(&set(a), &others.iter().map(|other| set(other)).collect::<Vec<_>>());
        assert!(can("", &["unix"]) && can("unix", &["windows"]) && can("a", &["b", "all(a,c)"]) && can("unix", &["any()"]));
        assert!(!can("unix", &["unix"]) && !can("unix", &[""]) && !can("a", &["b", "any(a,c)"]) && !can("a", &["b", "not(b)"]));
    }

    #[test]
    fn as_few_settings_as_it_takes() {
        let set = |texts: &[&str]| texts.iter().map(|text| condition(text)).collect::<BTreeSet<_>>();
        let all = [
            set(&[]),
            set(&["windows"]),
            set(&["loom", "test"]),
            set(&["target_os = \"linux\""]),
            set(&["not(loom)", "windows"]),
            set(&["any(windows, target_os = \"linux\")"]),
            set(&["a", "not(a)"]),
        ];
        let found = settings(all.into_iter(), &is_set);
        // `not(loom)` does not go with the first one, which `loom` was put into.
        assert_eq!(found.iter().map(|(_, sets)| sets.len()).collect::<Vec<_>>(), [4, 1, 1, 1]);
    }

    #[test]
    fn a_text_where_a_setting_holds() {
        let text = "#[cfg(windows)]\nuse a::Config;\n#[cfg( unix )]\nuse b::{Config, Other};\n#[cfg_attr(windows, path = \"win.rs\")]\nmod sys;\n#[cfg(all(test, not(windows)))]\nfn é() {}\n\
                    macro_rules! cfg_net { ($i:item) => { #[cfg(all(unix, feature = \"net\"))] $i } }\ncfg_net! { mod udp; }\n#[cfg(debug_assertions)]\nfn stays() { let unix = 1; cfg(unix); }\n#[cfg(ios)] fn a() {}\n";
        let windows = with(&Setting::default(), condition("windows")).unwrap();
        let there = windows.text(text, &is_set).unwrap();
        assert_eq!(there.len(), text.len());
        let expected = text
            .replace("#[cfg(windows)]", "#[cfg(*      )]")
            .replace("( unix )", "( _    )")
            .replace("cfg_attr(windows,", "cfg_attr(*      ,")
            .replace("not(windows)", "not(*      )")
            .replace("all(unix,", "all(_   ,");
        assert_eq!(there, expected);
        assert_eq!(Setting::default().text(text, &is_set), None);
        assert!(conditions_in(text).iter().filter(|one| windows.changes(one, &is_set)).count() == 4);
    }
}
