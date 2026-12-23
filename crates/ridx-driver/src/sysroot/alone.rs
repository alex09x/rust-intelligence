/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the driver does with the standard library of a target alone, asked for by an option in place of a compile:
//! `--sysroot-cas-key` names its index, `--index-sysroot` makes it when it is not in the shared cache, and
//! `--audit-sysroot` says how much of it an index has.

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{host_tuple, Input};
use rustc_span::FileName;

type Job = Box<dyn for<'tcx> FnOnce(TyCtxt<'tcx>) + Send>;

/// Does what the option among `args` asks for; `None` when they are those of a compile.
pub(crate) fn run(args: &[String]) -> Option<Result<(), ()>> {
    let option = args.iter().find(|a| matches!(a.as_str(), "--sysroot-cas-key" | "--index-sysroot" | "--audit-sysroot"))?;
    let given = args.windows(2).find(|w| w[0] == "--target").map(|w| w[1].as_str());
    let target = given.or_else(|| args.iter().find_map(|a| a.strip_prefix("--target="))).unwrap_or_else(|| host_tuple());
    Some(match option.as_str() {
        "--sysroot-cas-key" => {
            println!("{}", super::compute_sysroot_cas_key_str(None, target));
            Ok(())
        }
        "--index-sysroot" => index(target),
        _ => with_library(target, "", Box::new(|tcx| super::audit::print_sysroot_completeness(&super::audit::audit_sysroot_completeness(tcx)))),
    })
}

/// Makes the index of the library of `target` when it is not in the shared cache.
fn index(target: &str) -> Result<(), ()> {
    let make = || Box::new(|tcx: TyCtxt<'_>| drop(super::ensure_sysroot_indexed(tcx, super::discover_rust_src_path(tcx).as_deref())));
    // A target without an operating system has no `std`.
    with_library(target, "", make()).or_else(|()| with_library(target, "#![no_std]", make()))?;
    let dir = super::sysroot_dir(&super::compute_sysroot_cas_key_str(None, target));
    if ridx_format::sysroot::is_whole(&dir) {
        return Ok(());
    }
    eprintln!("error: cannot write the index of the library of {target} to {}", dir.display());
    Err(())
}

/// Runs `job` with the library of `target` loaded, by a compile of a crate that has `attributes` and no code.
fn with_library(target: &str, attributes: &str, job: Job) -> Result<(), ()> {
    // The compiler wants the name of a file. It writes the paths of the library by the edition of the crate it compiles.
    let args = ["rustc", "ridx_library.rs", "--crate-name=ridx_library", "--crate-type=lib", "--edition=2021", "--emit=metadata", "--target", target].map(str::to_string);
    crate::run_with_callbacks(&args, &mut Alone { text: format!("{attributes} extern crate alloc;"), job: Some(job) })
}

struct Alone {
    text: String,
    job: Option<Job>,
}

impl Callbacks for Alone {
    fn config(&mut self, config: &mut Config) {
        config.input = Input::Str { name: FileName::Custom("ridx_library".to_string()), input: std::mem::take(&mut self.text) };
    }

    fn after_analysis<'tcx>(&mut self, _: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        if let Some(job) = self.job.take() {
            job(tcx);
        }
        Compilation::Stop
    }
}
