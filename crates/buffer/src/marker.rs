//! C: src/marker.c (and `make-marker` from src/alloc.c, the `*-marker`
//! constructors from src/editfns.c).

use eval::Interp;
use eval::interp::Unwind;
use lisp_core::*;

use crate::{bool_to_lisp, buf, buf_mut, clip_to_bounds, cur, fix};

type R = Result<(), Unwind>;

/// C: `CHECK_MARKER`.
pub fn check_marker(it: &mut Interp, x: LispObject) -> R {
    if it.heap.is_marker(x) {
        Ok(())
    } else {
        Err(it.wrong_type_argument(Qmarkerp, x))
    }
}

/// C: `Fmake_marker`, src/alloc.c.
pub fn f_make_marker(it: &mut Interp, _a: &[LispObject]) -> eval::EvalResult {
    Ok(it.heap.make_marker())
}

/// C: `unchain_marker` — remove MARKER from its buffer's chain and make
/// it point nowhere.
pub fn unchain_marker(it: &mut Interp, marker: LispObject) {
    let b = match it.heap.marker(marker) {
        Some(m) => m.buffer,
        None => return,
    };
    if b.is_nil() {
        return;
    }
    if let Some(m) = it.heap.marker_mut(marker) {
        m.buffer = Qnil;
    }
    if let Some(buffer) = it.heap.buffer_mut(b)
        && let Some(i) = buffer.text.markers.iter().rposition(|&x| x == marker)
    {
        buffer.text.markers.remove(i);
    }
}

/// C: `attach_marker` — point MARKER at CHARPOS/BYTEPOS in B, adding it
/// to B's chain if it is not there already.
pub fn attach_marker(
    it: &mut Interp,
    marker: LispObject,
    b: LispObject,
    charpos: usize,
    bytepos: usize,
) {
    let old = it.heap.marker(marker).map(|m| m.buffer).unwrap_or(Qnil);
    {
        let m = it.heap.marker_mut(marker).expect("marker");
        m.charpos = charpos;
        m.bytepos = bytepos;
    }
    if old != b {
        unchain_marker(it, marker);
        it.heap.marker_mut(marker).expect("marker").buffer = b;
        // C: m->next = BUF_MARKERS (b); BUF_MARKERS (b) = m — newest at
        // the head, which is the end of our vector.
        buf_mut(it, b).text.markers.push(marker);
    }
}

/// C: `build_marker` — a new marker at CHARPOS/BYTEPOS in BUF.
pub fn build_marker(
    it: &mut Interp,
    buffer: LispObject,
    charpos: usize,
    bytepos: usize,
) -> LispObject {
    let m = it.heap.make_marker();
    attach_marker(it, m, buffer, charpos, bytepos);
    m
}

/// C: `live_buffer` — BUFFER (nil: the current buffer) if live.
fn live_buffer(it: &mut Interp, buffer: LispObject) -> Result<LispObject, Unwind> {
    let b = it.decode_buffer(buffer)?;
    Ok(if it.heap.is_live_buffer(b) { b } else { Qnil })
}

/// C: `set_marker_internal`.
pub fn set_marker_internal(
    it: &mut Interp,
    marker: LispObject,
    position: LispObject,
    buffer: LispObject,
    restricted: bool,
) -> eval::EvalResult {
    let b = live_buffer(it, buffer)?;
    check_marker(it, marker)?;
    let pos_marker = it.heap.marker(position).copied();
    // Set MARKER to point nowhere if BUFFER is dead, or POSITION is nil
    // or a marker points to nowhere.
    if position.is_nil() || pos_marker.is_some_and(|m| m.buffer.is_nil()) || b.is_nil() {
        unchain_marker(it, marker);
    } else if let Some(pm) = pos_marker
        && pm.buffer == b
        && it.heap.marker(marker).expect("marker").buffer == b
    {
        // Optimize the special case where we are copying the position of
        // an existing marker, and MARKER is already in the same buffer.
        let m = it.heap.marker_mut(marker).expect("marker");
        m.bytepos = pm.bytepos;
        m.charpos = pm.charpos;
    } else {
        let (charpos, mut bytepos): (i64, Option<usize>) = if let Some(n) = position.as_fixnum() {
            (n, None)
        } else if let Some(pm) = pos_marker {
            (pm.charpos as i64, Some(pm.bytepos))
        } else {
            return Err(it.wrong_type_argument(Qinteger_or_marker_p, position));
        };
        let (lo, hi, lo_b, hi_b) = {
            let bb = buf(it, b);
            if restricted {
                (bb.begv, bb.zv, bb.begv_byte, bb.zv_byte)
            } else {
                (BEG, bb.text.z, BEG_BYTE, bb.text.z_byte)
            }
        };
        let charpos = clip_to_bounds(lo as i64, charpos, hi as i64) as usize;
        // Don't believe BYTEPOS if it comes from a different buffer, since
        // that buffer might have a very different correspondence between
        // character and byte positions.
        if !pos_marker.is_some_and(|pm| pm.buffer == b) {
            bytepos = None;
        }
        let bytepos = match bytepos {
            None => buf(it, b).charpos_to_bytepos(charpos),
            Some(bp) => clip_to_bounds(lo_b as i64, bp as i64, hi_b as i64) as usize,
        };
        attach_marker(it, marker, b, charpos, bytepos);
    }
    Ok(marker)
}

/// C: `set_marker_restricted`.
pub fn set_marker_restricted(
    it: &mut Interp,
    marker: LispObject,
    position: LispObject,
    buffer: LispObject,
) -> eval::EvalResult {
    set_marker_internal(it, marker, position, buffer, true)
}

