/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs;
use std::time::Duration;

use crate::PATH_MUTEX;

const B: &str = "pub trait Shape {
    fn area(&self) -> u32;
}

pub enum Kind {
    One(u32),
    Two { side: u32 },
}

pub struct Holder<T> {
    pub item: T,
}

impl<T: Shape> Holder<T> {
    pub fn new(item: T) -> Self {
        Holder { item }
    }
    pub fn area(&self) -> u32 {
        self.item.area()
    }
}

pub struct Square(pub u32);

impl Square {
    pub fn new(side: u32) -> Self {
        Square(side)
    }
}

impl Shape for Square {
    fn area(&self) -> u32 {
        self.0 * self.0
    }
}

pub fn both() {
    let unused = 1;
}
";

const A: &str = "use crate::b::{Holder, Kind, Square};

pub fn run() {
    let holder = Holder::new(Square::new(2));
    for kind in [Kind::One(holder.area()), Kind::Two { side: 3 }] {
        match kind {
            Kind::One(n) => println!(\"{n}\"),
            Kind::Two { side } => println!(\"{side}\"),
        }
    }
    crate::b::both();
}
";

/// Issue #17: `src/b.rs` is a module of two binaries, and only `app` uses it; `cargo check` reports its `dead_code`
/// under `bin "other"`. The diagnostics of `b.rs` say so; a warning both binaries report (an unused variable) names
/// none.
#[test]
fn test_a_warning_of_one_binary_names_it() {
    let _path_lock = PATH_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    use ridx::lsp::presentation::flycheck::FlycheckState;
    use std::sync::{Arc, Mutex};

    let tmp = std::env::temp_dir().join(format!("test_flycheck_targets_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let root = tmp.join("twobin");
    fs::create_dir_all(root.join("src")).unwrap();
    let manifest = "[package]\nname = \"twobin\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"other\"\npath = \"src/other.rs\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.rs\"\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(root.join("src/main.rs"), "mod a;\nmod b;\n\nfn main() {\n    a::run();\n}\n").unwrap();
    fs::write(root.join("src/other.rs"), "mod b;\n\nfn main() {}\n").unwrap();
    fs::write(root.join("src/a.rs"), A).unwrap();
    fs::write(root.join("src/b.rs"), B).unwrap();

    let state = FlycheckState::new();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let cap = Arc::clone(&captured);
    state.set_notifier(move |_gen, notif| cap.lock().unwrap().push(notif));
    state.trigger_checks(vec![root.clone()]);

    let b_messages = || -> Option<Vec<String>> {
        let notifs = captured.lock().unwrap();
        let of_b = notifs.iter().rev().find(|n| n["params"]["uri"].as_str().is_some_and(|u| u.ends_with("/src/b.rs")))?;
        Some(of_b["params"]["diagnostics"].as_array()?.iter().filter_map(|d| d["message"].as_str()).map(|m| m.lines().next().unwrap_or_default().to_string()).collect())
    };
    let start = std::time::Instant::now();
    let messages = loop {
        if let Some(m) = b_messages() {
            break m;
        }
        assert!(start.elapsed() < Duration::from_secs(120), "b.rs diagnostics: {:?}", *captured.lock().unwrap());
        std::thread::sleep(Duration::from_millis(50));
    };
    state.shutdown();
    let _ = fs::remove_dir_all(&tmp);

    let dead: Vec<&String> = messages.iter().filter(|m| m.contains("never")).collect();
    assert!(dead.len() >= 5, "{messages:?}");
    assert!(dead.iter().all(|m| m.ends_with("(in bin `other`)")), "{messages:?}");
    let unused = messages.iter().find(|m| m.starts_with("unused variable")).expect("the unused variable of both binaries");
    assert!(!unused.contains("(in "), "{messages:?}");
}
