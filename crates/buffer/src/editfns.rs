//! C: the buffer-position half of src/editfns.c — point, narrowing,
//! excursions, insertion and deletion commands, substrings, line
//! positions — plus `set_point` from src/intervals.c.
//!
//! Fields (`field-*`, the property part of `constrain-to-field`), text
//! properties on buffer text, `transpose-regions`, `replace-buffer-
//! contents`, `translate-region-internal` and the user/system functions
//! are later slices.

use eval::Interp;
use eval::interp::Unwind;
use lisp_core::*;

use crate::buffer::{get_buffer, nsberror, record_unwind_current_buffer, set_buffer};
use crate::insdel::{
    del_range, del_range_1, insert, insert_and_inherit, insert_before_markers,
    insert_before_markers_and_inherit, insert_from_buffer, insert_from_string,
    insert_from_string_before_markers, modify_text, replace_range, signal_after_change,
};
use crate::marker::{
    build_marker, detach_marker, f_point_marker, f_point_max_marker, f_point_min_marker,
    marker_buffer, unchain_marker,
};
use crate::search::{find_before_next_newline, find_newline, scan_newline_from_point};
use crate::undo::record_change;
use crate::{
    bool_to_lisp, buf, buf_mut, clip_byte, clip_char, clip_to_bounds, cur, cur_mut, fix,
    fix_position, g,
};

type R = Result<(), Unwind>;

// ----------------------------------------------------------------------
// Point (C: src/intervals.c set_point family, without intervals).
// ----------------------------------------------------------------------

/// C: `temp_set_point_both`.
pub fn temp_set_point_both(
    it: &mut Interp,
    buffer: LispObject,
    charpos: CharPos,
    bytepos: BytePos,
) {
    let b = buf_mut(it, buffer);
    b.pt = charpos;
    b.pt_byte = bytepos;
}

/// C: `set_point_both` — move point to CHARPOS/BYTEPOS in the current
/// buffer (the intangible-text handling needs text properties: later).
pub fn set_point_both(it: &mut Interp, charpos: CharPos, bytepos: BytePos) {
    cur_mut(it).set_bvar(BufferSlot::PointBeforeScroll, Qnil);
    if charpos == cur(it).pt {
        return;
    }
    let b = it.current_buffer;
    temp_set_point_both(it, b, charpos, bytepos);
}

/// C: `set_point` / `SET_PT`.
pub fn set_point(it: &mut Interp, charpos: CharPos) {
    let bytepos = cur(it).charpos_to_bytepos(charpos);
    set_point_both(it, charpos, bytepos);
}

/// C: `set_point_from_marker`.
pub fn set_point_from_marker(it: &mut Interp, marker: LispObject) -> R {
    let pos = it.marker_position(marker)?;
    let mut bytepos = it.marker_byte_position(marker)?;
    let (begv, zv, begv_byte, zv_byte) = {
        let b = cur(it);
        (b.begv, b.zv, b.begv_byte, b.zv_byte)
    };
    let charpos = clip_char(begv, pos.0 as i64, zv);
    // Don't trust the byte position if the marker belongs to a different
    // buffer.
    if marker_buffer(it, marker) != it.current_buffer {
        bytepos = cur(it).charpos_to_bytepos(charpos);
    } else {
        bytepos = clip_byte(begv_byte, bytepos.0 as i64, zv_byte);
    }
    set_point_both(it, charpos, bytepos);
    Ok(())
}

// ----------------------------------------------------------------------
// Position primitives.
// ----------------------------------------------------------------------

eval::defsubr! {
    /// C: `Fpoint`.
    S_POINT = "point", min 0;
    fn f_point(it) -> eval::EvalResult {
        Ok(cur(it).pt.lisp())
    }
}

eval::defsubr! {
    /// C: `Fgoto_char`.
    S_GOTO_CHAR = "goto-char", min 1;
    fn f_goto_char(it, position) -> eval::EvalResult {
        if it.heap.is_marker(position) {
            set_point_from_marker(it, position)?;
        } else if let Some(n) = position.as_fixnum() {
            let (begv, zv) = (cur(it).begv, cur(it).zv);
            set_point(it, clip_char(begv, n, zv));
        } else {
            return Err(it.wrong_type_argument(Qinteger_or_marker_p, position));
        }
        Ok(position)
    }
}

eval::defsubr! {
    /// C: `Fpoint_min`.
    S_POINT_MIN = "point-min", min 0;
    fn f_point_min(it) -> eval::EvalResult {
        Ok(cur(it).begv.lisp())
    }
}

eval::defsubr! {
    /// C: `Fpoint_max`.
    S_POINT_MAX = "point-max", min 0;
    fn f_point_max(it) -> eval::EvalResult {
        Ok(cur(it).zv.lisp())
    }
}

eval::defsubr! {
    /// C: `Fbuffer_size`.
    S_BUFFER_SIZE = "buffer-size", min 0;
    fn f_buffer_size(it, buffer) -> eval::EvalResult {
        let b = if buffer.is_nil() {
            it.current_buffer
        } else {
            it.check_buffer(buffer)?;
            buffer
        };
        Ok(fix(buf(it, b).text.z - BEG))
    }
}

/// C: `region_limit`.
fn region_limit(it: &mut Interp, beginningp: bool) -> eval::EvalResult {
    if !it.var(Qtransient_mark_mode).is_nil()
        && it.var(Qmark_even_if_inactive).is_nil()
        && cur(it).bvar(BufferSlot::MarkActive).is_nil()
    {
        return Err(it.xsignal0(Qmark_inactive));
    }
    let mark = cur(it).bvar(BufferSlot::Mark);
    let m = match it.heap.marker(mark) {
        Some(m) if m.buffer.is_some() => m.charpos.0 as i64,
        _ => return Err(it.error("The mark is not set now, so there is no region")),
    };
    // Clip to the current narrowing (bug#11770).
    let (pt, begv, zv) = (
        cur(it).pt.0 as i64,
        cur(it).begv.0 as i64,
        cur(it).zv.0 as i64,
    );
    Ok(LispObject::from_fixnum(if (pt < m) == beginningp {
        pt
    } else {
        clip_to_bounds(begv, m, zv)
    }))
}

eval::defsubr! {
    S_REGION_BEGINNING = "region-beginning", min 0;
    fn f_region_beginning(it) -> eval::EvalResult {
        region_limit(it, true)
    }
}

eval::defsubr! {
    S_REGION_END = "region-end", min 0;
    fn f_region_end(it) -> eval::EvalResult {
        region_limit(it, false)
    }
}

eval::defsubr! {
    /// C: `Fgap_position`.
    S_GAP_POSITION = "gap-position", min 0;
    fn f_gap_position(it) -> eval::EvalResult {
        Ok(cur(it).text.gpt.lisp())
    }
}

