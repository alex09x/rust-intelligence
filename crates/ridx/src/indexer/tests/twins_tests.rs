/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What exists once for each configuration: a rename changes all of it together, for the code beside it names whichever is there (issue #190).

use super::lock_indexer_test;
use super::new_item_tests::with_name;
use super::uses_left_out_tests::{assert_renamed, project};
use std::path::PathBuf;

const LIB: &str = "macro_rules! cfg_far {
    ($($item:item)*) => { $(#[cfg(elsewhere)] $item)* }
}
macro_rules! cfg_near {
    ($($item:item)*) => { $(#[cfg(not(elsewhere))] $item)* }
}
mod sys;
pub struct «File» {
    #[cfg(not(elsewhere))]
    pub «raw»: u8,
    #[cfg(elsewhere)]
    pub «raw»: u16,
    pub «kind»: «Kind»,
}
pub enum «Kind» {
    «Plain»,
    #[cfg(elsewhere)]
    «Far» { «wide»: «Size» },
}
pub struct «Size»(pub u8);
pub fn «open»(kind: «Kind») -> «File» {
    «File» {
        #[cfg(not(elsewhere))]
        «raw»: sys::«handle»(),
        #[cfg(elsewhere)]
        «raw»: sys::«handle»() as u16,
        «+kind»,
    }
}
pub fn «weight»(kind: &«Kind») -> u8 {
    match kind {
        #[cfg(not(elsewhere))]
        «Kind»::«Plain» => 1,
        #[cfg(elsewhere)]
        «Kind»::«Plain» => 2,
        #[cfg(elsewhere)]
        «Kind»::«Far» { «wide»: «Size»(wide) } => *wide,
    }
}
pub fn flags(«seen»: u8) -> u8 {
    #[cfg(elsewhere)]
    let «seen» = «seen» + 1;
    #[cfg(elsewhere)]
    let «mask» = 1;
    #[cfg(not(elsewhere))]
    let «mask» = 2;
    «seen» & «mask»
}
pub fn sent(_: sys::«Pipe», _: doc::«Doc») {}
#[cfg(elsewhere)]
mod doc {
    pub struct «Doc»;
}
#[cfg(not(elsewhere))]
mod doc {
    pub struct «Doc»(u8);
}
#[cfg(elsewhere)]
impl «File» {
    pub fn «close»(self) {}
}
#[cfg(not(elsewhere))]
impl «File» {
    pub fn «close»(self) {
        drop(self.«raw»)
    }
}
pub fn done(file: «File») {
    file.«close»()
}
pub trait Beats {
    fn «beat»(&self);
}
pub struct Cable;
impl Cable {
    pub fn «near.pulse»(&self) {}
    pub fn «near.beat»(&self) {}
}
pub fn wired(wire: sys::«Wire», plug: sys::«Plug») {
    drop((wire, plug))
}
#[cfg(not(elsewhere))]
mod run;
pub mod «task» {
    pub struct Job;
}
#[cfg(elsewhere)]
pub fn far_task() -> «task»::Job {
    «task»::Job
}
pub fn cabled(cable: Cable) {
    cable.«near.pulse»();
    cable.«near.beat»()
}
#[cfg(elsewhere)]
mod far_net {
    pub fn «send»() {}
}
#[cfg(elsewhere)]
use far_net as net;
#[cfg(not(elsewhere))]
mod near_net {
    pub fn «send»() {}
}
#[cfg(not(elsewhere))]
use near_net as net;
pub fn end() {
    net::«send»()
}
#[cfg(elsewhere)]
mod cords {
    pub struct «Cord»;
}
#[cfg(elsewhere)]
pub use cords::«Cord» as «Rope»;
#[cfg(not(elsewhere))]
pub struct «Rope»;
pub fn tied(_: «Rope») {}
";
const SYS: &str = "#[cfg_attr(elsewhere, path = \"far.rs\")]
#[cfg_attr(not(elsewhere), path = \"near.rs\")]
mod imp;
pub use imp::*;
cfg_near! {
    mod here;
    pub use here::«Pipe»;
}
cfg_far! {
    mod there;
    #[cfg(not(tiny))]
    pub use there::«Pipe»;
}
";
const NEAR: &str = "use crate::«Size»;
pub fn «handle»() -> u8 {
    «near.own»().0
}
fn «near.own»() -> «Size» {
    «Size»(3)
}
pub type «Wire» = crate::Cable;
pub struct «Plug» {
    pub «near.inner»: «Wire»,
}
";
const FAR: &str = "use crate::{«Size», Beats};
pub fn «handle»() -> u8 {
    «far.own»().0
}
fn «far.own»() -> «Size» {
    «Size»(4)
}
pub struct «Wire»;
impl «Wire» {
    pub fn «far.pulse»(&self) {}
}
pub fn sent(wire: «Wire») {
    wire.«far.pulse»()
}
pub struct «Plug» {
    «far.inner»: Option<«Wire»>,
}
impl «Plug» {
    pub fn plugged(&self) {
        if let Some(wire) = self.«far.inner».as_ref() {
            wire.«far.pulse»();
            wire.«beat»()
        }
    }
}
impl Beats for «Wire» {
    fn «beat»(&self) {}
}
";
/// What is there in this configuration only. Nothing in the text of `pop.rs` says so.
const RUN: &str = "mod pop;
pub use pop::pop;
pub mod «run.task» {
    pub struct Job;
}
";
const POP: &str = "use super::«run.task»;
pub fn pop() -> «run.task»::Job {
    «run.task»::Job
}
";
const HERE: &str = "pub struct «Pipe»;\n";
const THERE: &str = "pub struct «Pipe» {
    pub of: crate::«Size»,
}
";
const FILES: [(&str, &str); 8] = [
    ("src/lib.rs", LIB),
    ("src/sys/mod.rs", SYS),
    ("src/sys/near.rs", NEAR),
    ("src/sys/far.rs", FAR),
    ("src/sys/here.rs", HERE),
    ("src/sys/there.rs", THERE),
    ("src/run/mod.rs", RUN),
    ("src/run/pop.rs", POP),
];

const NAMES: &str = "File raw kind Kind Plain Far wide Size open weight seen mask Doc close send handle Pipe near.own far.own Wire near.pulse far.pulse Plug near.inner far.inner beat near.beat task run.task Rope Cord";

#[test]
fn what_each_configuration_has_is_renamed_together() {
    let _lock = lock_indexer_test();
    let Some((mut e, files)) = project("ridx_left_out_twins", &FILES) else { return };
    assert_renamed(&mut e, &files, NAMES.split(' '));
    assert!(e.server.shown.is_empty(), "{:?}", e.server.shown);
}

/// The files are open and have more lines than when they were indexed.
#[test]
fn what_each_configuration_has_in_edited_files() {
    let _lock = lock_indexer_test();
    let Some((mut e, files)) = project("ridx_left_out_twins_edited", &FILES) else { return };
    let files: Vec<(PathBuf, String)> = files.into_iter().map(|(file, code)| (file, format!("// More\n// lines.\n{code}"))).collect();
    files.iter().for_each(|(file, code)| e.edit(file, &with_name(code, "", "")));
    assert_renamed(&mut e, &files, NAMES.split(' '));
    assert!(e.server.shown.is_empty(), "{:?}", e.server.shown);
}
