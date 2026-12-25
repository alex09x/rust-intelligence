/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP wire protocol helpers, URI conversion, symbol mappings, and position caching.

use ridx_format::DefKind;
use serde_json::Value;
use std::io::{self, Write};
use std::path::Path;

pub fn lsp_symbol_kind(kind: DefKind) -> u32 {
    match kind {
        DefKind::Fn => 12,     // Function
        DefKind::AssocFn => 6, // Method
        DefKind::Struct | DefKind::StructCtor => 23,
        DefKind::Enum => 10,                           // Enum
        DefKind::Variant | DefKind::VariantCtor => 22, // EnumMember
        DefKind::Trait => 11,                          // Interface
        DefKind::Mod => 2,                             // Module
        DefKind::Const | DefKind::AssocConst => 14,    // Constant
        DefKind::Static => 13,                         // Variable
        DefKind::Local => 13,                          // Variable
        DefKind::Field => 8,                           // Field
        DefKind::TyAlias => 26,                        // TypeParameter
        _ => 13,
    }
}

/// The kind that a macro has in a completion list until its edit is made (`completion_macro`): the protocol has none for it.
pub(crate) const MACRO_KIND: u32 = 100;

pub fn lsp_completion_kind(kind: DefKind) -> u32 {
    match kind {
        DefKind::Macro => MACRO_KIND,
        DefKind::Fn => 3,      // Function
        DefKind::AssocFn => 2, // Method
        DefKind::Struct | DefKind::StructCtor => 22,
        DefKind::Enum => 13,                                          // Enum
        DefKind::Variant | DefKind::VariantCtor => 20,                // EnumMember
        DefKind::Trait => 8,                                          // Interface
        DefKind::Mod => 9,                                            // Module
        DefKind::Const | DefKind::AssocConst => 21,                   // Constant
        DefKind::Static | DefKind::Local => 6,                        // Variable
        DefKind::Field => 5,                                          // Field
        DefKind::TyAlias | DefKind::AssocTy | DefKind::TyParam => 25, // TypeParameter
        _ => 6,
    }
}

/// Represents an inbound message to the LSP dispatch loop, distinguishing
/// client requests from internal events (such as background flycheck diagnostics).
#[derive(Debug, Clone)]
pub enum LspMessage {
    Client(Value),
    InternalDiagnostic(u64, Value),
}

impl From<Value> for LspMessage {
    fn from(val: Value) -> Self {
        LspMessage::Client(val)
    }
}

impl From<(u64, Value)> for LspMessage {
    fn from((gen, val): (u64, Value)) -> Self {
        LspMessage::InternalDiagnostic(gen, val)
    }
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                decoded.push(byte);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&decoded).to_string()
}

pub fn percent_encode_path(s: &str) -> String {
    let mut encoded = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                encoded.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(encoded, "%{:02X}", b);
            }
        }
    }
    encoded
}

pub fn uri_to_path(uri: &str) -> String {
    let stripped = uri.strip_prefix("file://localhost").or_else(|| uri.strip_prefix("file://")).unwrap_or(uri);
    let decoded = percent_decode(stripped);
    if cfg!(windows) {
        windows_path_of_uri_path(&decoded)
    } else {
        decoded
    }
}

pub use super::uri_windows::{uri_path_of_windows_path, windows_path_of_uri_path};

pub fn path_to_uri(file: &str) -> String {
    // A standard library file, stored relative by the sysroot shards: the toolchain's `rust-src` holds it, as
    // rust-analyzer names it (prod-code, m=20226: `file:///library/alloc/src/string.rs` led nowhere).
    let in_toolchain = || {
        let src = file.starts_with("library/").then(crate::lsp::navigation::type_definition_parse::sysroot_rust_src)??;
        Some(src.join(file).to_string_lossy().to_string())
    };
    if cfg!(windows) {
        let uri = super::uri_windows::windows_file_uri(file).or_else(|| super::uri_windows::windows_file_uri(&in_toolchain()?));
        if let Some(uri) = uri {
            return uri;
        }
    }
    let abs_path = if file.starts_with('/') {
        file.to_string()
    } else if let Ok(canon) = Path::new(file).canonicalize() {
        canon.to_string_lossy().to_string()
    } else {
        in_toolchain().unwrap_or_else(|| format!("/{file}"))
    };
    format!("file://{}", percent_encode_path(&abs_path))
}

pub use super::position_converter::PositionConverter;

pub fn send_response<W: Write>(writer: &mut W, response: &Value) -> io::Result<()> {
    let body = serde_json::to_string(response)?;
    write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    writer.flush()?;
    Ok(())
}

#[allow(dead_code)]
pub fn send_log_message<W: Write>(writer: &mut W, msg_type: i32, message: &str) -> io::Result<()> {
    let notif = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "window/logMessage",
        "params": {
            "type": msg_type,
            "message": message
        }
    });
    send_response(writer, &notif)
}