eval::defsubr! {
    /// C: `Fgap_size`.
    S_GAP_SIZE = "gap-size", min 0;
    fn f_gap_size(it) -> eval::EvalResult {
        Ok(fix(cur(it).text.gap_size))
    }
}

eval::defsubr! {
    /// C: `Fposition_bytes`.
    S_POSITION_BYTES = "position-bytes", min 1;
    fn f_position_bytes(it, position) -> eval::EvalResult {
        let pos = fix_position(it, position)?;
        let z = cur(it).text.z.0 as i64;
        if !(BEG.0 as i64 <= pos && pos <= z) {
            return Ok(Qnil);
        }
        Ok(cur(it).charpos_to_bytepos(CharPos(pos as usize)).lisp())
    }
}

eval::defsubr! {
    /// C: `Fbyte_to_position`.
    S_BYTE_TO_POSITION = "byte-to-position", min 1;
    fn f_byte_to_position(it, bytepos) -> eval::EvalResult {
        let mut pos_byte = it.check_fixnum(bytepos)?;
        let b = cur(it);
        if pos_byte < BEG_BYTE.0 as i64 || pos_byte > b.text.z_byte.0 as i64 {
            return Ok(Qnil);
        }
        if b.text.z.0 != b.text.z_byte.0 {
            // There are multibyte characters in the buffer. The argument of
            // BYTE_TO_CHAR must be a byte position at a character boundary,
            // so search for the start of the current character.
            while pos_byte > BEG_BYTE.0 as i64
                && pos_byte < b.text.z_byte.0 as i64
                && b.text.fetch_byte(BytePos(pos_byte as usize)) & 0xC0 == 0x80
            {
                pos_byte -= 1;
            }
        }
        Ok(b.bytepos_to_charpos(BytePos(pos_byte as usize)).lisp())
    }
}

eval::defsubr! {
    /// C: `Ffollowing_char`.
    S_FOLLOWING_CHAR = "following-char", min 0;
    fn f_following_char(it) -> eval::EvalResult {
        let b = cur(it);
        Ok(if b.pt >= b.zv {
            fix(0)
        } else {
            fix(b.fetch_char(b.pt_byte) as usize)
        })
    }
}

eval::defsubr! {
    /// C: `Fprevious_char`.
    S_PRECEDING_CHAR = "preceding-char", min 0;
    fn f_preceding_char(it) -> eval::EvalResult {
        let b = cur(it);
        if b.pt <= b.begv {
            return Ok(fix(0));
        }
        if b.multibyte() {
            let pos = b.pt_byte - b.text.prev_char_len(b.pt_byte);
            Ok(fix(b.fetch_char(pos) as usize))
        } else {
            Ok(fix(b.text.fetch_byte(b.pt_byte - 1) as usize))
        }
    }
}

eval::defsubr! {
    S_BOBP = "bobp", min 0;
    fn f_bobp(it) -> eval::EvalResult {
        Ok(bool_to_lisp(cur(it).pt == cur(it).begv))
    }
}

eval::defsubr! {
    S_EOBP = "eobp", min 0;
    fn f_eobp(it) -> eval::EvalResult {
        Ok(bool_to_lisp(cur(it).pt == cur(it).zv))
    }
}

eval::defsubr! {
    /// C: `Fbolp`.
    S_BOLP = "bolp", min 0;
    fn f_bolp(it) -> eval::EvalResult {
        let b = cur(it);
        Ok(bool_to_lisp(
            b.pt == b.begv || b.text.fetch_byte(b.pt_byte - 1) == b'\n',
        ))
    }
}

eval::defsubr! {
    /// C: `Feolp`.
    S_EOLP = "eolp", min 0;
    fn f_eolp(it) -> eval::EvalResult {
        let b = cur(it);
        Ok(bool_to_lisp(
            b.pt == b.zv || b.text.fetch_byte(b.pt_byte) == b'\n',
        ))
    }
}

eval::defsubr! {
    /// C: `Fchar_after`.
    S_CHAR_AFTER = "char-after", min 0;
    fn f_char_after(it, pos) -> eval::EvalResult {
        let pos_byte;
        if pos.is_nil() {
            let b = cur(it);
            pos_byte = b.pt_byte;
            if pos_byte < b.begv_byte || pos_byte >= b.zv_byte {
                return Ok(Qnil);
            }
        } else if it.heap.is_marker(pos) {
            pos_byte = it.marker_byte_position(pos)?;
            let b = cur(it);
            if pos_byte < b.begv_byte || pos_byte >= b.zv_byte {
                return Ok(Qnil);
            }
        } else {
            let p = fix_position(it, pos)?;
            let b = cur(it);
            if !(b.begv.0 as i64 <= p && p < b.zv.0 as i64) {
                return Ok(Qnil);
            }
            pos_byte = b.charpos_to_bytepos(CharPos(p as usize));
        }
        Ok(fix(cur(it).fetch_char(pos_byte) as usize))
    }
}

eval::defsubr! {
    /// C: `Fchar_before`.
    S_CHAR_BEFORE = "char-before", min 0;
    fn f_char_before(it, arg0) -> eval::EvalResult {
        let mut pos = arg0;
        let mut pos_byte = BytePos(0);
        if pos.is_nil() {
            pos_byte = cur(it).pt_byte;
            pos = cur(it).pt.lisp();
        }
        if it.heap.is_marker(pos) {
            pos_byte = it.marker_byte_position(pos)?;
            let b = cur(it);
            if pos_byte <= b.begv_byte || pos_byte > b.zv_byte {
                return Ok(Qnil);
            }
        } else {
            let p = fix_position(it, pos)?;
            let b = cur(it);
            if !((b.begv.0 as i64) < p && p <= b.zv.0 as i64) {
                return Ok(Qnil);
            }
            if pos_byte == BytePos(0) || arg0.is_fixnum() {
                pos_byte = b.charpos_to_bytepos(CharPos(p as usize));
            }
        }
        let b = cur(it);
        if b.multibyte() {
            let p = pos_byte - b.text.prev_char_len(pos_byte);
            Ok(fix(b.fetch_char(p) as usize))
        } else {
            Ok(fix(b.text.fetch_byte(pos_byte - 1) as usize))
        }
    }
}

// ----------------------------------------------------------------------
// Insertion commands.
// ----------------------------------------------------------------------

/// C: `general_insert_function`.
fn general_insert_function(
    it: &mut Interp,
    insert_func: fn(&mut Interp, &[u8]) -> R,
    insert_from_string_func: fn(&mut Interp, LispObject, usize, usize, usize, usize, bool) -> R,
    inherit: bool,
    args: &[LispObject],
) -> R {
    for &val in args {
        if it.characterp(val) {
            let c = val.xfixnum() as u32;
            let mut s = Vec::new();
            if cur(it).multibyte() {
                character::char_string(c, &mut s);
            } else {
                s.push(character::char_to_byte8(c));
            }
            insert_func(it, &s)?;
        } else if val.is_string() {
            let (nchars, nbytes) = {
                let st = it.heap.string(val);
                (st.nchars(), st.nbytes())
            };
            insert_from_string_func(it, val, 0, 0, nchars, nbytes, inherit)?;
        } else {
            return Err(it.wrong_type_argument(Qchar_or_string_p, val));
        }
    }
    Ok(())
}

