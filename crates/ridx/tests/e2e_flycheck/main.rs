/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Timing-sensitive and environment-mutating flycheck integration tests.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

/// Held by each test that runs Cargo.
static CARGO: Mutex<()> = Mutex::new(());

/// Has the server run another program for Cargo, until this goes.
pub struct CargoAt {
    _held: MutexGuard<'static, ()>,
}

impl CargoAt {
    pub fn new(program: &Path) -> Self {
        let held = own_cargo();
        std::env::set_var("RIDX_CARGO", program);
        Self { _held: held }
    }
}

impl Drop for CargoAt {
    fn drop(&mut self) {
        std::env::remove_var("RIDX_CARGO");
    }
}

/// For a test with the Cargo of the machine.
pub fn own_cargo() -> MutexGuard<'static, ()> {
    CARGO.lock().unwrap_or_else(|e| e.into_inner())
}

mod ntm_flycheck_all_roots;
mod ntm_flycheck_changed_file;
mod ntm_flycheck_nonblocking;
mod ntm_flycheck_saturation;
mod ntm_flycheck_targets;
