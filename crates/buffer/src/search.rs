//! C: `find_newline` and friends, src/search.c — newline scanning over
//! the gap buffer. The newline cache (`newline_cache`, a pure speed-up)
//! is not modeled; results are identical.

use eval::Interp;
use lisp_core::{BytePos, CharPos};

use crate::cur;

/// C: `find_newline`. Search for COUNT newlines from START/START_BYTE
/// towards END/END_BYTE (START_BYTE and END_BYTE may be `None` to be
/// computed; END `None` means the accessible region's edge in the
/// direction of travel). Returns (position, byte position, counted):
/// the position just after the COUNT-th newline (before it, scanning
/// backward), or END with `counted` the number actually found.
pub fn find_newline(
    it: &Interp,
    start: CharPos,
    start_byte: Option<BytePos>,
    end: Option<CharPos>,
    end_byte: Option<BytePos>,
    count: i64,
    _allow_quit: bool,
) -> (CharPos, BytePos, i64) {
    let b = cur(it);
    let t = &b.text;
    let (end, end_byte) = match end {
        None => {
            if count > 0 {
                (b.zv, b.zv_byte)
            } else {
                (b.begv, b.begv_byte)
            }
        }
        Some(e) => (e, end_byte.unwrap_or_else(|| b.charpos_to_bytepos(e))),
    };
    let mut start = start;
    let mut start_byte = start_byte.unwrap_or_else(|| b.charpos_to_bytepos(start));
    let mut count = count;
    let counted = count;
    if count > 0 {
        while start != end {
            // The dumb loop can only scan text stored in contiguous
            // bytes. BUFFER_CEILING_OF returns the last character position
            // that is contiguous, so the ceiling is the position after
            // that.
            let ceiling_byte = buffer_ceiling_of(b, start_byte).min(end_byte - 1);
            let lim_byte = ceiling_byte + 1;
            let bytes = t.copy_bytes(start_byte, lim_byte);
            let mut cursor = 0usize;
            while cursor < bytes.len() {
                match bytes[cursor..].iter().position(|&c| c == b'\n') {
                    None => break,
                    Some(off) => {
                        cursor += off + 1;
                        count -= 1;
                        if count == 0 {
                            let bp = start_byte + cursor;
                            return (b.bytepos_to_charpos(bp), bp, counted);
                        }
                    }
                }
            }
            start_byte = lim_byte;
            start = b.bytepos_to_charpos(start_byte);
        }
    } else {
        while start > end {
            // Stop scanning before the gap.
            let ceiling_byte = buffer_floor_of(b, start_byte - 1).max(end_byte);
            let bytes = t.copy_bytes(ceiling_byte, start_byte);
            let mut cursor = bytes.len();
            while cursor > 0 {
                match bytes[..cursor].iter().rposition(|&c| c == b'\n') {
                    None => break,
                    Some(prev) => {
                        count += 1;
                        if count >= 0 {
                            let bp = ceiling_byte + prev + 1;
                            return (b.bytepos_to_charpos(bp), bp, counted);
                        }
                        cursor = prev;
                    }
                }
            }
            start_byte = ceiling_byte;
            start = b.bytepos_to_charpos(start_byte);
        }
    }
    (start, start_byte, counted - count)
}

/// C: `BUFFER_CEILING_OF`.
fn buffer_ceiling_of(b: &lisp_core::Buffer, bytepos: BytePos) -> BytePos {
    let t = &b.text;
    (if bytepos < t.gpt_byte && t.gpt < b.zv {
        t.gpt_byte
    } else {
        b.zv_byte
    }) - 1
}

/// C: `BUFFER_FLOOR_OF`.
fn buffer_floor_of(b: &lisp_core::Buffer, bytepos: BytePos) -> BytePos {
    let t = &b.text;
    if b.begv <= t.gpt && t.gpt_byte <= bytepos {
        t.gpt_byte
    } else {
        b.begv_byte
    }
}

/// C: `find_newline_no_quit`.
pub fn find_newline_no_quit(
    it: &Interp,
    from: CharPos,
    frombyte: BytePos,
    cnt: i64,
) -> (CharPos, BytePos) {
    let (pos, bytepos, _) = find_newline(it, from, Some(frombyte), None, None, cnt, false);
    (pos, bytepos)
}

/// C: `find_before_next_newline` — like `find_newline`, but if COUNT
/// newlines are found, return the position before the last one.
pub fn find_before_next_newline(
    it: &Interp,
    from: CharPos,
    to: Option<CharPos>,
    cnt: i64,
) -> (CharPos, BytePos) {
    let (mut pos, mut bytepos, counted) = find_newline(it, from, None, to, None, cnt, true);
    if counted == cnt {
        // C: dec_both.
        pos -= 1;
        bytepos -= cur(it).text.prev_char_len(bytepos);
    }
    (pos, bytepos)
}

/// C: `scan_newline_from_point` — returns (charpos, bytepos, counted).
pub fn scan_newline_from_point(it: &Interp, count: i64) -> (CharPos, BytePos, i64) {
    let b = cur(it);
    if count <= 0 {
        find_newline(
            it,
            b.pt,
            Some(b.pt_byte),
            Some(b.begv),
            Some(b.begv_byte),
            count - 1,
            true,
        )
    } else {
        find_newline(
            it,
            b.pt,
            Some(b.pt_byte),
            Some(b.zv),
            Some(b.zv_byte),
            count,
            true,
        )
    }
}
