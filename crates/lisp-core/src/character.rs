//! C: src/character.h, src/character.c — character codes and the
//! internal multibyte encoding.
//!
//! Emacs characters are 22-bit codes. 0..=0x10FFFF are Unicode;
//! 0x110000..=0x3FFF7F are non-Unicode "characters" reachable from
//! Lisp; 0x3FFF80..=0x3FFFFF represent raw bytes 0x80..=0xFF ("byte8").
//! The internal byte encoding is a UTF-8 superset: standard UTF-8
//! through 4-byte forms (covering codes up to 0x1FFFFF), a 5-byte
//! `0xF8`-led form for codes up to 0x3FFF7F, and deliberately-overlong
//! 2-byte forms led by 0xC0/0xC1 (invalid in standard UTF-8) for the
//! byte8 range.

/// C: `MAX_CHAR`, src/character.h.
pub const MAX_CHAR: u32 = 0x3FFFFF;
/// C: `MAX_UNICODE_CHAR`, src/character.h.
pub const MAX_UNICODE_CHAR: u32 = 0x10FFFF;
/// C: `MAX_1_BYTE_CHAR`, src/character.h.
pub const MAX_1_BYTE_CHAR: u32 = 0x7F;
/// C: `MAX_2_BYTE_CHAR`, src/character.h.
pub const MAX_2_BYTE_CHAR: u32 = 0x7FF;
/// C: `MAX_3_BYTE_CHAR`, src/character.h.
pub const MAX_3_BYTE_CHAR: u32 = 0xFFFF;
/// C: `MAX_4_BYTE_CHAR`, src/character.h.
pub const MAX_4_BYTE_CHAR: u32 = 0x1FFFFF;
/// C: `MAX_5_BYTE_CHAR`, src/character.h.
pub const MAX_5_BYTE_CHAR: u32 = 0x3FFF7F;
/// C: `MAX_MULTIBYTE_LENGTH`, src/character.h.
pub const MAX_MULTIBYTE_LENGTH: usize = 5;

// C: `enum char_bits`, src/lisp.h — modifier bits above the 22 char bits.
pub const CHAR_ALT: u32 = 0x0400000;
pub const CHAR_SUPER: u32 = 0x0800000;
pub const CHAR_HYPER: u32 = 0x1000000;
pub const CHAR_SHIFT: u32 = 0x2000000;
pub const CHAR_CTL: u32 = 0x4000000;
pub const CHAR_META: u32 = 0x8000000;
pub const CHAR_MODIFIER_MASK: u32 =
    CHAR_ALT | CHAR_SUPER | CHAR_HYPER | CHAR_SHIFT | CHAR_CTL | CHAR_META;
/// C: `CHARACTERBITS`, src/lisp.h.
pub const CHARACTERBITS: u32 = 22;

/// C: `ASCII_CHAR_P`, src/character.h.
pub const fn ascii_char_p(c: u32) -> bool {
    c < 0x80
}

/// C: `CHAR_BYTE8_P`, src/character.h.
pub const fn char_byte8_p(c: u32) -> bool {
    c > MAX_5_BYTE_CHAR
}

/// C: `BYTE8_TO_CHAR`, src/character.h.
pub const fn byte8_to_char(byte: u8) -> u32 {
    byte as u32 + 0x3FFF00
}

/// C: `CHAR_TO_BYTE8`, src/character.h.
pub const fn char_to_byte8(c: u32) -> u8 {
    if char_byte8_p(c) {
        (c - 0x3FFF00) as u8
    } else {
        (c & 0xFF) as u8
    }
}

/// C: `CHAR_BYTE8_HEAD_P`, src/character.h — 0xC0/0xC1 lead a raw-byte
/// (overlong) 2-byte form.
pub const fn char_byte8_head_p(byte: u8) -> bool {
    byte == 0xC0 || byte == 0xC1
}

/// C: `BYTES_BY_CHAR_HEAD`, src/character.h — structural sequence length
/// from the head byte (no validation).
pub const fn bytes_by_char_head(byte: u8) -> usize {
    if byte & 0x80 == 0 {
        1
    } else if byte & 0x20 == 0 {
        2
    } else if byte & 0x10 == 0 {
        3
    } else if byte & 0x08 == 0 {
        4
    } else {
        5
    }
}

/// C: `CHAR_STRING` (src/character.h) + `char_string` (src/character.c):
/// append the internal multibyte form of C. C must carry no modifier
/// bits and be at most [`MAX_CHAR`].
pub fn char_string(c: u32, out: &mut Vec<u8>) {
    debug_assert_eq!(c & CHAR_MODIFIER_MASK & !MAX_CHAR, c & !MAX_CHAR);
    assert!(c <= MAX_CHAR, "Invalid character: {c:#x}");
    if c <= MAX_1_BYTE_CHAR {
        out.push(c as u8);
    } else if c <= MAX_2_BYTE_CHAR {
        out.push(0xC0 | (c >> 6) as u8);
        out.push(0x80 | (c & 0x3F) as u8);
    } else if c <= MAX_3_BYTE_CHAR {
        out.push(0xE0 | (c >> 12) as u8);
        out.push(0x80 | ((c >> 6) & 0x3F) as u8);
        out.push(0x80 | (c & 0x3F) as u8);
    } else if c <= MAX_4_BYTE_CHAR {
        out.push(0xF0 | (c >> 18) as u8);
        out.push(0x80 | ((c >> 12) & 0x3F) as u8);
        out.push(0x80 | ((c >> 6) & 0x3F) as u8);
        out.push(0x80 | (c & 0x3F) as u8);
    } else if c <= MAX_5_BYTE_CHAR {
        out.push(0xF8);
        out.push(0x80 | ((c >> 18) & 0x0F) as u8);
        out.push(0x80 | ((c >> 12) & 0x3F) as u8);
        out.push(0x80 | ((c >> 6) & 0x3F) as u8);
        out.push(0x80 | (c & 0x3F) as u8);
    } else {
        // C: BYTE8_STRING — raw byte as overlong 0xC0/0xC1 form.
        let b = char_to_byte8(c);
        out.push(0xC0 | ((b >> 6) & 1));
        out.push(0x80 | (b & 0x3F));
    }
}

