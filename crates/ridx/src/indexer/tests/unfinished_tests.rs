/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A run that is stopped (Ctrl-C, a killed process) is completed by the next one (issue #135). The run is a process of its own here, with
//! a driver that waits in front of one crate, and is killed there.

use super::sample::{with_each_builder, Edit, Sample, PLAIN};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::unfinished::Unfinished;
use ridx_format::WorkspaceIndex;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// Has the workspace and the driver of the run in the process that is to be stopped.
const RUN: &str = "RIDX_TEST_RUN_TO_STOP";

/// No test of its own: `stop` starts it in another process.
#[test]
fn a_run_to_be_stopped() {
    let Ok(run) = std::env::var(RUN) else { return };
    let [ws, cas, driver, builder, all_features] = run.lines().collect::<Vec<_>>()[..] else { panic!("{run}") };
    let sample = Sample { all_features: all_features == "true", ..Sample::at(ws.into(), cas.into(), driver.into(), builder.parse().unwrap()) };
    let _ = try_run_indexing(sample.options());
}

/// Has a run index the workspace with `edits` in it, and kills it when it comes to the crate `name`. What it left undone.
fn stop(sample: &Sample, edits: Edit, name: &str) -> Option<Unfinished> {
    for (file, text) in edits {
        failed_build_tests::write(&sample.ws, file, text);
    }
    let (driver, reached) = (sample.ws.with_extension(format!("{name}.sh")), sample.ws.with_extension("reached"));
    let _ = fs::remove_file(&reached);
    let script =
        format!("#!/bin/sh\ncase \" $* \" in *\" --crate-name {name} \"*) : > '{}'; sleep 60; exit 1;; esac\nexec '{}' \"$@\"\n", reached.display(), sample.driver.display());
    fs::write(&driver, script).unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
    let run = [sample.ws.display().to_string(), sample.cas.display().to_string(), driver.display().to_string(), sample.builder.to_string(), sample.all_features.to_string()];
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["indexer::tests::unfinished_tests::a_run_to_be_stopped", "--exact"])
        .env(RUN, run.join("\n"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !reached.exists() {
        assert!(started.elapsed() < Duration::from_secs(120) && child.try_wait().unwrap().is_none(), "the run did not come to `{name}`");
        std::thread::sleep(Duration::from_millis(5));
    }
    // The crates before it write their records.
    std::thread::sleep(Duration::from_millis(100));
    // With all that it started. The `kill` of the shell takes a group in the same way on Linux and macOS.
    assert!(Command::new("sh").args(["-c", &format!("kill -s KILL -- -{}", child.id())]).status().unwrap().success());
    child.wait().unwrap();
    Unfinished::of(&sample.variant().unwrap())
}

/// The library `mid`, with a variable that holds what `low` returns.
const MID: &str = "#[cfg(feature = \"more\")]\npub mod more;\npub fn middle() {\n    let _value = base::low();\n}\n";

fn samples(test: impl Fn(Sample) + Sync) {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_unfinished");
    with_each_builder(|builder| {
        let sample = Sample::behind_features(&dir, &driver, builder);
        assert!(sample.save(&[("mid/src/lib.rs", MID)]));
        test(sample);
    });
}

const TYPES: [&str; 3] = ["u8", "u16", "u32"];

/// `low` on another line and with another interface, so that all that uses it is compiled again.
fn low(number: usize) -> String {
    format!("{}pub fn low() -> {} {{\n    1\n}}\n", "// Moved.\n".repeat(number + 1), TYPES[number])
}

/// Each target is in the index as it is, and `mid` was compiled against `low` as it is.
fn check(sample: &Sample, number: usize, case: &str) {
    sample.check(case);
    let index = WorkspaceIndex::open(sample.variant().unwrap()).unwrap();
    let value = index.hover_at(&sample.ws.join("mid/src/lib.rs").display().to_string(), 4, 9).unwrap();
    assert_eq!(value.inferred_type, Some(TYPES[number]), "with {}, {case}", sample.builder);
}

#[test]
fn a_run_of_the_builder_that_was_stopped_is_completed() {
    samples(|sample| {
        for (number, name) in ["base", "mid", "app"].into_iter().enumerate() {
            // Only the builder compiles a new target.
            let new = (format!("base/tests/more{number}.rs"), "#[test]\nfn more() {\n    base::low();\n}\n");
            let left = stop(&sample, &[("base/src/lib.rs", &low(number)), (&new.0, new.1)], name);
            assert!(left.is_some_and(|left| left.by_builder), "{name}");
            // The next run is for another crate.
            assert!(sample.save(&[("app/tests/plain.rs", &format!("// {number}\n{PLAIN}"))]), "{name}");
            check(&sample, number, &format!("a run of the builder that was stopped at `{name}`"));
            assert!(Unfinished::of(&sample.variant().unwrap()).is_none() && !sample.save(&[]), "{name}");
        }
    });
}

#[test]
fn a_run_of_the_fast_path_that_was_stopped_is_completed() {
    samples(|sample| {
        for (number, name) in ["mid", "app"].into_iter().enumerate() {
            let left = stop(&sample, &[("base/src/lib.rs", &low(number))], name).unwrap();
            assert!(!left.by_builder && left.units.len() > 3, "{name}: {left:?}");
            assert!(!sample.save(&[]), "{name}");
            check(&sample, number, &format!("a run that was stopped at `{name}`"));
        }
    });
}

/// Gives `base` the time of a file that was moved there: Cargo finds nothing changed.
fn make_old(sample: &Sample) {
    let file = fs::File::options().append(true).open(sample.ws.join("base/src/lib.rs")).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(24 * 60 * 60)).unwrap();
}

#[test]
fn the_builder_compiles_what_the_fast_path_left_half_done() {
    samples(|sample| {
        stop(&sample, &[("base/src/lib.rs", &low(1))], "mid").unwrap();
        make_old(&sample);
        // Only the builder compiles a new target.
        assert!(sample.save(&[("app/tests/more.rs", "#[test]\nfn more() {\n    app::upper();\n}\n")]));
        check(&sample, 1, "a run of the fast path that was stopped, and one of the builder");
    });
}

/// The index of another configuration is made from the one before, but not from what a run left half done in it.
#[test]
fn another_configuration_takes_nothing_that_is_half_done() {
    samples(|mut sample| {
        stop(&sample, &[("base/src/lib.rs", &low(1))], "mid").unwrap();
        make_old(&sample);
        sample.all_features = true;
        sample.save(&[]);
        sample.hidden = &[];
        check(&sample, 1, "after a run that was stopped, with all features");
        (sample.all_features, sample.hidden) = (false, &["mid/src/more.rs"]);
        sample.save(&[]);
        check(&sample, 1, "back in the configuration of the run that was stopped");
        assert!(!sample.save(&[("base/src/lib.rs", &low(2))]));
        check(&sample, 2, "after a save");
    });
}