eval::defsubr! {
    S_INSERT = "insert", min 0;
    fn f_insert(it, &rest a) -> eval::EvalResult {
        general_insert_function(it, insert, insert_from_string, false, a)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    S_INSERT_AND_INHERIT = "insert-and-inherit", min 0;
    fn f_insert_and_inherit(it, &rest a) -> eval::EvalResult {
        general_insert_function(it, insert_and_inherit, insert_from_string, true, a)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    S_INSERT_BEFORE_MARKERS = "insert-before-markers", min 0;
    fn f_insert_before_markers(it, &rest a) -> eval::EvalResult {
        general_insert_function(
            it,
            insert_before_markers,
            insert_from_string_before_markers,
            false,
            a,
        )?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    S_INSERT_BEFORE_MARKERS_AND_INHERIT = "insert-before-markers-and-inherit", min 0;
    fn f_insert_before_markers_and_inherit(it, &rest a) -> eval::EvalResult {
        general_insert_function(
            it,
            insert_before_markers_and_inherit,
            insert_from_string_before_markers,
            true,
            a,
        )?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Finsert_char`.
    S_INSERT_CHAR = "insert-char", min 1;
    fn f_insert_char(it, character, count, inherit) -> eval::EvalResult {
        let c = it.check_character(character)?;
        let count = if count.is_nil() {
            1
        } else {
            it.check_fixnum(count)?
        };
        let mut s = Vec::new();
        if cur(it).multibyte() {
            character::char_string(c, &mut s);
        } else {
            s.push(c as u8);
        }
        let len = s.len();
        if count <= 0 {
            return Ok(Qnil);
        }
        if ((BUF_BYTES_MAX / len) as i64) < count {
            return Err(it.error("Maximum buffer size exceeded"));
        }
        let n = count as usize * len;
        // C inserts in chunks of at most 4000 bytes.
        let stringlen = n.min(4000 - 4000 % len);
        let chunk: Vec<u8> = s.iter().cycle().take(stringlen).copied().collect();
        let mut n = n;
        while n > stringlen {
            if inherit.is_nil() {
                insert(it, &chunk)?;
            } else {
                insert_and_inherit(it, &chunk)?;
            }
            n -= stringlen;
        }
        if inherit.is_nil() {
            insert(it, &chunk[..n])?;
        } else {
            insert_and_inherit(it, &chunk[..n])?;
        }
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Finsert_byte`.
    S_INSERT_BYTE = "insert-byte", min 2;
    fn f_insert_byte(it, arg0, count, inherit) -> eval::EvalResult {
        let mut byte = arg0;
        let n = it.check_fixnum(byte)?;
        if !(0..=255).contains(&n) {
            return Err(it.args_out_of_range_3(byte, fix(0), fix(255)));
        }
        if n >= 128 && cur(it).multibyte() {
            byte = fix(character::byte8_to_char(n as u8) as usize);
        }
        f_insert_char(it, &[byte, count, inherit])
    }
}

// ----------------------------------------------------------------------
// Substrings.
// ----------------------------------------------------------------------

/// C: `make_buffer_string_both` — the text of [START, END) as a string
/// (text properties: later).
pub fn make_buffer_string_both(
    it: &mut Interp,
    start: CharPos,
    start_byte: BytePos,
    end: CharPos,
    end_byte: BytePos,
    _props: bool,
) -> LispObject {
    let (bytes, mb) = {
        let b = cur(it);
        (b.text.copy_bytes(start_byte, end_byte), b.multibyte())
    };
    if mb {
        it.heap.make_multibyte_string(bytes, end - start)
    } else {
        it.heap.make_unibyte_string(&bytes)
    }
}

/// C: `make_buffer_string`.
pub fn make_buffer_string(
    it: &mut Interp,
    start: CharPos,
    end: CharPos,
    props: bool,
) -> LispObject {
    let start_byte = cur(it).charpos_to_bytepos(start);
    let end_byte = cur(it).charpos_to_bytepos(end);
    make_buffer_string_both(it, start, start_byte, end, end_byte, props)
}

/// C: `validate_region`, src/buffer.c — two positions in order, within
/// the accessible region.
pub fn validate_region(
    it: &mut Interp,
    b: LispObject,
    e: LispObject,
) -> Result<(CharPos, CharPos), Unwind> {
    let mut beg = fix_position(it, b)?;
    let mut end = fix_position(it, e)?;
    if end < beg {
        std::mem::swap(&mut beg, &mut end);
    }
    let (begv, zv) = (cur(it).begv.0 as i64, cur(it).zv.0 as i64);
    if !(begv <= beg && end <= zv) {
        let cb = it.current_buffer;
        return Err(it.args_out_of_range_3(cb, b, e));
    }
    Ok((CharPos(beg as usize), CharPos(end as usize)))
}

eval::defsubr! {
    S_BUFFER_SUBSTRING = "buffer-substring", min 2;
    fn f_buffer_substring(it, start, end) -> eval::EvalResult {
        let (b, e) = validate_region(it, start, end)?;
        Ok(make_buffer_string(it, b, e, true))
    }
}

eval::defsubr! {
    S_BUFFER_SUBSTRING_NO_PROPERTIES = "buffer-substring-no-properties", min 2;
    fn f_buffer_substring_no_properties(it, start, end) -> eval::EvalResult {
        let (b, e) = validate_region(it, start, end)?;
        Ok(make_buffer_string(it, b, e, false))
    }
}

eval::defsubr! {
    S_BUFFER_STRING = "buffer-string", min 0;
    fn f_buffer_string(it) -> eval::EvalResult {
        let (begv, begv_byte, zv, zv_byte) = {
            let b = cur(it);
            (b.begv, b.begv_byte, b.zv, b.zv_byte)
        };
        Ok(make_buffer_string_both(
            it, begv, begv_byte, zv, zv_byte, true,
        ))
    }
}

eval::defsubr! {
    /// C: `Finsert_buffer_substring`.
    S_INSERT_BUFFER_SUBSTRING = "insert-buffer-substring", min 1;
    fn f_insert_buffer_substring(it, buffer, start, end) -> eval::EvalResult {
        let bp = get_buffer(it, buffer)?;
        if bp.is_nil() {
            return Err(nsberror(it, buffer));
        }
        if !it.heap.is_live_buffer(bp) {
            return Err(it.error("Selecting deleted buffer"));
        }
        let (bbegv, bzv) = (buf(it, bp).begv.0 as i64, buf(it, bp).zv.0 as i64);
        let mut b = if start.is_nil() {
            bbegv
        } else {
            fix_position(it, start)?
        };
        let mut e = if end.is_nil() {
            bzv
        } else {
            fix_position(it, end)?
        };
        if b > e {
            std::mem::swap(&mut b, &mut e);
        }
        if !(bbegv <= b && e <= bzv) {
            return Err(it.args_out_of_range(start, end));
        }
        // C: update_buffer_properties (buffer-access-fontify-functions) —
        // runs only when that variable is non-nil (later).
        insert_from_buffer(it, bp, CharPos(b as usize), (e - b) as usize, false)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Fcompare_buffer_substrings` (the case table translation arrives
    /// with char-tables; `case-fold-search` is honored as ASCII folding).
    S_COMPARE_BUFFER_SUBSTRINGS = "compare-buffer-substrings", min 6;
    fn f_compare_buffer_substrings(it, buffer1, start1, end1, buffer2, start2, end2) -> eval::EvalResult {
        let case_fold = !it.var(Qcase_fold_search).is_nil();
        let mut bufs = [Qnil; 2];
        let mut ranges = [(CharPos(0), CharPos(0)); 2];
        for (k, (buffer, start, end)) in [(buffer1, start1, end1), (buffer2, start2, end2)]
            .into_iter()
            .enumerate()
        {
            let bp = if buffer.is_nil() {
                it.current_buffer
            } else {
                let b = get_buffer(it, buffer)?;
                if b.is_nil() {
                    return Err(nsberror(it, buffer));
                }
                if !it.heap.is_live_buffer(b) {
                    return Err(it.error("Selecting deleted buffer"));
                }
                b
            };
            let (bbegv, bzv) = (buf(it, bp).begv.0 as i64, buf(it, bp).zv.0 as i64);
            let mut begp = if start.is_nil() {
                bbegv
            } else {
                fix_position(it, start)?
            };
            let mut endp = if end.is_nil() {
                bzv
            } else {
                fix_position(it, end)?
            };
            if begp > endp {
                std::mem::swap(&mut begp, &mut endp);
            }
            if !(bbegv <= begp && begp <= endp && endp <= bzv) {
                return Err(it.args_out_of_range(start, end));
            }
            bufs[k] = bp;
            ranges[k] = (CharPos(begp as usize), CharPos(endp as usize));
        }
        let (mut i1, endp1) = ranges[0];
        let (mut i2, endp2) = ranges[1];
        let mut i1_byte = buf(it, bufs[0]).charpos_to_bytepos(i1);
        let mut i2_byte = buf(it, bufs[1]).charpos_to_bytepos(i2);
        let mut chars: i64 = 0;
        while i1 < endp1 && i2 < endp2 {
            let mut c1;
            let mut c2;
            {
                let b1 = buf(it, bufs[0]);
                if b1.multibyte() {
                    c1 = b1.text.fetch_multibyte_char(i1_byte);
                    i1_byte += b1.text.next_char_len(i1_byte);
                } else {
                    // Unibyte: the character position is the byte position.
                    c1 = character::make_char_multibyte(u32::from(b1.text.fetch_byte(BytePos(i1.0))));
                }
                i1 += 1;
            }
            {
                let b2 = buf(it, bufs[1]);
                if b2.multibyte() {
                    c2 = b2.text.fetch_multibyte_char(i2_byte);
                    i2_byte += b2.text.next_char_len(i2_byte);
                } else {
                    c2 = character::make_char_multibyte(u32::from(b2.text.fetch_byte(BytePos(i2.0))));
                }
                i2 += 1;
            }
            if case_fold {
                // Stopgap for char_table_translate through the case canon
                // table: ASCII only.
                if c1 < 128 {
                    c1 = (c1 as u8).to_ascii_lowercase() as u32;
                }
                if c2 < 128 {
                    c2 = (c2 as u8).to_ascii_lowercase() as u32;
                }
            }
            if c1 != c2 {
                return Ok(LispObject::from_fixnum(if c1 < c2 {
                    -1 - chars
                } else {
                    chars + 1
                }));
            }
            chars += 1;
        }
        // The strings match as far as they go. If one is shorter, that one
        // is less.
        if chars < (endp1 - ranges[0].0) as i64 {
            Ok(LispObject::from_fixnum(chars + 1))
        } else if chars < (endp2 - ranges[1].0) as i64 {
            Ok(LispObject::from_fixnum(-chars - 1))
        } else {
            Ok(fix(0))
        }
    }
}

/// C: `subst_char_in_region_unwind` / `_1`.
fn subst_char_in_region_unwind(it: &mut Interp, arg: LispObject) {
    cur_mut(it).set_bvar(BufferSlot::UndoList, arg);
}
fn subst_char_in_region_unwind_1(it: &mut Interp, arg: LispObject) {
    cur_mut(it).set_bvar(BufferSlot::Filename, arg);
}

eval::defsubr! {
    /// C: `Fsubst_char_in_region` — the specpdl entries it records are
    /// unwound on every exit (C: the error longjmp unbinds them).
    S_SUBST_CHAR_IN_REGION = "subst-char-in-region", min 4;
    fn f_subst_char_in_region(it, start, end, fromchar, tochar, noundo) -> eval::EvalResult {
        it.with_unwind(|it| subst_char_in_region_body(it, start, end, fromchar, tochar, noundo))
    }
}

fn subst_char_in_region_body(
    it: &mut Interp,
    mut start: LispObject,
    mut end: LispObject,
    fromchar: LispObject,
    tochar: LispObject,
    noundo: LispObject,
) -> eval::EvalResult {
    // Keep track of the first change in the buffer: if 0 we haven't found
    // it yet; if < 0 we've found it and we've run the before-change-
    // function; if > 0 we've actually performed it and the value is its
    // position.
    let mut changed: i64 = 0;
    let multibyte_p = cur(it).multibyte();
    let mut last_changed = CharPos(0);
    'restart: loop {
        let (s, e) = validate_region(it, start, end)?;
        start = s.lisp();
        end = e.lisp();
        let fromc = it.check_character(fromchar)?;
        let toc = it.check_character(tochar)?;
        let (mut fromstr, mut tostr) = (Vec::new(), Vec::new());
        let len;
        let mut maybe_byte_combining = 0; // 1 after, 3 both
        if multibyte_p {
            character::char_string(fromc, &mut fromstr);
            character::char_string(toc, &mut tostr);
            len = fromstr.len();
            if tostr.len() != len {
                return Err(
                    it.error("Characters in `subst-char-in-region' have different byte-lengths")
                );
            }
            if !character::ascii_char_p(u32::from(tostr[0])) {
                // If *TOSTR is in the range 0x80..0x9F and TOCHAR is not a
                // complete multibyte character, it may be combined with
                // the after bytes. If it is in the range 0xA0..0xFF, it
                // may be combined with the before and after bytes.
                if tostr[0] & 0xC0 == 0x80 {
                    maybe_byte_combining = 3;
                } else if character::bytes_by_char_head(tostr[0]) > len {
                    maybe_byte_combining = 1;
                }
            }
        } else {
            len = 1;
            fromstr.push(fromc as u8);
            tostr.push(toc as u8);
        }
        let mut pos = s;
        let mut pos_byte = cur(it).charpos_to_bytepos(pos);
        let end_byte = cur(it).charpos_to_bytepos(e);
        let mut stop = end_byte;
        // If we don't want undo, turn off putting stuff on the list.
        // That's faster than getting rid of things, and it prevents even
        // the entry for a first change. Also inhibit locking the file.
        if changed == 0 && !noundo.is_nil() {
            let undo = cur(it).bvar(BufferSlot::UndoList);
            it.record_unwind_protect(subst_char_in_region_unwind, undo);
            cur_mut(it).set_bvar(BufferSlot::UndoList, Qt);
            // Don't do file-locking.
            let fname = cur(it).bvar(BufferSlot::Filename);
            it.record_unwind_protect(subst_char_in_region_unwind_1, fname);
            cur_mut(it).set_bvar(BufferSlot::Filename, Qnil);
        }
        let gpt_byte = cur(it).text.gpt_byte;
        if pos_byte < gpt_byte {
            stop = stop.min(gpt_byte);
        }
        loop {
            let mut pos_byte_next = pos_byte;
            if pos_byte >= stop {
                if pos_byte >= end_byte {
                    break;
                }
                stop = end_byte;
            }
            let here: Vec<u8> = {
                let t = &cur(it).text;
                t.copy_bytes(
                    pos_byte,
                    (pos_byte + character::MAX_MULTIBYTE_LENGTH).min(t.z_byte),
                )
            };
            if multibyte_p {
                pos_byte_next += cur(it).text.next_char_len(pos_byte_next);
            } else {
                pos_byte_next += 1;
            }
            if pos_byte_next - pos_byte == len && here[..len] == fromstr[..] {
                if changed < 0 {
                    // We've already seen this and run the before-change-
                    // function; this time we only need to record the
                    // actual position.
                    changed = pos.0 as i64;
                } else if changed == 0 {
                    changed = -1;
                    modify_text(it, pos, e)?;
                    if !noundo.is_nil() {
                        let b = cur_mut(it);
                        let m = b.text.modiff;
                        if b.text.save_modiff == m - 1 {
                            b.text.save_modiff = m;
                        }
                        if b.auto_save_modified == m - 1 {
                            b.auto_save_modified = m;
                        }
                    }
                    // The before-change-function may have moved the gap or
                    // even modified the buffer so we should start over.
                    continue 'restart;
                }
                // Take care of the case where the new character combines
                // with neighboring bytes.
                let combines = maybe_byte_combining != 0 && {
                    let t = &cur(it).text;
                    let after_not_head =
                        pos_byte_next < t.z_byte && t.fetch_byte(pos_byte_next) & 0xC0 == 0x80;
                    if maybe_byte_combining == 1 {
                        after_not_head
                    } else {
                        after_not_head
                            || (pos_byte > BEG_BYTE
                                && !character::ascii_char_p(u32::from(t.fetch_byte(pos_byte - 1))))
                    }
                };
                if combines {
                    let tem = cur(it).bvar(BufferSlot::UndoList);
                    // Make a multibyte string containing this single
                    // character.
                    let string = it.heap.make_multibyte_string(tostr.clone(), 1);
                    // replace_range is less efficient, because it moves the
                    // gap, but it handles combining correctly.
                    it.with_root(tem, |it| {
                        replace_range(it, pos, pos + 1, string, false, false, true, false, false)
                    })?;
                    pos_byte_next = cur(it).charpos_to_bytepos(pos);
                    if pos_byte_next > pos_byte {
                        // Before combining happened. We should not
                        // increment POS. So, to cancel the later increment
                        // of POS, decrease it now.
                        pos -= 1;
                    } else {
                        pos_byte_next += cur(it).text.next_char_len(pos_byte_next);
                    }
                    if !noundo.is_nil() {
                        cur_mut(it).set_bvar(BufferSlot::UndoList, tem);
                    }
                } else {
                    if noundo.is_nil() {
                        record_change(it, pos, 1);
                    }
                    for (i, &byte) in tostr.iter().enumerate() {
                        cur_mut(it).text.set_byte(pos_byte + i, byte);
                    }
                }
                last_changed = pos + 1;
            }
            pos_byte = pos_byte_next;
            pos += 1;
        }
        break;
    }
    if changed > 0 {
        let c = CharPos(changed as usize);
        signal_after_change(it, c, last_changed - c, last_changed - c)?;
        // C: update_compositions (later).
    }
    Ok(Qnil)
}

// ----------------------------------------------------------------------
// Deletion commands.
// ----------------------------------------------------------------------

eval::defsubr! {
    S_DELETE_REGION = "delete-region", min 2;
    fn f_delete_region(it, start, end) -> eval::EvalResult {
        let (s, e) = validate_region(it, start, end)?;
        del_range(it, s, e)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    S_DELETE_AND_EXTRACT_REGION = "delete-and-extract-region", min 2;
    fn f_delete_and_extract_region(it, start, end) -> eval::EvalResult {
        let (s, e) = validate_region(it, start, end)?;
        if s == e {
            return Ok(it.heap.make_unibyte_string(b""));
        }
        del_range_1(it, s.0 as i64, e.0 as i64, true, true)
    }
}

// ----------------------------------------------------------------------
// Narrowing and labeled restrictions.
// ----------------------------------------------------------------------

fn labeled_restrictions(it: &Interp) -> LispObject {
    it.global(g().labeled_restrictions)
}

/// C: `labeled_restrictions_add`.
fn labeled_restrictions_add(it: &mut Interp, buf: LispObject, restrictions: LispObject) -> R {
    let entry = it.heap.list(&[buf, restrictions]);
    let l1 = it.heap.list(&[entry]);
    let old = labeled_restrictions(it);
    let new = it.fnconc(&[l1, old])?;
    it.set_global(g().labeled_restrictions, new);
    Ok(())
}

/// C: `labeled_restrictions_remove`.
fn labeled_restrictions_remove(it: &mut Interp, buf: LispObject) -> R {
    let all = labeled_restrictions(it);
    let entry = it.fassoc(buf, all, Qnil)?;
    let new = it.fdelq(entry, all)?;
    it.set_global(g().labeled_restrictions, new);
    Ok(())
}

/// C: `labeled_restrictions_get_bound` — the BEGV (or ZV) marker of the
/// innermost (or OUTERMOST) labeled restriction of BUF.
fn labeled_restrictions_get_bound(
    it: &mut Interp,
    buf: LispObject,
    begv: bool,
    outermost: bool,
) -> LispObject {
    if !it.heap.is_live_buffer(buf) {
        return Qnil;
    }
    let all = labeled_restrictions(it);
    let restrictions = it.assq_no_quit(buf, all);
    if restrictions.is_nil() {
        return Qnil;
    }
    let restrictions = it.heap.car(it.heap.cdr(restrictions));
    let bounds = if outermost {
        let outer = it.global(g().outermost_restriction);
        it.heap.cdr(it.assq_no_quit(outer, restrictions))
    } else {
        it.heap.cdr(it.heap.car(restrictions))
    };
    if begv {
        it.heap.car(bounds)
    } else {
        it.heap.car(it.heap.cdr(bounds))
    }
}

/// C: `labeled_restrictions_peek_label`.
fn labeled_restrictions_peek_label(it: &mut Interp, buf: LispObject) -> LispObject {
    if !it.heap.is_live_buffer(buf) {
        return Qnil;
    }
    let all = labeled_restrictions(it);
    let restrictions = it.assq_no_quit(buf, all);
    if restrictions.is_nil() {
        return Qnil;
    }
    let inner = it.heap.car(it.heap.cdr(restrictions));
    it.heap.car(it.heap.car(inner))
}

/// C: `labeled_restrictions_push`.
fn labeled_restrictions_push(it: &mut Interp, buf: LispObject, restriction: LispObject) -> R {
    let all = labeled_restrictions(it);
    let restrictions = it.assq_no_quit(buf, all);
    if restrictions.is_nil() {
        let l = it.heap.list(&[restriction]);
        labeled_restrictions_add(it, buf, l)
    } else {
        let l1 = it.heap.list(&[restriction]);
        let old = it.heap.car(it.heap.cdr(restrictions));
        let joined = it.fnconc(&[l1, old])?;
        let new = it.heap.list(&[joined]);
        it.heap.set_cdr(restrictions, new);
        Ok(())
    }
}

/// C: `labeled_restrictions_pop`.
fn labeled_restrictions_pop(it: &mut Interp, buf: LispObject) -> R {
    let all = labeled_restrictions(it);
    let restrictions = it.assq_no_quit(buf, all);
    if restrictions.is_nil() {
        return Ok(());
    }
    let outer = it.global(g().outermost_restriction);
    if labeled_restrictions_peek_label(it, buf) == outer {
        labeled_restrictions_remove(it, buf)
    } else {
        let rest = it.heap.cdr(it.heap.car(it.heap.cdr(restrictions)));
        let new = it.heap.list(&[rest]);
        it.heap.set_cdr(restrictions, new);
        Ok(())
    }
}

/// C: `labeled_restrictions_remove_in_current_buffer`.
pub fn labeled_restrictions_remove_in_current_buffer(it: &mut Interp) -> R {
    let b = it.current_buffer;
    labeled_restrictions_remove(it, b)
}

/// C: `labeled_restrictions_save`.
fn labeled_restrictions_save(it: &mut Interp) -> eval::EvalResult {
    let buf = it.current_buffer;
    let all = labeled_restrictions(it);
    let mut restrictions = it.assq_no_quit(buf, all);
    if !restrictions.is_nil() {
        restrictions = it.heap.car(it.heap.cdr(restrictions));
    }
    let copy = it.fcopy_sequence(restrictions)?;
    Ok(it.heap.cons(buf, copy))
}

/// C: `labeled_restrictions_restore`.
fn labeled_restrictions_restore(it: &mut Interp, buf_and_restrictions: LispObject) -> R {
    let buf = it.heap.car(buf_and_restrictions);
    let restrictions = it.heap.cdr(buf_and_restrictions);
    labeled_restrictions_remove(it, buf)?;
    if !restrictions.is_nil() {
        labeled_restrictions_add(it, buf, restrictions)?;
    }
    Ok(())
}

/// C: `Fwiden`.
pub fn widen(it: &mut Interp) -> R {
    let buf = it.current_buffer;
    let label = labeled_restrictions_peek_label(it, buf);
    if label.is_nil() {
        let b = cur_mut(it);
        if BEG != b.begv || b.text.z != b.zv {
            b.clip_changed = true;
        }
        b.begv = BEG;
        b.begv_byte = BEG_BYTE;
        b.zv = b.text.z;
        b.zv_byte = b.text.z_byte;
    } else {
        let begv = labeled_restrictions_get_bound(it, buf, true, false);
        let zv = labeled_restrictions_get_bound(it, buf, false, false);
        let begv_charpos = it.marker_position(begv)?;
        let zv_charpos = it.marker_position(zv)?;
        let begv_byte = it.marker_byte_position(begv)?;
        let zv_byte = it.marker_byte_position(zv)?;
        let b = cur_mut(it);
        if begv_charpos != b.begv || zv_charpos != b.zv {
            b.clip_changed = true;
        }
        b.begv = begv_charpos;
        b.begv_byte = begv_byte;
        b.zv = zv_charpos;
        b.zv_byte = zv_byte;
        // If the only remaining bounds in labeled_restrictions for
        // current_buffer are the bounds that were set by the user, no
        // labeled restriction is in effect in current_buffer anymore:
        // remove it from the labeled_restrictions alist.
        let outer = it.global(g().outermost_restriction);
        if label == outer {
            labeled_restrictions_pop(it, buf)?;
        }
    }
    // C: invalidate_current_column (indentation: Phase 4).
    Ok(())
}

eval::defsubr! {
    S_WIDEN = "widen", min 0;
    fn f_widen(it) -> eval::EvalResult {
        widen(it)?;
        Ok(Qnil)
    }
}

/// C: `Fnarrow_to_region`.
pub fn narrow_to_region(it: &mut Interp, start: LispObject, end: LispObject) -> R {
    let mut s = fix_position(it, start)?;
    let mut e = fix_position(it, end)?;
    if e < s {
        std::mem::swap(&mut s, &mut e);
    }
    let z = cur(it).text.z.0 as i64;
    if !(BEG.0 as i64 <= s && s <= e && e <= z) {
        return Err(it.args_out_of_range(start, end));
    }
    let buf = it.current_buffer;
    if !labeled_restrictions_peek_label(it, buf).is_nil() {
        // Limit the start and end positions to those of the innermost
        // labeled restriction.
        let begv = labeled_restrictions_get_bound(it, buf, true, false);
        let zv = labeled_restrictions_get_bound(it, buf, false, false);
        let begv_charpos = it.marker_position(begv)?.0 as i64;
        let zv_charpos = it.marker_position(zv)?.0 as i64;
        s = s.max(begv_charpos).min(zv_charpos);
        e = e.max(begv_charpos).min(zv_charpos);
    }
    let (s, e) = (CharPos(s as usize), CharPos(e as usize));
    {
        let b = cur_mut(it);
        if b.begv != s || b.zv != e {
            b.clip_changed = true;
        }
        b.begv = s;
        b.begv_byte = b.charpos_to_bytepos(s);
        b.zv = e;
        b.zv_byte = b.charpos_to_bytepos(e);
    }
    let pt = cur(it).pt;
    if pt < s {
        set_point(it, s);
    }
    if e < pt {
        set_point(it, e);
    }
    Ok(())
}

eval::defsubr! {
    S_NARROW_TO_REGION = "narrow-to-region", min 2;
    fn f_narrow_to_region(it, start, end) -> eval::EvalResult {
        narrow_to_region(it, start, end)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Finternal__labeled_narrow_to_region`.
    S_INTERNAL_LABELED_NARROW_TO_REGION = "internal--labeled-narrow-to-region", min 3;
    fn f_internal_labeled_narrow_to_region(it, start, end, label) -> eval::EvalResult {
        let buf = it.current_buffer;
        let outer = it.global(g().outermost_restriction);
        let pmin = f_point_min_marker(it, &[])?;
        let pmax = f_point_max_marker(it, &[])?;
        let outermost_restriction = it.heap.list(&[outer, pmin, pmax]);
        narrow_to_region(it, start, end)?;
        if labeled_restrictions_peek_label(it, buf).is_nil() {
            labeled_restrictions_push(it, buf, outermost_restriction)?;
        }
        let pmin = f_point_min_marker(it, &[])?;
        let pmax = f_point_max_marker(it, &[])?;
        let r = it.heap.list(&[label, pmin, pmax]);
        labeled_restrictions_push(it, buf, r)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Finternal__labeled_widen`.
    S_INTERNAL_LABELED_WIDEN = "internal--labeled-widen", min 1;
    fn f_internal_labeled_widen(it, label) -> eval::EvalResult {
        let buf = it.current_buffer;
        if labeled_restrictions_peek_label(it, buf) == label {
            labeled_restrictions_pop(it, buf)?;
        }
        widen(it)?;
        Ok(Qnil)
    }
}

/// C: `save_restriction_save_1`.
fn save_restriction_save_1(it: &mut Interp) -> LispObject {
    let (begv, zv, z, begv_byte, zv_byte) = {
        let b = cur(it);
        (b.begv, b.zv, b.text.z, b.begv_byte, b.zv_byte)
    };
    if begv == BEG && zv == z {
        // The common case that the buffer isn't narrowed. We return just
        // the buffer object, which save_restriction_restore recognizes as
        // meaning `no restriction'.
        return it.current_buffer;
    }
    // We have to save a restriction, so return a pair of markers, one for
    // the beginning and one for the end.
    let cb = it.current_buffer;
    let beg = build_marker(it, cb, begv, begv_byte);
    let end = build_marker(it, cb, zv, zv_byte);
    // END must move forward if text is inserted at its exact location.
    it.heap.marker_mut(end).expect("marker").insertion_type = true;
    it.heap.cons(beg, end)
}

/// C: `save_restriction_restore_1`.
fn save_restriction_restore_1(it: &mut Interp, data: LispObject) {
    let buffer = if data.is_cons() {
        let m = it.heap.car(data);
        marker_buffer(it, m)
    } else {
        data
    };
    // C: switch to BUF when it keeps PT/BEGV/ZV in markers (indirect
    // buffers: later).
    if data.is_cons() {
        // A pair of marks bounding a saved restriction.
        let (beg_m, end_m) = (it.heap.car(data), it.heap.cdr(data));
        let beg = *it.heap.marker(beg_m).expect("marker");
        let end = *it.heap.marker(end_m).expect("marker");
        if !buffer.is_nil() {
            let b = buf_mut(it, buffer);
            if beg.charpos != b.begv || end.charpos != b.zv {
                // The restriction has changed from the saved one, so
                // restore the saved restriction.
                let pt = b.pt;
                b.begv = beg.charpos;
                b.begv_byte = beg.bytepos;
                b.zv = end.charpos;
                b.zv_byte = end.bytepos;
                if pt < beg.charpos || pt > end.charpos {
                    // The point is outside the new visible range, move it
                    // inside.
                    b.pt = clip_char(beg.charpos, pt.0 as i64, end.charpos);
                    b.pt_byte = clip_byte(beg.bytepos, b.pt_byte.0 as i64, end.bytepos);
                }
                b.clip_changed = true; // Remember that the narrowing changed.
            }
        }
        // Detach the markers, and free the cons instead of waiting for GC.
        detach_marker(it, beg_m);
        detach_marker(it, end_m);
    } else if !buffer.is_nil() {
        // A buffer, which means that there was no old restriction.
        let b = buf_mut(it, buffer);
        if b.begv != BEG || b.zv != b.text.z {
            // The buffer has been narrowed, get rid of the narrowing.
            b.begv = BEG;
            b.begv_byte = BEG_BYTE;
            b.zv = b.text.z;
            b.zv_byte = b.text.z_byte;
            b.clip_changed = true;
        }
    }
    // C: invalidate_current_column (Phase 4).
}

/// C: `save_restriction_save`.
fn save_restriction_save(it: &mut Interp) -> eval::EvalResult {
    let restriction = save_restriction_save_1(it);
    let labeled = labeled_restrictions_save(it)?;
    Ok(it.heap.cons(restriction, labeled))
}

/// C: `save_restriction_restore` — the unwind function.
fn save_restriction_restore(it: &mut Interp, data: LispObject) {
    let labeled = it.heap.cdr(data);
    // Restoring the labeled restrictions only manipulates lists.
    let _ = labeled_restrictions_restore(it, labeled);
    let r = it.heap.car(data);
    save_restriction_restore_1(it, r);
}

eval::defspecial! {
    /// C: `Fsave_restriction` (UNEVALLED).
    S_SAVE_RESTRICTION = "save-restriction", min 0;
    fn f_save_restriction(it, body) -> eval::EvalResult {
        it.with_unwind(|it| {
            let data = save_restriction_save(it)?;
            it.record_unwind_protect(save_restriction_restore, data);
            it.progn(body)
        })
    }
}

// ----------------------------------------------------------------------
// Excursions.
// ----------------------------------------------------------------------

/// C: `save_excursion_restore` — the unwind of `save-excursion`: go back
/// to the saved buffer and point (the window part needs windows).
fn save_excursion_restore(it: &mut Interp, marker: LispObject) {
    let buffer = marker_buffer(it, marker);
    // If we're unwinding to top level, saved buffer may be deleted. This
    // means that all of its markers are unchained and so BUFFER is nil.
    if buffer.is_nil() {
        return;
    }
    if set_buffer(it, buffer).is_err() {
        return;
    }
    // Point marker.
    let _ = f_goto_char(it, &[marker]);
    unchain_marker(it, marker);
}

/// C: `record_unwind_protect_excursion` — `save_excursion_save`.
pub fn record_unwind_protect_excursion(it: &mut Interp) -> R {
    let marker = f_point_marker(it, &[])?;
    it.record_unwind_protect(save_excursion_restore, marker);
    Ok(())
}

eval::defspecial! {
    /// C: `Fsave_excursion` (UNEVALLED).
    S_SAVE_EXCURSION = "save-excursion", min 0;
    fn f_save_excursion(it, body) -> eval::EvalResult {
        it.with_unwind(|it| {
            record_unwind_protect_excursion(it)?;
            it.progn(body)
        })
    }
}

eval::defspecial! {
    /// C: `Fsave_current_buffer` (UNEVALLED).
    S_SAVE_CURRENT_BUFFER = "save-current-buffer", min 0;
    fn f_save_current_buffer(it, body) -> eval::EvalResult {
        it.with_unwind(|it| {
            record_unwind_current_buffer(it);
            it.progn(body)
        })
    }
}

// ----------------------------------------------------------------------
// Line positions.
// ----------------------------------------------------------------------

/// C: `bol` — the beginning of line N (relative), as (charpos, count).
fn bol(it: &mut Interp, n: LispObject) -> Result<(CharPos, i64), Unwind> {
    let count = if n.is_nil() {
        0
    } else if let Some(k) = n.as_fixnum() {
        clip_to_bounds(-(BUF_BYTES_MAX as i64), k - 1, BUF_BYTES_MAX as i64)
    } else {
        it.check_integer(n)?;
        if it.heap.bignum(n).is_some_and(|b| !num_negative(b)) {
            BUF_BYTES_MAX as i64
        } else {
            -(BUF_BYTES_MAX as i64)
        }
    };
    let (charpos, _bytepos, _counted) = scan_newline_from_point(it, count);
    Ok((charpos, count))
}

fn num_negative(b: &BigInt) -> bool {
    num_traits::Signed::is_negative(b)
}

/// C: `eol` — the end of line N.
fn eol(it: &mut Interp, n: LispObject) -> Result<CharPos, Unwind> {
    let count = if n.is_nil() {
        1
    } else if let Some(k) = n.as_fixnum() {
        clip_to_bounds(-(BUF_BYTES_MAX as i64), k, BUF_BYTES_MAX as i64)
    } else {
        it.check_integer(n)?;
        if it.heap.bignum(n).is_some_and(|b| !num_negative(b)) {
            BUF_BYTES_MAX as i64
        } else {
            -(BUF_BYTES_MAX as i64)
        }
    };
    let pt = cur(it).pt;
    let (pos, _) = find_before_next_newline(it, pt, None, count - i64::from(count <= 0));
    Ok(pos)
}

eval::defsubr! {
    S_POS_BOL = "pos-bol", min 0;
    fn f_pos_bol(it, n) -> eval::EvalResult {
        let (pos, _) = bol(it, n)?;
        Ok(pos.lisp())
    }
}

eval::defsubr! {
    S_POS_EOL = "pos-eol", min 0;
    fn f_pos_eol(it, n) -> eval::EvalResult {
        Ok(eol(it, n)?.lisp())
    }
}

eval::defsubr! {
    /// C: `Fconstrain_to_field`. Without `field` text properties (later) the
    /// property tests are all nil, so NEW-POS is returned unchanged, exactly
    /// as C does when no field is involved.
    S_CONSTRAIN_TO_FIELD = "constrain-to-field", min 2;
    fn f_constrain_to_field(it, new_pos, old_pos, _escape_from_edge, _only_in_line, _inhibit_capture_property) -> eval::EvalResult {
        let mut new_pos = new_pos;
        let mut orig_point = CharPos(0);
        if new_pos.is_nil() {
            // Use the current point, and afterwards, set it.
            orig_point = cur(it).pt;
            new_pos = orig_point.lisp();
        }
        let new_pos = fix(fix_position(it, new_pos)? as usize);
        let _old_pos = fix_position(it, old_pos)?;
        // C: the field tests via Fget_char_property — none without text
        // properties; the constraint branch therefore never runs.
        let _ = orig_point;
        Ok(new_pos)
    }
}

eval::defsubr! {
    S_LINE_BEGINNING_POSITION = "line-beginning-position", min 0;
    fn f_line_beginning_position(it, n) -> eval::EvalResult {
        let (charpos, count) = bol(it, n)?;
        let pt = cur(it).pt.lisp();
        // Return END constrained to the current input field.
        f_constrain_to_field(it, &[charpos.lisp(), pt, bool_to_lisp(count != 0), Qt, Qnil])
    }
}

eval::defsubr! {
    S_LINE_END_POSITION = "line-end-position", min 0;
    fn f_line_end_position(it, n) -> eval::EvalResult {
        let e = eol(it, n)?;
        let pt = cur(it).pt.lisp();
        f_constrain_to_field(it, &[e.lisp(), pt, Qnil, Qt, Qnil])
    }
}

/// Exposed for other crates needing a plain newline scan.
pub fn find_newline_pub(it: &Interp, start: CharPos, count: i64) -> CharPos {
    find_newline(it, start, None, None, None, count, true).0
}

/// C: the buffer-position part of `syms_of_editfns`.
pub fn syms_of_editfns(it: &mut Interp) {
    it.defvar_lisp(Qinhibit_field_text_motion, Qnil);
    it.defvar_lisp(Qbuffer_access_fontify_functions, Qnil);
    it.defvar_lisp(Qbuffer_access_fontified_property, Qnil);

    it.register_subrs(&[
        S_POINT,
        S_GOTO_CHAR,
        S_POINT_MIN,
        S_POINT_MAX,
        S_BUFFER_SIZE,
        S_REGION_BEGINNING,
        S_REGION_END,
        S_GAP_POSITION,
        S_GAP_SIZE,
        S_POSITION_BYTES,
        S_BYTE_TO_POSITION,
        S_FOLLOWING_CHAR,
        S_PRECEDING_CHAR,
        S_BOBP,
        S_EOBP,
        S_BOLP,
        S_EOLP,
        S_CHAR_AFTER,
        S_CHAR_BEFORE,
        S_INSERT,
        S_INSERT_AND_INHERIT,
        S_INSERT_BEFORE_MARKERS,
        S_INSERT_BEFORE_MARKERS_AND_INHERIT,
        S_INSERT_CHAR,
        S_INSERT_BYTE,
        S_BUFFER_SUBSTRING,
        S_BUFFER_SUBSTRING_NO_PROPERTIES,
        S_BUFFER_STRING,
        S_INSERT_BUFFER_SUBSTRING,
        S_COMPARE_BUFFER_SUBSTRINGS,
        S_SUBST_CHAR_IN_REGION,
        S_DELETE_REGION,
        S_DELETE_AND_EXTRACT_REGION,
        S_WIDEN,
        S_NARROW_TO_REGION,
        S_INTERNAL_LABELED_NARROW_TO_REGION,
        S_INTERNAL_LABELED_WIDEN,
        S_SAVE_RESTRICTION,
        S_SAVE_EXCURSION,
        S_SAVE_CURRENT_BUFFER,
        S_POS_BOL,
        S_LINE_BEGINNING_POSITION,
        S_POS_EOL,
        S_LINE_END_POSITION,
        S_CONSTRAIN_TO_FIELD,
    ]);
}