/// C: `string_char_and_length`, src/character.h — decode the character
/// at the start of BYTES (which must hold a valid multibyte form) and
/// its encoded length.
pub fn string_char_and_length(bytes: &[u8]) -> (u32, usize) {
    let c = bytes[0] as u32;
    if c & 0x80 == 0 {
        return (c, 1);
    }
    debug_assert!(c >= 0xC0, "invalid multibyte head byte {c:#x}");
    let d = (c << 6) + bytes[1] as u32 - ((0xC0 << 6) + 0x80);
    if c & 0x20 == 0 {
        return (d + if c < 0xC2 { 0x3FFF80 } else { 0 }, 2);
    }
    let d = (d << 6) + bytes[2] as u32 - ((0x20 << 12) + 0x80);
    if c & 0x10 == 0 {
        return (d, 3);
    }
    let d = (d << 6) + bytes[3] as u32 - ((0x10 << 18) + 0x80);
    if c & 0x08 == 0 {
        return (d, 4);
    }
    let d = (d << 6) + bytes[4] as u32 - ((0x08 << 24) + 0x80);
    (d, 5)
}

/// C: `multibyte_chars_in_text`, src/character.c — character count of a
/// valid multibyte byte sequence (structural walk).
pub fn multibyte_chars_in_text(bytes: &[u8]) -> usize {
    let mut chars = 0;
    let mut i = 0;
    while i < bytes.len() {
        i += bytes_by_char_head(bytes[i]);
        chars += 1;
    }
    debug_assert_eq!(i, bytes.len(), "truncated multibyte text");
    chars
}

/// C: `str_as_unibyte`, src/character.c — convert multibyte text whose
/// only non-ASCII contents are byte8 forms into raw unibyte bytes.
/// Sequences that are not byte8 forms are copied through unchanged.
pub fn str_as_unibyte(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if char_byte8_head_p(b) {
            let (c, len) = string_char_and_length(&bytes[i..]);
            out.push(char_to_byte8(c));
            i += len;
        } else {
            let len = bytes_by_char_head(b);
            out.extend_from_slice(&bytes[i..i + len]);
            i += len;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(c: u32) -> Vec<u8> {
        let mut v = Vec::new();
        char_string(c, &mut v);
        v
    }

    #[test]
    fn unicode_chars_encode_as_utf8() {
        for (c, expect) in [
            ('A' as u32, "A"),
            ('é' as u32, "é"),
            ('λ' as u32, "λ"),
            ('\u{FFFF}' as u32, "\u{FFFF}"),
            ('🦀' as u32, "🦀"),
        ] {
            assert_eq!(encode(c), expect.as_bytes());
        }
    }

    #[test]
    fn all_chars_round_trip() {
        // Every boundary plus byte8 and 5-byte ranges.
        for c in [
            0, 0x7F, 0x80, 0x7FF, 0x800, 0xFFFF, 0x10000, 0x10FFFF, 0x110000,
            0x1FFFFF, 0x200000, 0x3FFF7F, 0x3FFF80, 0x3FFFC0, 0x3FFFFF,
        ] {
            let v = encode(c);
            let (decoded, len) = string_char_and_length(&v);
            assert_eq!((decoded, len), (c, v.len()), "char {c:#x}");
            assert_eq!(bytes_by_char_head(v[0]), v.len(), "head len {c:#x}");
        }
    }

    #[test]
    fn byte8_uses_overlong_c0_c1_forms() {
        assert_eq!(encode(byte8_to_char(0x80)), [0xC0, 0x80]);
        assert_eq!(encode(byte8_to_char(0xBF)), [0xC0, 0xBF]);
        assert_eq!(encode(byte8_to_char(0xC0)), [0xC1, 0x80]);
        assert_eq!(encode(byte8_to_char(0xFF)), [0xC1, 0xBF]);
        assert!(char_byte8_head_p(0xC0));
        assert!(!char_byte8_head_p(0xC2));
    }

    #[test]
    fn str_as_unibyte_compresses_byte8_forms() {
        let mut buf = Vec::new();
        char_string('a' as u32, &mut buf);
        char_string(byte8_to_char(0xFF), &mut buf);
        char_string('b' as u32, &mut buf);
        assert_eq!(str_as_unibyte(&buf), [b'a', 0xFF, b'b']);
        assert_eq!(multibyte_chars_in_text(&buf), 3);
    }
}
