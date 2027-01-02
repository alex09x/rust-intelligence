/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `ridx scip`: the index of a workspace as a SCIP file (<https://github.com/scip-code/scip>), for tools that read one.
//! Everything comes from the index ridx makes with the compiler. No other analyzer runs.

mod collect;
mod relations;
mod source;
mod symbols;
#[cfg(test)]
mod tests;

use crate::lsp::intelligence::hover_render::declaration_at;
use collect::{Collected, Collector, File};
use protobuf::{CodedOutputStream, EnumOrUnknown, Message, MessageField};
use ridx_format::{DefKind, WorkspaceIndex};
use scip::types::{Document, Metadata, Occurrence, PositionEncoding, Relationship, Signature, SymbolInformation, SymbolRole, TextEncoding, ToolInfo};
use source::{Place, Shape};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufWriter};
use std::path::Path;

/// What an export wrote.
#[derive(Debug, Default)]
pub struct Exported {
    pub documents: usize,
    pub occurrences: usize,
    pub bytes: u64,
    /// Files left out: their text on disk is not the one the index read, or cannot be read.
    pub changed: Vec<String>,
    /// Crates left out: the index has them only from another target or other features, as they do not compile for its own.
    pub other: Vec<String>,
}

/// Writes the files of `root` that `ws` covers to `output`, which is replaced once the export is complete.
pub fn export(ws: &WorkspaceIndex, root: &Path, output: &Path) -> io::Result<Exported> {
    let collected = Collector::new(ws, root).collect();
    let name = output.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the output is no file name"))?;
    let tmp = output.with_file_name(format!(".{}.tmp.{}", name.to_string_lossy(), std::process::id()));
    let written = write(&collected, root, &tmp).and_then(|done| std::fs::rename(&tmp, output).map(|()| done));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The fields of an `Index`, one after another: a large workspace is never held as one message.
fn write(collected: &Collected, root: &Path, path: &Path) -> io::Result<Exported> {
    let mut done = Exported::default();
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    {
        let mut out = CodedOutputStream::new(&mut file);
        out.write_bytes(1, &metadata(root).write_to_bytes()?)?;
        let mut files: Vec<&File> = collected.files.iter().filter(|f| !f.definitions.is_empty() || !f.uses.is_empty() || !f.locals.is_empty()).collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        if files.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("the index covers no source file of {}", root.display())));
        }
        let mut external = BTreeMap::new();
        let is_external = |id: u32| collected.infos.get(&id).is_some_and(|i| i.external);
        for f in files {
            let document = document(f, collected);
            done.documents += 1;
            done.occurrences += document.occurrences.len();
            out.write_bytes(2, &document.write_to_bytes()?)?;
            let related = f.definitions.iter().filter_map(|d| collected.relations.get(&d.2)).flatten().map(|r| r.0);
            let outside = f.uses.iter().map(|u| u.4).chain(related).filter(|id| is_external(*id));
            external.extend(outside.map(|id| (collected.symbols.list[id as usize].as_str(), id)));
        }
        // Another crate's type with an implementation here, and the trait: `impl From<Side> for Vec<u32>`.
        let related = collected.relations.iter().filter(|(id, _)| is_external(**id)).flat_map(|(id, to)| to.iter().map(|r| r.0).chain([*id]));
        external.extend(related.filter(|id| is_external(*id)).map(|id| (collected.symbols.list[id as usize].as_str(), id)));
        for id in external.into_values() {
            out.write_bytes(3, &information(collected, id).write_to_bytes()?)?;
        }
        out.flush()?;
    }
    done.bytes = file.into_inner().map_err(|e| e.into_error())?.metadata()?.len();
    done.changed = collected.changed.iter().filter(|name| !collected.files.iter().any(|f| f.name == **name && !f.definitions.is_empty())).cloned().collect();
    done.other = collected.other.iter().cloned().collect();
    Ok(done)
}

fn metadata(root: &Path) -> Metadata {
    let mut tool = ToolInfo::new();
    tool.name = "ridx".into();
    tool.version = env!("CARGO_PKG_VERSION").into();
    let mut metadata = Metadata::new();
    metadata.tool_info = MessageField::some(tool);
    metadata.project_root = crate::lsp::protocol::path_to_uri(&ridx_format::canonicalize_best_effort(root).to_string_lossy());
    metadata.text_document_encoding = EnumOrUnknown::new(TextEncoding::UTF8);
    metadata
}

