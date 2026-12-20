/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Schedule large diagnostic compilations without substituting the project's rustc.
use ridx_format::large_unit;
use std::env;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

const ROOT: &str = "RIDX_CHECK_WRAPPER_ROOT";

// Defer to user wrappers. Includes may provide a wrapper indirectly.
fn custom_config(dir: &Path) -> bool {
    ["config", "config.toml"].iter().any(|file| match std::fs::read_to_string(dir.join(file)) {
        Ok(text) => text.lines().filter(|line| !line.trim_start().starts_with('#')).any(|line| line.contains("rustc") || line.contains("include")),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    })
}

pub(crate) fn configure(cmd: &mut Command, root: &Path) {
    if !large_unit::lock_path(root).is_file() {
        return;
    }
    let Ok(exe) = env::current_exe() else { return };
    if exe.file_stem().is_none_or(|s| s != "ridx") {
        return;
    }
    let home = env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| env::home_dir().map(|p| p.join(".cargo")));
    if ["RUSTC", "CARGO_BUILD_RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"]
        .iter()
        .any(|k| env::var_os(k).is_some())
        || root.ancestors().any(|p| custom_config(&p.join(".cargo")))
        || home.as_deref().is_some_and(custom_config)
    {
        return;
    }
    cmd.env("RUSTC_WRAPPER", exe).env(ROOT, root);
}

/// Cargo passes the actual compiler and its original arguments. Do not expand or
/// rewrite the response file, change toolchain, or run any index callbacks here.
pub fn run_if_wrapper() {
    let Some(root) = env::var_os(ROOT) else { return };
    let mut args = env::args_os().skip(1);
    let Some(compiler) = args.next() else { return };
    // A build script may itself call ridx. Only dispatch Cargo's rustc invocations.
    if Path::new(&compiler).file_stem().is_none_or(|s| s != "rustc") {
        return;
    }
    let args: Vec<_> = args.collect();
    let guard = match args.as_slice() {
        [arg] => arg.to_str().and_then(|s| s.strip_prefix('@')).and_then(|response| {
            let dir = env::var_os("CARGO_MANIFEST_DIR")?;
            large_unit::acquire(Path::new(&root), Path::new(&dir), Path::new(response))
        }),
        _ => None,
    };
    let mut cmd = Command::new(compiler);
    cmd.args(args).env_remove(ROOT).env_remove("RUSTC_WRAPPER");
    #[cfg(unix)]
    if guard.is_none() {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        eprintln!("ridx: cannot run project compiler: {err}");
        process::exit(1);
    }
    let status = cmd.status();
    drop(guard);
    match status {
        Ok(s) => process::exit(s.code().unwrap_or(1)),
        Err(err) => {
            eprintln!("ridx: cannot run project compiler: {err}");
            process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_existing_cargo_wrappers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(!custom_config(path));
        std::fs::write(path.join("config.toml"), "# rustc settings\n[build]\njobs=8\n").unwrap();
        assert!(!custom_config(path));
        for config in ["[build]\nrustc-wrapper='my-tool'", "include=['team.toml']", "build.rustc-workspace-wrapper='local'"] {
            std::fs::write(path.join("config"), config).unwrap();
            assert!(custom_config(path));
        }
    }
}
