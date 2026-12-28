/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The requests that are answered by way of the [`IndexView`].

use super::uses_left_out::Left;
use super::{IndexView, World};
use crate::lsp::editing::{handle_prepare_rename, handle_rename};
use crate::lsp::error::LspResult;
use crate::lsp::hierarchy::{
    handle_call_hierarchy_incoming_calls, handle_call_hierarchy_outgoing_calls, handle_prepare_call_hierarchy, handle_prepare_type_hierarchy, handle_type_hierarchy_subtypes,
    handle_type_hierarchy_supertypes,
};
use crate::lsp::intelligence::handle_signature_help;
use crate::lsp::navigation::{handle_document_highlight, handle_implementation, handle_references, handle_type_definition};
use crate::lsp::presentation::handle_code_lens_resolve_for_client;
use crate::lsp::protocol::uri_to_path;
use crate::lsp::symbols::handle_workspace_symbol;
use serde_json::Value;
use std::path::Path;

impl IndexView {
    /// The answer to `msg`, or `None` for a request that is answered without this view. `shows_references`: the client runs the command
    /// of a code lens itself.
    pub(in crate::lsp) fn answer(&mut self, msg: &Value, mut world: World<'_>, shows_references: bool) -> Option<LspResult<Value>> {
        Some(match msg["method"].as_str()? {
            "callHierarchy/incomingCalls" => self.calls(msg, world, true, &|msg, mr, ov, conv| Ok(handle_call_hierarchy_incoming_calls(msg, mr.item_ws(msg), ov, conv))),
            "callHierarchy/outgoingCalls" => self.calls(msg, world, false, &|msg, mr, ov, conv| Ok(handle_call_hierarchy_outgoing_calls(msg, mr.item_ws(msg), ov, conv))),
            "codeLens/resolve" => self.items(msg, world, &|msg, mr, ov, conv| {
                let uri = msg["params"]["data"]["uri"].as_str().or_else(|| msg["params"]["textDocument"]["uri"].as_str());
                let ws = uri.and_then(|uri| mr.find_workspace_for_path(Path::new(&uri_to_path(uri))));
                Ok(handle_code_lens_resolve_for_client(msg, ws, ov, conv, shows_references))
            }),
            "textDocument/documentHighlight" => self.all_uses(msg, world, &|msg, mr, ov, conv| Ok(handle_document_highlight(msg, mr.doc_ws(msg), ov, conv)), &mut Left::default()),
            "textDocument/implementation" => self.implementations(msg, world, &|msg, mr, ov, conv| Ok(handle_implementation(msg, mr.doc_ws(msg), ov, conv))),
            "textDocument/prepareCallHierarchy" => {
                if let Some(item) = self.program_item(msg, &mut world, true) {
                    Ok(item)
                } else {
                    self.item(msg, world, &|msg, mr, ov, conv| handle_prepare_call_hierarchy(msg, mr.doc_ws(msg), ov, conv))
                }
            }
            "textDocument/prepareRename" => self.prepare_rename(msg, world, &|msg, mr, ov, conv| handle_prepare_rename(msg, mr.doc_ws(msg), ov, conv)),
            "textDocument/prepareTypeHierarchy" => self.items(msg, world, &|msg, mr, ov, conv| handle_prepare_type_hierarchy(msg, mr.doc_ws(msg), ov, conv)),
            "textDocument/references" => {
                let target = self.program_item(msg, &mut world, false).and_then(|d| Some(super::about(msg, d["uri"].as_str()?, super::places::place(&d["range"]["start"])?)));
                let msg = target.as_ref().unwrap_or(msg);
                let there = World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv };
                let answer = self.all_uses(msg, there, &|msg, mr, ov, conv| Ok(handle_references(msg, mr.doc_ws(msg), ov, conv)), &mut Left::default());
                answer.and_then(|mut answer| {
                    self.add_program_links(msg, &mut world, &mut answer);
                    self.with_visibilities(msg, answer, world)
                })
            }
            "textDocument/rename" => self.rename(msg, world, &|msg, mr, ov, conv| handle_rename(msg, mr.doc_ws(msg), ov, conv)),
            "textDocument/signatureHelp" => self.now_or_indexed(msg, world, &|msg, mr, ov, conv| handle_signature_help(msg, mr.doc_ws(msg), ov, conv)),
            "textDocument/typeDefinition" => self.now_or_indexed(msg, world, &|msg, mr, ov, conv| Ok(handle_type_definition(msg, mr.doc_ws(msg), ov, conv))),
            "typeHierarchy/subtypes" => self.items(msg, world, &|msg, mr, _, _| Ok(handle_type_hierarchy_subtypes(msg, mr.first_workspace()))),
            "typeHierarchy/supertypes" => self.items(msg, world, &|msg, mr, _, _| Ok(handle_type_hierarchy_supertypes(msg, mr.first_workspace()))),
            "workspace/symbol" => self.symbols(msg, world, &|msg, mr, _, conv| Ok(handle_workspace_symbol(msg, mr.all_workspaces(), conv))),
            _ => return None,
        })
    }
}
