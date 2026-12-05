/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Tests of `index_progress`.

use super::*;

fn messages(out: &[u8]) -> Vec<serde_json::Value> {
    let text = String::from_utf8_lossy(out);
    text.split("Content-Length:").filter_map(|m| m.find('{').map(|i| serde_json::from_str(m[i..].trim()).unwrap())).collect()
}

#[test]
fn test_indexing_shows_in_the_status_bar_until_it_ends() {
    let mut p = IndexProgress::default();
    let n = std::cell::Cell::new(0);
    let next = || {
        n.set(n.get() + 1);
        format!("r{}", n.get())
    };
    let mut out = Vec::new();
    p.sync(&mut out, vec![], vec![], next, |_| None, |_| None).unwrap();
    assert!(out.is_empty(), "nothing runs");

    p.sync(&mut out, vec![PathBuf::from("/w/hl-order-book-server")], vec![], next, |_| None, |_| None).unwrap();
    p.sync(&mut out, vec![PathBuf::from("/w/hl-order-book-server")], vec![], next, |_| None, |_| None).unwrap();
    p.sync(&mut out, vec![PathBuf::from("/w/BTCR"), PathBuf::from("/w/hl-order-book-server")], vec![], next, |_| None, |_| None).unwrap();
    p.sync(&mut out, vec![], vec![], next, |_| None, |_| None).unwrap();
    let m = messages(&out);
    assert_eq!(m.len(), 4, "{m:?}");
    assert_eq!(m[0]["method"], "window/workDoneProgress/create");
    let token = m[0]["params"]["token"].clone();
    assert_eq!((m[1]["params"]["token"].clone(), m[1]["params"]["value"]["kind"].as_str()), (token.clone(), Some("begin")));
    assert_eq!(m[1]["params"]["value"]["title"], "Indexing");
    assert_eq!(m[1]["params"]["value"]["message"], "hl-order-book-server");
    assert_eq!(m[2]["params"]["value"]["message"], "BTCR, hl-order-book-server", "a second root while the first runs");
    assert_eq!((m[3]["params"]["token"].clone(), m[3]["params"]["value"]["kind"].as_str()), (token, Some("end")));

    p.sync(&mut out, vec![PathBuf::from("/w/BTCR")], vec![], next, |_| None, |_| None).unwrap();
    let m = messages(&out);
    assert_eq!(m[4]["method"], "window/workDoneProgress/create", "a later run shows again");
    assert_ne!(m[4]["params"]["token"], m[0]["params"]["token"]);
}

/// prod-code (m=19837): `end` came the same after a failed run; it names the roots that failed.
#[test]
fn test_the_end_names_the_roots_whose_run_failed() {
    let mut p = IndexProgress::default();
    let next = || "r".to_string();
    let mut out = Vec::new();
    let failed = |r: &Path| (r == Path::new("/w/b")).then(|| "ridx index failed: error: no driver\nmore".to_string());
    p.sync(&mut out, vec![PathBuf::from("/w/a"), PathBuf::from("/w/b")], vec![], next, failed, |_| None).unwrap();
    p.sync(&mut out, vec![PathBuf::from("/w/a")], vec![], next, failed, |_| None).unwrap();
    p.sync(&mut out, vec![], vec![], next, failed, |_| None).unwrap();
    let end = messages(&out).pop().unwrap();
    assert_eq!(end["params"]["value"]["kind"], "end");
    assert_eq!(end["params"]["value"]["message"], "Indexing failed: b: ridx index failed: error: no driver", "a root that ended earlier counts too");

    p.sync(&mut out, vec![PathBuf::from("/w/a")], vec![], next, |_| None, |_| None).unwrap();
    p.sync(&mut out, vec![], vec![], next, |_| None, |_| None).unwrap();
    assert!(messages(&out).pop().unwrap()["params"]["value"].get("message").is_none(), "a run that succeeded ends plainly");
}

/// Review of b3d0d293: a run of B starting and failing between two looks at `running` never showed in it, and the
/// end under A's token said nothing; with nothing running, the failure did not show at all.
#[test]
fn test_a_run_failing_between_two_looks_counts() {
    let mut p = IndexProgress::default();
    let next = || "r".to_string();
    let failed = |r: &Path| (r == Path::new("/w/b")).then(|| "no driver".to_string());
    let mut out = Vec::new();
    p.sync(&mut out, vec![PathBuf::from("/w/a")], vec![], next, failed, |_| None).unwrap();
    p.sync(&mut out, vec![PathBuf::from("/w/a")], vec![PathBuf::from("/w/b")], next, failed, |_| None).unwrap();
    p.sync(&mut out, vec![], vec![PathBuf::from("/w/a")], next, failed, |_| None).unwrap();
    assert_eq!(messages(&out).pop().unwrap()["params"]["value"]["message"], "Indexing failed: b: no driver");

    let mut out = Vec::new();
    p.sync(&mut out, vec![], vec![PathBuf::from("/w/b")], next, failed, |_| None).unwrap();
    let m = messages(&out);
    let kinds: Vec<_> = m.iter().filter_map(|m| m["params"]["value"]["kind"].as_str()).collect();
    assert_eq!(kinds, ["begin", "end"], "nothing was running: begun and ended at once: {m:?}");
    assert_eq!(m.last().unwrap()["params"]["value"]["message"], "Indexing failed: b: no driver");

    let mut out = Vec::new();
    p.sync(&mut out, vec![], vec![PathBuf::from("/w/a")], next, failed, |_| None).unwrap();
    assert!(out.is_empty(), "a run that succeeded unseen shows nothing");
    p.sync(&mut out, vec![PathBuf::from("/w/c")], vec![], next, |r: &Path| (r == Path::new("/w/a")).then(|| "later".to_string()), |_| None).unwrap();
    p.sync(&mut out, vec![], vec![PathBuf::from("/w/c")], next, |r: &Path| (r == Path::new("/w/a")).then(|| "later".to_string()), |_| None).unwrap();
    assert!(messages(&out).pop().unwrap()["params"]["value"].get("message").is_none(), "a run outside the progress is not in its end");
}