/// C: `set_marker_both`.
pub fn set_marker_both(
    it: &mut Interp,
    marker: LispObject,
    buffer: LispObject,
    charpos: usize,
    bytepos: usize,
) -> eval::EvalResult {
    let b = live_buffer(it, buffer)?;
    check_marker(it, marker)?;
    if !b.is_nil() {
        attach_marker(it, marker, b, charpos, bytepos);
    } else {
        unchain_marker(it, marker);
    }
    Ok(marker)
}

/// C: `detach_marker` — `(set-marker MARKER nil nil)`.
pub fn detach_marker(it: &mut Interp, marker: LispObject) {
    unchain_marker(it, marker);
}

/// C: `Fmarker_buffer`.
pub fn marker_buffer(it: &Interp, marker: LispObject) -> LispObject {
    it.heap.marker(marker).map(|m| m.buffer).unwrap_or(Qnil)
}

fn f_marker_buffer(it: &mut Interp, a: &[LispObject]) -> eval::EvalResult {
    check_marker(it, a[0])?;
    Ok(marker_buffer(it, a[0]))
}

/// C: `Fmarker_position`.
fn f_marker_position(it: &mut Interp, a: &[LispObject]) -> eval::EvalResult {
    check_marker(it, a[0])?;
    let m = *it.heap.marker(a[0]).expect("marker");
    Ok(if m.buffer.is_nil() {
        Qnil
    } else {
        fix(m.charpos)
    })
}

/// C: `Fmarker_last_position`.
fn f_marker_last_position(it: &mut Interp, a: &[LispObject]) -> eval::EvalResult {
    check_marker(it, a[0])?;
    let m = *it.heap.marker(a[0]).expect("marker");
    Ok(fix(m.charpos))
}

/// C: `Fset_marker`.
fn f_set_marker(it: &mut Interp, a: &[LispObject]) -> eval::EvalResult {
    set_marker_internal(it, a[0], a[1], a[2], false)
}

/// C: `Fcopy_marker`.
fn f_copy_marker(it: &mut Interp, a: &[LispObject]) -> eval::EvalResult {
    let (marker, ty) = (a[0], a[1]);
    if !marker.is_nil() && !(marker.is_fixnum() || it.heap.is_marker(marker)) {
        return Err(it.wrong_type_argument(Qinteger_or_marker_p, marker));
    }
    let new = it.heap.make_marker();
    let buffer = if it.heap.is_marker(marker) {
        marker_buffer(it, marker)
    } else {
        Qnil
    };
    set_marker_internal(it, new, marker, buffer, false)?;
    it.heap.marker_mut(new).expect("marker").insertion_type = !ty.is_nil();
    Ok(new)
}

/// C: `Fmarker_insertion_type`.
fn f_marker_insertion_type(it: &mut Interp, a: &[LispObject]) -> eval::EvalResult {
    check_marker(it, a[0])?;
    Ok(bool_to_lisp(
        it.heap.marker(a[0]).expect("marker").insertion_type,
    ))
}

/// C: `Fset_marker_insertion_type`.
fn f_set_marker_insertion_type(it: &mut Interp, a: &[LispObject]) -> eval::EvalResult {
    check_marker(it, a[0])?;
    it.heap.marker_mut(a[0]).expect("marker").insertion_type = !a[1].is_nil();
    Ok(a[1])
}

/// C: `Fpoint_marker`, src/editfns.c.
pub fn f_point_marker(it: &mut Interp, _a: &[LispObject]) -> eval::EvalResult {
    let (b, pt, pt_byte) = (it.current_buffer, cur(it).pt, cur(it).pt_byte);
    Ok(build_marker(it, b, pt, pt_byte))
}

/// C: `Fpoint_min_marker`.
pub fn f_point_min_marker(it: &mut Interp, _a: &[LispObject]) -> eval::EvalResult {
    let (b, begv, begv_byte) = (it.current_buffer, cur(it).begv, cur(it).begv_byte);
    Ok(build_marker(it, b, begv, begv_byte))
}

/// C: `Fpoint_max_marker`.
pub fn f_point_max_marker(it: &mut Interp, _a: &[LispObject]) -> eval::EvalResult {
    let (b, zv, zv_byte) = (it.current_buffer, cur(it).zv, cur(it).zv_byte);
    Ok(build_marker(it, b, zv, zv_byte))
}

/// C: `Fmark_marker`.
fn f_mark_marker(it: &mut Interp, _a: &[LispObject]) -> eval::EvalResult {
    Ok(cur(it).bvar(BufferSlot::Mark))
}

/// C: `syms_of_marker` plus the marker constructors of `syms_of_alloc`
/// and `syms_of_editfns`.
pub fn syms_of_marker(it: &mut Interp) {
    it.defsubr("make-marker", 0, 0, f_make_marker);
    it.defsubr("marker-buffer", 1, 1, f_marker_buffer);
    it.defsubr("marker-position", 1, 1, f_marker_position);
    it.defsubr("marker-last-position", 1, 1, f_marker_last_position);
    it.defsubr("set-marker", 2, 3, f_set_marker);
    it.defsubr("copy-marker", 0, 2, f_copy_marker);
    it.defsubr("marker-insertion-type", 1, 1, f_marker_insertion_type);
    it.defsubr(
        "set-marker-insertion-type",
        2,
        2,
        f_set_marker_insertion_type,
    );
    it.defsubr("point-marker", 0, 0, f_point_marker);
    it.defsubr("point-min-marker", 0, 0, f_point_min_marker);
    it.defsubr("point-max-marker", 0, 0, f_point_max_marker);
    it.defsubr("mark-marker", 0, 0, f_mark_marker);
}
