//! Offset conversion. The engine works in UTF-8 bytes; macOS AX ranges
//! (CFRange) and Windows UIA count UTF-16 code units.

use std::ops::Range;

/// Precomputed byte to UTF-16 mapping for one text snapshot.
pub struct Utf16Index {
    /// `byte_to_u16[b]` = UTF-16 offset of the char starting at byte `b`
    /// (and of the end of text at `len`). Non-boundary bytes hold the offset
    /// of the char they belong to.
    byte_to_u16: Vec<u32>,
}

impl Utf16Index {
    pub fn new(text: &str) -> Self {
        let mut byte_to_u16 = Vec::with_capacity(text.len() + 1);
        let mut u = 0u32;
        for ch in text.chars() {
            for _ in 0..ch.len_utf8() {
                byte_to_u16.push(u);
            }
            u += ch.len_utf16() as u32;
        }
        byte_to_u16.push(u);
        Self { byte_to_u16 }
    }

    pub fn to_utf16(&self, bytes: Range<usize>) -> Range<usize> {
        self.byte_to_u16[bytes.start] as usize..self.byte_to_u16[bytes.end] as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_across_multibyte_and_surrogate_pairs() {
        // "é" = 2 bytes / 1 unit, "🚀" = 4 bytes / 2 units.
        let t = "é🚀 delve";
        let idx = Utf16Index::new(t);
        let b = t.find("delve").unwrap();
        assert_eq!(idx.to_utf16(b..b + 5), 4..9);
        let s: Vec<u16> = t.encode_utf16().collect();
        assert_eq!(String::from_utf16(&s[4..9]).unwrap(), "delve");
    }
}