/// In Zed the first index of a large workspace said "Indexing" for minutes: each root shows the units its check
/// built, and the progress the percentage of all.
#[test]
fn test_the_progress_says_how_far_the_check_is() {
    let mut p = IndexProgress { look_every: Duration::ZERO, ..IndexProgress::default() };
    let (a, b) = (PathBuf::from("/w/a"), PathBuf::from("/w/b"));
    let (of_a, of_b) = (std::cell::Cell::new(None), std::cell::Cell::new(None));
    let building = std::cell::Cell::new("");
    let built = |r: &Path| {
        let (done, all) = if r == Path::new("/w/a") { of_a.get()? } else { of_b.get()? };
        Some(Built { done, all, building: if r == Path::new("/w/a") { building.get().to_string() } else { String::new() } })
    };
    let next = || "r".to_string();
    let mut out = Vec::new();
    let mut step = |running: Vec<PathBuf>| {
        p.sync(&mut out, running, vec![], next, |_| None, built).unwrap();
        let value = messages(&out).pop().unwrap()["params"]["value"].clone();
        (value["message"].as_str().map(str::to_string), value["percentage"].as_u64())
    };
    assert_eq!(step(vec![a.clone()]), (Some("a".into()), None), "nothing built yet: no percentage");
    of_a.set(Some((18, 22)));
    assert_eq!(step(vec![a.clone()]), (Some("a 18/22".into()), Some(81)));
    building.set("serde_derive, serde");
    assert_eq!(step(vec![a.clone()]), (Some("a 18/22 (serde_derive, serde)".into()), Some(81)), "what it builds now");
    building.set("");
    assert_eq!(step(vec![a.clone(), b.clone()]), (Some("a 18/22, b".into()), Some(81)), "b counts once it builds");
    of_b.set(Some((2, 8)));
    assert_eq!(step(vec![a.clone(), b.clone()]), (Some("a 18/22, b 2/8".into()), Some(66)), "20 of 30 units");
    assert_eq!(step(vec![b.clone()]), (Some("b 2/8".into()), Some(25)));
    of_b.set(None);
    assert_eq!(step(vec![b.clone()]), (Some("b".into()), Some(0)), "the next run of b starts over");
    assert_eq!(step(vec![]), (None, None), "the end");
    let sent = messages(&out).len();
    p.sync(&mut out, vec![b.clone()], vec![], next, |_| None, built).unwrap();
    assert_eq!(messages(&out)[sent + 1]["params"]["value"].get("percentage"), None, "a later progress has none of the last one");
}

/// Counts read from a log can be anything up to `u64::MAX`: their sum and percentage overflow nothing.
#[test]
fn test_counts_out_of_range_give_a_percentage() {
    let mut p = IndexProgress { look_every: Duration::ZERO, ..IndexProgress::default() };
    let built = |_: &Path| Some(Built { done: u64::MAX - 1, all: u64::MAX, building: String::new() });
    let mut out = Vec::new();
    p.sync(&mut out, vec![PathBuf::from("/w/a"), PathBuf::from("/w/b")], vec![], || "r".to_string(), |_| None, built).unwrap();
    let percentage = messages(&out).pop().unwrap()["params"]["value"]["percentage"].as_u64();
    assert!(percentage.is_some_and(|p| p <= 100), "{percentage:?}");
}

/// The server's loop turns every 20 ms; a log is read again only after `look_every`.
#[test]
fn test_the_log_is_read_now_and_then() {
    let mut p = IndexProgress::default();
    let reads = std::cell::Cell::new(0);
    let built = |_: &Path| {
        reads.set(reads.get() + 1);
        Some(Built { done: 1, all: 2, building: String::new() })
    };
    let mut out = Vec::new();
    for _ in 0..5 {
        p.sync(&mut out, vec![PathBuf::from("/w/a")], vec![], || "r".to_string(), |_| None, built).unwrap();
    }
    assert_eq!(reads.get(), 1);
    p.look_every = Duration::ZERO;
    p.sync(&mut out, vec![PathBuf::from("/w/a")], vec![], || "r".to_string(), |_| None, built).unwrap();
    assert_eq!(reads.get(), 2);
}

