/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What [`super::interface`] tells a text by: a hash fed in parts, and lines and columns.

/// Line and column of byte offsets visited in increasing order.
pub(super) struct LineCols<'a> {
    src: &'a str,
    at: usize,
    line: u32,
    col: u32,
}

impl<'a> LineCols<'a> {
    pub(super) fn new(src: &'a str) -> Self {
        Self { src, at: 0, line: 1, col: 1 }
    }

    pub(super) fn at(&mut self, offset: usize) -> (u32, u32) {
        for c in self.src[self.at..offset].chars() {
            if c == '\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
        }
        self.at = offset;
        (self.line, self.col)
    }
}

/// FNV-1a, 64 bits, as `ridx_format::fnv1a_64`, fed in parts.
pub(crate) struct Fnv(u64);

impl Fnv {
    pub(crate) fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }

    pub(crate) fn finish(&self) -> u64 {
        self.0
    }
}
