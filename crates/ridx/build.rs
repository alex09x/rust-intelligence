/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::process::Command;

fn main() {
    let commit = std::env::var("RIDX_BUILD_COMMIT").ok().unwrap_or_else(|| {
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .and_then(|out| {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if s.len() == 40 {
                        Some(s)
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "unknown".to_string())
    });

    let dirty = std::env::var("RIDX_BUILD_DIRTY").ok().map(|v| v == "true" || v == "1").unwrap_or_else(|| {
        Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=no"])
            .output()
            .ok()
            .map(|out| out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().is_empty())
            .unwrap_or(false)
    });

    println!("cargo:rustc-env=RIDX_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=RIDX_BUILD_DIRTY={dirty}");
    println!("cargo:rerun-if-env-changed=RIDX_BUILD_COMMIT");
    println!("cargo:rerun-if-env-changed=RIDX_BUILD_DIRTY");
    println!("cargo:rerun-if-env-changed=RUSTC");

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    // `rustc 1.100.0 (hash date)`. The name of the toolchain can be `stable`.
    if let Ok(out) = Command::new(&rustc).arg("--version").output() {
        if let Some(version) = String::from_utf8_lossy(&out.stdout).split(' ').nth(1) {
            println!("cargo:rustc-env=RIDX_BUILD_RUSTC_VERSION={}", version.trim());
        }
    }
    if let Ok(out) = Command::new(rustc).args(["--print", "sysroot"]).output() {
        if out.status.success() {
            let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let lib_dir = std::path::PathBuf::from(sysroot).join("lib");
            if lib_dir.is_dir() {
                println!("cargo:rustc-env=RIDX_BUILD_SYSROOT_LIB={}", lib_dir.display());
            }
        }
    }

    if let Ok(out) = Command::new("git").args(["rev-parse", "--git-dir"]).output() {
        if out.status.success() {
            let git_dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let p = std::path::Path::new(&git_dir);
            println!("cargo:rerun-if-changed={}", p.join("HEAD").display());
            println!("cargo:rerun-if-changed={}", p.join("index").display());
        }
    }

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| std::path::PathBuf::from("."));
    let ws_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap_or(&manifest_dir);
    println!("cargo:rerun-if-changed={}", ws_root.join("crates").display());
}
