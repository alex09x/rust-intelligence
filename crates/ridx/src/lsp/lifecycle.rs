/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP server lifecycle state machine, capability advertisement, and shutdown handling.

use crate::lsp::editing::apply_registry::ApplyEditRegistry;
pub use crate::lsp::editing::apply_registry::PendingApplyState;
use crate::lsp::presentation::flycheck::FlycheckState;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerState {
    Uninitialized,
    Initialized,
    ShutDown,
}

pub struct LifecycleManager {
    state: ServerState,
    pub flycheck: Arc<FlycheckState>,
    pub reindex: crate::lsp::reindex::Reindexer,
    pub conv: crate::lsp::protocol::PositionConverter,
    pub(super) closed_files: crate::lsp::closed_files::ClosedFiles,
    pub(super) index_view: crate::lsp::index_view::IndexView,
    client_pull_diagnostics: bool,
    client_refresh_diagnostics: bool,
    client_resolve_code_action_edit: bool,
    client_watches_files: bool,
    pub client_work_done_progress: bool,
    /// The `workspace/*/refresh` requests the client supports, asked for when the index is reloaded.
    client_refresh_methods: Vec<&'static str>,
    ra_client_commands: crate::lsp::presentation::lens::RaClientCommands,
    refresh_counter: AtomicU64,
    /// The diagnostics refresh outstanding, so that a burst of reports asks the client once.
    pub diag_refresh: crate::lsp::diag_refresh::DiagRefresh,
    pub apply_registry: ApplyEditRegistry,
}

impl Default for LifecycleManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LifecycleManager {
    /// The places that the last answer about uses, implementations or callers left out as no text tells what is there.
    pub(crate) fn possible_places(&self) -> &serde_json::Value {
        self.index_view.possible_places()
    }

    pub fn new() -> Self {
        Self {
            state: ServerState::Uninitialized,
            flycheck: Arc::new(FlycheckState::new()),
            reindex: crate::lsp::reindex::Reindexer::new(),
            conv: crate::lsp::protocol::PositionConverter::new(),
            closed_files: Default::default(),
            index_view: Default::default(),
            client_pull_diagnostics: false,
            client_refresh_diagnostics: false,
            client_resolve_code_action_edit: false,
            client_watches_files: false,
            client_work_done_progress: false,
            client_refresh_methods: Vec::new(),
            ra_client_commands: Default::default(),
            refresh_counter: AtomicU64::new(0),
            diag_refresh: Default::default(),
            apply_registry: ApplyEditRegistry::new(),
        }
    }

    pub fn client_pull_diagnostics(&self) -> bool {
        self.client_pull_diagnostics
    }

    pub fn client_refresh_diagnostics(&self) -> bool {
        self.client_refresh_diagnostics
    }

    pub fn client_resolve_code_action_edit(&self) -> bool {
        self.client_resolve_code_action_edit
    }

    /// The client registers file watchers on request (`workspace.didChangeWatchedFiles.dynamicRegistration`).
    pub fn client_watches_files(&self) -> bool {
        self.client_watches_files
    }

    /// The commands of rust-analyzer's own that the client runs itself (`experimental.commands.commands`); lenses use those names.
    pub fn ra_client_commands(&self) -> crate::lsp::presentation::lens::RaClientCommands {
        self.ra_client_commands
    }

    /// The refresh requests to send once a reindex is picked up, one per kind the client supports.
    pub fn index_refresh_requests(&self) -> Vec<Value> {
        self.client_refresh_methods.iter().map(|m| serde_json::json!({ "jsonrpc": "2.0", "id": self.next_refresh_id(), "method": m, "params": null })).collect()
    }

    pub fn next_refresh_id(&self) -> String {
        let n = self.refresh_counter.fetch_add(1, Ordering::SeqCst) + 1;
        format!("ridx-refresh-{}", n)
    }

    pub fn get_next_apply_id(&self) -> Value {
        self.apply_registry.get_next_id()
    }

    pub fn register_pending_apply(&self, apply_req_id: Value, command_req_id: Option<Value>, total_count: usize, combined_edit: Value) {
        self.apply_registry.register_pending(apply_req_id, command_req_id, total_count, combined_edit);
    }

    pub fn handle_apply_edit_response(&self, msg: &Value) -> Option<(Option<Value>, Value)> {
        self.apply_registry.handle_response(msg)
    }

    pub fn state(&self) -> ServerState {
        self.state
    }

    pub fn is_initialized(&self) -> bool {
        self.state == ServerState::Initialized
    }

    pub fn is_shutdown(&self) -> bool {
        self.state == ServerState::ShutDown
    }