fn information(collected: &Collected, id: u32) -> SymbolInformation {
    let mut out = SymbolInformation::new();
    out.symbol = collected.symbols.list[id as usize].clone();
    if let Some(info) = collected.infos.get(&id) {
        out.display_name = info.name.clone();
        out.kind = EnumOrUnknown::new(symbols::information_kind(info.kind, info.of_trait, info.takes_self));
        out.signature_documentation = info.signature.as_deref().map(signature).into();
    }
    for &(to, uses) in collected.relations.get(&id).into_iter().flatten() {
        let mut relation = Relationship::new();
        relation.symbol = collected.symbols.list[to as usize].clone();
        relation.is_implementation = true;
        relation.is_reference = uses;
        out.relationships.push(relation);
    }
    out.relationships.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    out
}

/// What the hover shows of a symbol, as `SymbolInformation.signature_documentation`.
fn signature(text: &str) -> Signature {
    let mut out = Signature::new();
    out.language = "rust".into();
    out.text = text.into();
    out
}

/// A local whose type the index has: `let mut total: u32` or `side: Side`, as the hover shows it.
fn local_information(file: &File, symbol: &str, at: (u32, u32)) -> Option<SymbolInformation> {
    let source = &file.source;
    let name = &source.text[source.name_at(at.0, at.1)?];
    let text = declaration_at(DefKind::Local, name, (source.line_start(at.0)?, at.1), &source.text, Some(file.local_types.get(&at)?))?;
    let mut out = SymbolInformation::new();
    out.symbol = symbol.into();
    out.display_name = name.trim_start_matches("r#").into();
    out.signature_documentation = MessageField::some(signature(&text));
    Some(out)
}

/// A range as SCIP writes it: three numbers on one line, four over several.
fn numbers(p: Place) -> Vec<i32> {
    let n = |v: u32| v as i32;
    if p.0 == p.2 {
        vec![n(p.0), n(p.1), n(p.3)]
    } else {
        vec![n(p.0), n(p.1), n(p.2), n(p.3)]
    }
}

fn document(file: &File, collected: &Collected) -> Document {
    let source = &file.source;
    let shape = Shape::new(source);
    // Sorted by place, a definition before a use there; each once, as several units of the index read one file.
    let mut found: BTreeMap<(Place, bool, String), (i32, Option<Place>)> = BTreeMap::new();
    let mut named = file.tuple_fields.clone();
    for &(line, col, id) in &file.definitions {
        let Some(at) = source.name_at(line, col) else { continue };
        let whole = collected.infos.get(&id).filter(|i| symbols::is_item(i.kind)).and_then(|_| shape.item(at.start)).map(|r| source.place(&r));
        found.insert((source.place(&at), false, collected.symbols.list[id as usize].clone()), (SymbolRole::Definition as i32, whole));
        named.insert(id);
    }
    for &(line, col, end_line, end_col, id) in &file.uses {
        let Some(at) = source.range(line, col, end_line, end_col) else { continue };
        let (place, symbol) = (source.place(&at), collected.symbols.list[id as usize].clone());
        if !found.contains_key(&(place, false, symbol.clone())) {
            let role = if shape.is_import(at.start) { SymbolRole::Import as i32 } else { 0 };
            found.insert((place, true, symbol), (role, None));
        }
    }
    let bindings: BTreeSet<(u32, u32)> = file.locals.iter().map(|l| l.1).collect();
    let local: BTreeMap<(u32, u32), String> = bindings.into_iter().enumerate().map(|(n, at)| (at, format!("local {n}"))).collect();
    for (at, symbol) in &local {
        if let Some(name) = source.name_at(at.0, at.1) {
            found.insert((source.place(&name), false, symbol.clone()), (SymbolRole::Definition as i32, None));
        }
    }
    for (at, binding) in file.locals.iter().filter(|(at, binding)| at != binding) {
        if let Some(name) = source.name_at(at.0, at.1) {
            found.entry((source.place(&name), true, local[binding].clone())).or_insert((0, None));
        }
    }

    let mut document = Document::new();
    document.relative_path = file.name.clone();
    document.language = "rust".into();
    document.position_encoding = EnumOrUnknown::new(PositionEncoding::UTF8CodeUnitOffsetFromLineStart);
    for ((place, _, symbol), (roles, whole)) in found {
        let mut o = Occurrence::new();
        o.range = numbers(place);
        o.symbol = symbol;
        o.symbol_roles = roles;
        o.enclosing_range = whole.map(numbers).unwrap_or_default();
        document.occurrences.push(o);
    }
    document.symbols = named.into_iter().map(|id| information(collected, id)).collect();
    document.symbols.extend(local.iter().filter_map(|(at, symbol)| local_information(file, symbol, *at)));
    document.symbols.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    document
}