pub fn send_work_done_progress<W: Write>(writer: &mut W, token: &Value, kind: &str, title: Option<&str>, message: Option<&str>, percentage: Option<u32>) -> io::Result<()> {
    let mut value = serde_json::json!({
        "kind": kind
    });
    if let Some(t) = title {
        value["title"] = serde_json::Value::String(t.to_string());
    }
    if let Some(m) = message {
        value["message"] = serde_json::Value::String(m.to_string());
    }
    if let Some(p) = percentage {
        value["percentage"] = serde_json::Value::Number(p.into());
    }
    let notif = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "$/progress",
        "params": {
            "token": token,
            "value": value
        }
    });
    send_response(writer, &notif)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// prod-code, m=20226: a standard library file is named by its path in the toolchain's `rust-src`.
    #[test]
    fn test_a_standard_library_file_is_named_in_rust_src() {
        let Some(src) = crate::lsp::navigation::type_definition_parse::sysroot_rust_src() else { return };
        let uri = path_to_uri("library/alloc/src/string.rs");
        assert_eq!(uri, path_to_uri(&src.join("library/alloc/src/string.rs").to_string_lossy()));
        assert!(uri.starts_with("file:///") && Path::new(&uri_to_path(&uri)).is_file(), "{uri}");
    }

    #[test]
    fn test_lsp_kinds() {
        for kind in [
            DefKind::Fn,
            DefKind::AssocFn,
            DefKind::Struct,
            DefKind::Enum,
            DefKind::Variant,
            DefKind::Trait,
            DefKind::Mod,
            DefKind::Const,
            DefKind::AssocConst,
            DefKind::Static,
            DefKind::Local,
            DefKind::Field,
            DefKind::TyAlias,
            DefKind::Macro,
        ] {
            assert!(lsp_symbol_kind(kind) > 0);
            assert!(lsp_completion_kind(kind) > 0);
        }
        // What `Some(x)` names is the constructor of the variant.
        for (constructor, item) in [(DefKind::VariantCtor, DefKind::Variant), (DefKind::StructCtor, DefKind::Struct)] {
            assert_eq!((lsp_symbol_kind(constructor), lsp_completion_kind(constructor)), (lsp_symbol_kind(item), lsp_completion_kind(item)));
        }
    }

    #[test]
    fn test_uri_conversion_and_encoding() {
        assert_eq!(percent_decode("hello%20world%2Ftest"), "hello world/test");
        assert_eq!(percent_decode("incomplete%2"), "incomplete%2");
        assert_eq!(percent_decode("hello%zzworld"), "hello%zzworld");
        assert_eq!(percent_decode("plain"), "plain");

        let encoded = percent_encode_path("/path with spaces/file.rs");
        assert!(encoded.contains("%20"));

        assert_eq!(uri_to_path("file:///foo/bar.rs"), "/foo/bar.rs");
        assert_eq!(uri_to_path("file://localhost/foo/bar.rs"), "/foo/bar.rs");
        assert_eq!(uri_to_path("/foo/bar.rs"), "/foo/bar.rs");

        let uri = path_to_uri("/foo/bar baz.rs");
        assert_eq!(uri, "file:///foo/bar%20baz.rs");
        assert!(path_to_uri("Cargo.toml").starts_with("file:///"));
    }

    #[test]
    fn test_position_converter() {
        let mut conv = PositionConverter::new();

        // Missing file fallback
        assert_eq!(conv.char_col_to_utf16_col("missing.rs", 1, 5), 4);
        assert_eq!(conv.char_col_to_utf16_col("missing.rs", 1, 1), 0);
        assert_eq!(conv.utf16_col_to_char_col("missing.rs", 1, 4), 5);
        assert_eq!(conv.utf16_col_to_char_col("missing.rs", 1, 0), 1);

        // Real file with unicode
        let tmp = std::env::temp_dir().join(format!("conv_{}.rs", std::process::id()));
        std::fs::write(&tmp, "let grüßen = 42;\nlet rocket = \"🚀\";\n").unwrap();
        let path = tmp.to_str().unwrap();

        // 'let ' = 4 chars, 'grüßen' = 6 chars
        assert_eq!(conv.char_col_to_utf16_col(path, 1, 5), 4);
        assert_eq!(conv.utf16_col_to_char_col(path, 1, 4), 5);
        // Column beyond line length
        assert_eq!(conv.utf16_col_to_char_col(path, 1, 999), 17);

        // Line 2: rocket is 2 UTF-16 code units
        let _ = conv.char_col_to_utf16_col(path, 2, 16);
        let _ = conv.utf16_col_to_char_col(path, 2, 16);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_send_helpers() {
        let mut buf = Vec::new();
        send_response(&mut buf, &serde_json::json!({"id": 1})).unwrap();
        assert!(buf.starts_with(b"Content-Length: "));

        let mut buf2 = Vec::new();
        send_log_message(&mut buf2, 1, "test log message").unwrap();
        assert!(buf2.starts_with(b"Content-Length: "));

        let mut buf3 = Vec::new();
        send_work_done_progress(&mut buf3, &serde_json::json!("token-1"), "report", Some("Indexing"), Some("Working..."), Some(50)).unwrap();
        assert!(buf3.starts_with(b"Content-Length: "));
    }
}