    pub fn handle_initialize(&mut self, msg: &Value) -> Result<(Value, Vec<PathBuf>), super::error::LspError> {
        if self.state != ServerState::Uninitialized {
            return Err(super::error::LspError::invalid_request("Server is already initialized"));
        }

        self.state = ServerState::Initialized;
        self.client_pull_diagnostics = msg["params"]["capabilities"]["textDocument"]["diagnostic"].is_object();
        self.client_refresh_diagnostics = msg["params"]["capabilities"]["workspace"]["diagnostics"]["refreshSupport"].as_bool().unwrap_or(false);
        self.client_resolve_code_action_edit = msg["params"]["capabilities"]["textDocument"]["codeAction"]["resolveSupport"]["properties"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("edit")));
        self.ra_client_commands = crate::lsp::presentation::lens::RaClientCommands::from_initialize(&msg["params"]);
        self.client_watches_files = msg["params"]["capabilities"]["workspace"]["didChangeWatchedFiles"]["dynamicRegistration"].as_bool().unwrap_or(false);
        self.client_work_done_progress = msg["params"]["capabilities"]["window"]["workDoneProgress"].as_bool().unwrap_or(false);
        self.client_refresh_methods = crate::lsp::reindex::refresh_methods(&msg["params"]["capabilities"]["workspace"]);
        crate::lsp::intelligence::owner_completion::item::set_label_details_support(&msg["params"]["capabilities"]);
        crate::lsp::intelligence::completion_call::set_client(&msg["params"]);
        crate::lsp::presentation::compiler_merge::set_client(&msg["params"]);
        crate::indexer::no_build::from_initialize(&msg["params"]);
        crate::indexer::low_memory::from_initialize(&msg["params"]);
        self.flycheck.set_client(&msg["params"]);

        let folders = msg["params"]["workspaceFolders"].as_array().into_iter().flatten();
        let mut folder_paths: Vec<PathBuf> = folders.filter_map(|folder| Some(super::protocol::uri_to_path(folder["uri"].as_str()?).into())).collect();

        if folder_paths.is_empty() {
            if let Some(root_uri) = msg["params"]["rootUri"].as_str() {
                let path = super::protocol::uri_to_path(root_uri);
                folder_paths.push(PathBuf::from(path));
            } else if let Some(root_path) = msg["params"]["rootPath"].as_str() {
                folder_paths.push(PathBuf::from(root_path));
            }
        }

        let rs_filter = json!([{ "pattern": { "glob": "**/*.rs" } }]);
        let file_operations = json!({
            "didCreate": { "filters": rs_filter },
            "willCreate": { "filters": rs_filter },
            "didRename": { "filters": rs_filter },
            "willRename": { "filters": rs_filter },
            "didDelete": { "filters": rs_filter },
            "willDelete": { "filters": rs_filter }
        });

        let mut caps = json!({
            "textDocumentSync": {
                "openClose": true,
                "change": 2, // Incremental
                "willSave": true,
                "willSaveWaitUntil": true,
                "save": { "includeText": false }
            },
            "definitionProvider": true,
            "declarationProvider": true,
            "typeDefinitionProvider": true,
            "implementationProvider": true,
            "referencesProvider": true,
            "documentHighlightProvider": true,
            "documentSymbolProvider": true,
            "workspaceSymbolProvider": { "resolveProvider": true },
            "hoverProvider": true,
            "completionProvider": {
                "triggerCharacters": [".", ":"],
                "resolveProvider": true
            },
            "signatureHelpProvider": {
                "triggerCharacters": ["(", ","]
            },
            "documentFormattingProvider": true,
            "documentRangeFormattingProvider": true,
            // No `documentOnTypeFormattingProvider`: its handler formats the whole file, and an editor applies that on
            // every `;` and `}` typed, reflowing the line being written (`a; b` split in two). rust-analyzer edits
            // nothing on them either.
            "renameProvider": { "prepareProvider": true },
            "linkedEditingRangeProvider": true,
            "callHierarchyProvider": true,
            "typeHierarchyProvider": true,
            "documentLinkProvider": { "resolveProvider": true },
            "documentColorProvider": true,
            "selectionRangeProvider": true,
            "foldingRangeProvider": true,
            "codeActionProvider": {
                "codeActionKinds": ["quickfix", "refactor", "source.organizeImports"],
                "resolveProvider": true
            },
            "codeLensProvider": { "resolveProvider": true },
            "executeCommandProvider": {
                "commands": [
                    "ridx.showReferences",
                    "ridx.applyEdits",
                    "ridx.resolveWorkspace"
                ]
            },
            "inlayHintProvider": { "resolveProvider": true },
            "inlineValueProvider": true,
            "monikerProvider": true,
            "workspace": {
                "workspaceFolders": {
                    "supported": true,
                    "changeNotifications": true
                },
                "fileOperations": file_operations
            }
        });

        caps["semanticTokensProvider"] = json!({
            "legend": {
                "tokenTypes": [
                    "namespace", "type", "class", "enum", "interface",
                    "struct", "typeParameter", "parameter", "variable",
                    "property", "enumMember", "function", "method",
                    "macro", "keyword", "comment", "string", "number",
                    "unresolvedReference", "generic"
                ],
                "tokenModifiers": ["declaration", "definition", "readonly", "static"]
            },
            "range": true,
            "full": { "delta": true }
        });

        caps["diagnosticProvider"] = json!({ "interFileDependencies": true, "workspaceDiagnostics": true });
        caps["experimental"] = super::fresh_loop::experimental_capabilities();

        let capabilities = json!({
            "capabilities": caps,
            "serverInfo": {
                "name": "ridx",
                "version": env!("CARGO_PKG_VERSION")
            }
        });

