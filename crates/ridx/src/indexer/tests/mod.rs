/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Unit tests for indexer submodules.

use std::fs;
use std::path::PathBuf;

pub(crate) static INDEXER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn lock_indexer_test() -> std::sync::MutexGuard<'static, ()> {
    INDEXER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[must_use]
pub(crate) struct EnvGuard {
    key: &'static str,
    original: Option<std::ffi::OsString>,
}

impl EnvGuard {
    pub(crate) fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let original = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, original }
    }

    pub(crate) fn remove(key: &'static str) -> Self {
        let original = std::env::var_os(key);
        std::env::remove_var(key);
        Self { key, original }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        if let Some(ref val) = self.original {
            std::env::set_var(self.key, val);
        } else {
            std::env::remove_var(self.key);
        }
    }
}

#[must_use]
pub(crate) struct CwdGuard {
    original: PathBuf,
}

impl CwdGuard {
    pub(crate) fn change(new_dir: impl AsRef<std::path::Path>) -> std::io::Result<Self> {
        let original = std::env::current_dir()?;
        std::env::set_current_dir(new_dir)?;
        Ok(Self { original })
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.original);
    }
}

/// Writes the script `text` at `path`, for a test to run. A process of its own does it: with the file open here, one that
/// another test starts now would have it open too, and running it would say "Text file busy".
pub(crate) fn write_script(path: &std::path::Path, text: &str) {
    if cfg!(windows) {
        return fs::write(path, text).unwrap();
    }
    let mut sh = std::process::Command::new("/bin/sh");
    let mut sh = sh.args(["-c", "/bin/cat > \"$0\" && /bin/chmod 755 \"$0\""]).arg(path).stdin(std::process::Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(&mut sh.stdin.take().unwrap(), text.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

/// Whether tests can index with `builder` here.
pub(crate) fn is_installed(builder: super::IndexBuilder) -> bool {
    std::process::Command::new(builder.as_str()).arg("--version").output().is_ok()
}

pub(crate) struct TestDir(pub PathBuf);
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn new_test_dir(prefix: &str) -> TestDir {
    static CNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = CNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), id));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    TestDir(path)
}

mod after_rename_tests;
mod alias_name_tests;
mod asked_workspace;
pub mod builder_tests;
mod caller_value_tests;
pub mod cargo_tests;
mod certain_names_tests;
mod certain_uses_tests;
pub mod changed_on_disk_tests;
pub mod changed_types_tests;
pub mod check_coverage_tests;
pub mod completion_import_tests;
pub mod completion_scope_tests;
pub mod configuration_tests;
mod configurations_tests;
pub mod crate_and_module_tests;
pub mod crate_root_tests;
mod derived_calls_tests;
pub mod desugared_ref_tests;
pub mod direct_tests;
pub mod doc_link_tests;
pub mod driver_tests;
pub mod edge_tests;
mod edited_declaration_tests;
mod edited_name_tests;
mod edited_questions_tests;
pub mod edited_text_tests;
pub mod error_tests;
pub mod explicit_type_tests;
pub mod extra_library_tests;
pub mod extract_variable_tests;
pub mod failed_build_tests;
pub mod feature_invalidation_tests;
pub mod feature_seed_own_sources_tests;
pub mod feature_seed_targets_tests;
pub mod feature_seed_unindexed_tests;
pub mod format_name_tests;
mod gated_dependency_tests;
pub mod gated_tests;
mod gone_files_tests;
mod hierarchy_identity_tests;
mod impl_choice_tests;
pub mod inlay_shift_tests;
mod inlined_macro_tests;
pub mod item_edit_tests;
pub mod kept_settings_tests;
mod last_good_tests;
mod left_out_changes_tests;
mod library_file_tests;
pub mod library_symbol_tests;
pub mod lost_cache_tests;
pub mod lost_libraries_tests;
pub mod lsp_server;
pub mod macro_call_tests;
mod macro_sources;
mod macro_variant_tests;
mod matched_names_tests;
pub mod missing_name_tests;
pub mod mitts_index_tests;
mod module_files_tests;
mod module_uses_tests;
mod moved_item_tests;
mod names_by_macros_tests;
mod names_for_two_tests;
mod names_in_macro_code_tests;
mod names_in_macro_inputs_tests;
mod names_in_macros_tests;
mod names_in_quoted_impls_tests;
mod names_in_settings_tests;
mod names_in_strings_tests;
mod names_of_others_tests;
mod new_file_tests;
mod new_item_tests;
mod new_program_navigation_tests;
mod newer_code_tests;
mod not_indexed_tests;
pub mod open_files_tests;
pub mod open_project;
pub mod path_answers_tests;
pub mod path_members_tests;
mod path_module_tests;
pub mod pipeline_tests;
mod possible_uses_tests;
mod quote_binding_tests;
pub mod raw_name_edit_tests;
pub mod raw_name_tests;
mod rename_place_tests;
pub mod rename_tests;
pub mod required_features_tests;
pub mod root_names_tests;
pub mod sample;
mod saved_files_tests;
pub mod seed_replace_tests;
mod seen_macro_tests;
pub mod session_cache_tests;
pub mod session_library_tests;
pub mod shard_tests;
mod shared_files_tests;
mod shared_module_tests;
mod shared_names_tests;
mod shared_text_tests;
pub mod snapshot_tests;
pub mod std_name_tests;
mod taken_tests;
mod through_crates_tests;
mod twins_tests;
mod two_traits_tests;
mod two_worktrees_tests;
#[cfg(unix)]
pub mod unfinished_tests;
pub mod unit_env_tests;
pub mod unit_key_tests;
mod unread_crates_tests;
pub mod unsaved_text_tests;
mod unused_macro_tests;
mod uses_left_out_tests;
pub mod variant_lock_tests;
pub mod variant_tests;
pub mod without_index_tests;
