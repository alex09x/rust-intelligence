/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the build script of a dependency wrote is copied beside the index, which names the copies (issue #197).

use super::*;

/// The dependency `dep`, whose code is what its build script wrote to the file `made`.
struct Dep {
    dir: PathBuf,
    made: PathBuf,
}

impl Dep {
    fn new(name: &str, made: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ridx_driver_generated_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dep = Self { made: dir.join("build/out").join(made), dir };
        [dep.package().as_path(), dep.made.parent().unwrap()].into_iter().for_each(|dir| fs::create_dir_all(dir).unwrap());
        fs::write(&dep.made, "pub fn made() -> u32 {\n    7\n}\n").unwrap();
        fs::write(dep.package().join("lib.rs"), format!("include!({:?});\n", dep.made)).unwrap();
        dep
    }

    fn package(&self) -> PathBuf {
        self.dir.join(".cargo/registry/src/dep-1.0.0")
    }

    /// The indexes in the cache after a compile for a workspace, and how many records that has.
    fn compile(&self, workspace: &str) -> (Vec<PathBuf>, usize) {
        let sysroot = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
        let (source, library, sysroot) = (self.package().join("lib.rs"), self.dir.join("libdep.rmeta"), String::from_utf8_lossy(&sysroot.stdout).trim().to_string());
        let args = ["rustc", source.to_str().unwrap(), "--crate-name", "dep", "--crate-type", "lib", "--emit=metadata", "-o", library.to_str().unwrap(), "--sysroot", &sysroot];
        let mut env = DriverEnv::for_test(self.dir.join(workspace));
        (env.cache_dir, env.manifest_dir, env.build_out_dir) = (self.dir.join("cache"), Some(self.package()), Some(self.made.parent().unwrap().to_path_buf()));
        run_driver_with_env(args.map(str::to_string).to_vec(), env).unwrap();
        (files_with(&self.dir.join("cache/objects"), "ridx"), files_with(&self.dir.join(workspace), "json").len())
    }
}

impl Drop for Dep {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn files_with(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let is_one = |path: &Path| path.extension().is_some_and(|e| e == extension);
    let entries = fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
    entries.flat_map(|path| if path.is_dir() { files_with(&path, extension) } else { vec![path] }).filter(|path| is_one(path)).collect()
}

#[test]
fn a_dependency_has_no_index_when_its_generated_files_cannot_be_copied() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let dep = Dep::new("copies", "made.rs");
    let (indexes, records) = dep.compile("first");
    let [index] = &indexes[..] else { panic!("{indexes:?}") };
    let copies = index.with_extension("out");
    let reader = ridx_format::IndexReader::open(index).unwrap();
    let files: Vec<&str> = (0..reader.files_count()).map(|file| reader.get_file(file)).collect();
    assert!(files.iter().any(|file| Path::new(file) == copies.join("made.rs")) && copies.join("made.rs").is_file(), "{files:?}");
    assert!(records > 0);
    drop(reader);

    // Something else is where the copies go.
    fs::remove_file(index).unwrap();
    fs::remove_dir_all(&copies).unwrap();
    fs::write(&copies, "").unwrap();
    assert_eq!(dep.compile("second"), (Vec::new(), 0));
    fs::remove_file(&copies).unwrap();
    assert_eq!(dep.compile("second"), (indexes, records), "the next compile makes it");
}

/// The files that a linker takes do not count, but for one that the compiler read.
#[test]
fn a_generated_file_that_the_compiler_read_counts_whatever_it_is_called() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let dep = Dep::new("read", "made.lib");
    let linked = dep.made.with_file_name("linked.o");
    fs::write(&linked, "one").unwrap();
    let (first, _) = dep.compile("first");
    fs::write(&linked, "two").unwrap();
    assert_eq!(dep.compile("second").0, first);
    fs::write(&dep.made, "pub fn made() -> u64 {\n    7\n}\n").unwrap();
    assert_eq!((first.len(), dep.compile("third").0.len()), (1, 2));
}