        Ok((capabilities, folder_paths))
    }

    pub fn handle_shutdown(&mut self) -> Result<Value, super::error::LspError> {
        if self.state == ServerState::ShutDown {
            return Err(super::error::LspError::invalid_request("Server is already shut down"));
        }
        self.state = ServerState::ShutDown;
        self.flycheck.shutdown();
        self.apply_registry.clear();
        super::hierarchy::clear_impl_table_cache();
        super::navigation::clear_live_db_cache();
        Ok(Value::Null)
    }

    pub fn handle_exit(&self) -> Result<(), std::io::Error> {
        if self.state == ServerState::ShutDown {
            Ok(())
        } else {
            Err(std::io::Error::other("exit notification received before shutdown"))
        }
    }

    pub fn check_lifecycle_and_cancel<W: std::io::Write>(
        &mut self,
        method: &str,
        id: &Option<Value>,
        cancelled_requests: &std::sync::Arc<std::sync::Mutex<std::collections::HashSet<Value>>>,
        writer: &mut W,
    ) -> Result<Option<bool>, std::io::Error> {
        if method == "exit" {
            return self.handle_exit().map(|_| Some(false)).map_err(|_| std::io::Error::other("exit notification received before shutdown"));
        }
        let req_id = match id {
            Some(r) => r,
            None => return Ok(None),
        };
        if self.is_shutdown() {
            super::protocol::send_response(writer, &json!({ "jsonrpc": "2.0", "id": req_id, "error": { "code": -32600, "message": "Server is shutting down" } }))?;
            return Ok(Some(true));
        }
        if !self.is_initialized() && method != "initialize" {
            super::protocol::send_response(writer, &json!({ "jsonrpc": "2.0", "id": req_id, "error": { "code": -32002, "message": "Server not initialized" } }))?;
            return Ok(Some(true));
        }
        if cancelled_requests.lock().unwrap().remove(req_id) {
            let _ = super::protocol::send_response(writer, &json!({ "jsonrpc": "2.0", "id": req_id, "error": { "code": -32800, "message": "Request cancelled" } }));
            return Ok(Some(true));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lifecycle_transitions() {
        let mut lm = LifecycleManager::new();
        assert_eq!(lm.state(), ServerState::Uninitialized);
        assert!(!lm.is_initialized());

        let init_msg = json!({
            "params": {
                "rootUri": "file:///workspace",
                "workspaceFolders": [
                    { "uri": "file:///workspace1" },
                    { "uri": "file:///workspace2" }
                ]
            }
        });

        let (res, folders) = lm.handle_initialize(&init_msg).unwrap();
        assert!(res["capabilities"]["definitionProvider"].as_bool().unwrap());
        assert_eq!(folders.len(), 2);
        assert_eq!(lm.state(), ServerState::Initialized);
        assert!(lm.is_initialized());

        // Initialize with rootUri when workspaceFolders is missing (lines 68-70)
        let mut lm_uri = LifecycleManager::new();
        let init_uri = json!({
            "params": {
                "rootUri": "file:///workspace_uri"
            }
        });
        let (_, folders_uri) = lm_uri.handle_initialize(&init_uri).unwrap();
        assert_eq!(folders_uri.len(), 1);

        // Initialize with rootPath when workspaceFolders and rootUri are missing (lines 71-73)
        let mut lm_path = LifecycleManager::new();
        let init_path = json!({
            "params": {
                "rootPath": "/workspace_path"
            }
        });
        let (_, folders_path) = lm_path.handle_initialize(&init_path).unwrap();
        assert_eq!(folders_path.len(), 1);

        // Repeated initialize is rejected
        let second_init = lm.handle_initialize(&init_msg);
        assert!(second_init.is_err());
        assert_eq!(second_init.unwrap_err().code, -32600);

        // Exit before shutdown errors
        assert!(lm.handle_exit().is_err());

        // Shutdown transitions to ShutDown
        let shut_res = lm.handle_shutdown().unwrap();
        assert!(shut_res.is_null());
        assert_eq!(lm.state(), ServerState::ShutDown);
        assert!(lm.is_shutdown());

        // Exit after shutdown succeeds
        assert!(lm.handle_exit().is_ok());
    }

    #[test]
    fn test_apply_edit_counter_and_pending_applies_per_instance() {
        let (lm1, lm2) = (LifecycleManager::new(), LifecycleManager::new());
        assert_eq!(lm1.get_next_apply_id(), json!(10000));
        assert_eq!(lm2.get_next_apply_id(), json!(10000));
        assert_eq!(lm1.get_next_apply_id(), json!(10001));
        assert_eq!(lm2.get_next_apply_id(), json!(10001));

        lm1.register_pending_apply(json!(10000), Some(json!(404)), 2, json!({"test": 1}));
        let ack = json!({ "id": 10000, "result": { "applied": true } });
        assert_eq!(lm2.handle_apply_edit_response(&ack), None);
        assert_eq!(lm1.handle_apply_edit_response(&ack), Some((Some(json!(404)), json!({ "applied": true, "count": 2, "edit": { "test": 1 } }))));
    }
}