/// Cargo 1.97.1's output into a file with `CARGO_TERM_PROGRESS_WHEN=always`.
#[test]
fn test_the_counts_are_those_of_the_last_whole_line() {
    let cargo = concat!(
        "    Updating crates.io index\n",
        " Downloading 2 crates, remaining bytes: 351.2KiB                                                  \r",
        "  Downloaded regex v1.13.2\n",
        "   Compiling serde v1.0.228\n",
        "    Building [=====================>     ] 18/22: serde_derive                                    \r",
        "    Building [======================>    ] 19/22: serde                                           \r",
    );
    let built = |done, all, building: &str| Some(Built { done, all, building: building.to_string() });
    assert_eq!(last_count(cargo), built(19, 22, "serde"));
    assert_eq!(last_count(&format!("{cargo}    Building [=======================>   ] 2")), built(19, 22, "serde"), "a line being written");
    assert_eq!(last_count(&format!("{cargo}    Building [=======================>   ] 20/22: p(te")), built(19, 22, "serde"), "its names being written");
    let done = format!("{cargo}    Building [========================>  ] 21/22: p(test), p       \r    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.09s\n");
    assert_eq!(last_count(&done), built(21, 22, "p(test), p"));
    assert_eq!(last_count("\x1b[1m\x1b[36m    Building\x1b[0m [=>        ] 3/40: libc        \r"), built(3, 40, "libc"), "coloured");
    assert_eq!(last_count("    Building [=>        ] 3/40           \r"), built(3, 40, ""), "nothing named");
    assert_eq!(last_count(" Downloading 2 crates\r   Compiling a v0.1.0\n"), None);
    // Review of 9d5cc74c: each `Building` searched to the line's end, about 4·10⁹ steps here before; now one pass.
    let noisy = format!("    Building [=>        ] 3/40: libc        \r{}", "Building ".repeat(100_000));
    assert_eq!(last_count(&noisy), built(3, 40, "libc"), "a long line holding many");
    let long = format!("    Building [=>        ] 3/40: {}\r", "crate, ".repeat(10_000));
    assert_eq!(last_count(&long).map(|b| b.building.chars().count()), Some(BUILDING_CHARS), "names cut short");
}

#[test]
fn test_the_counts_come_from_the_end_of_the_log() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(units_built(dir.path()), None, "no run yet");
    let log = dir.path().join(crate::lsp::reindex_log::REINDEX_LOG);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let warnings = "warning: unused variable: `x`\n".repeat(4000);
    std::fs::write(&log, format!("    Building [=>    ] 1/9: a   \r{warnings}    Building [===>  ] 7/9: b   \r   Compiling c v0.1.0\n")).unwrap();
    assert!(std::fs::metadata(&log).unwrap().len() > LOG_TAIL);
    assert_eq!(units_built(dir.path()).map(|b| (b.done, b.all)), Some((7, 9)), "from the tail");
    std::fs::write(&log, format!("    Building [=>    ] 1/9: a   \r{warnings}{warnings}")).unwrap();
    assert_eq!(units_built(dir.path()).map(|b| (b.done, b.all)), Some((1, 9)), "warnings past the tail since the last line");
    let flood = warnings.repeat((LOG_SCAN / warnings.len() as u64 + 1) as usize);
    std::fs::write(&log, format!("    Building [=>    ] 1/9: a   \r{flood}")).unwrap();
    assert_eq!(units_built(dir.path()), None, "a line further back than LOG_SCAN is not looked for");
}

/// The contract with Cargo: run as `reindex_log::index_command` has it run, it writes the counts into the log. A build
/// script sleeping holds the check past Cargo's first half second, before which it shows no progress.
#[test]
fn test_cargo_run_as_the_index_runs_writes_its_counts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("slow");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"slow\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    std::fs::write(root.join("build.rs"), "fn main() { std::thread::sleep(std::time::Duration::from_millis(1500)); }\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    let log = root.join(crate::lsp::reindex_log::REINDEX_LOG);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let index = crate::lsp::reindex_log::index_command(Path::new("ridx"), &root);
    let mut cargo = std::process::Command::new("cargo");
    for (k, v) in index.get_envs() {
        if let Some(v) = v {
            cargo.env(k, v);
        }
    }
    let status = cargo
        .args(["check", "--offline"])
        .env("CARGO_TARGET_DIR", root.join("target"))
        .current_dir(&root)
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .status()
        .unwrap();
    assert!(status.success(), "{}", std::fs::read_to_string(&log).unwrap_or_default());
    let counts = units_built(&root);
    let shown = counts.as_ref().is_some_and(|b| b.all >= 2 && b.building.contains("slow"));
    assert!(shown, "the build script running: {counts:?}: {:?}", std::fs::read_to_string(&log).unwrap_or_default());
}
