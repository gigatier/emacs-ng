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

eval::defsubr! {
    /// C: `Fmake_marker`, src/alloc.c.
    S_MAKE_MARKER = "make-marker", min 0;
    pub fn f_make_marker(it) -> eval::EvalResult {
        Ok(it.heap.make_marker())
    }
}

/// C: `unchain_marker` — remove MARKER from its buffer's chain and make
/// it point nowhere.
pub fn unchain_marker(it: &mut Interp, marker: LispObject) {
    let Some(b) = it.heap.marker(marker).and_then(|m| m.buffer) else {
        return;
    };
    if let Some(m) = it.heap.marker_mut(marker) {
        m.buffer = None;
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
    let old = it.heap.marker(marker).and_then(|m| m.buffer);
    {
        let m = it.heap.marker_mut(marker).expect("marker");
        m.charpos = charpos;
        m.bytepos = bytepos;
    }
    if old != Some(b) {
        unchain_marker(it, marker);
        it.heap.marker_mut(marker).expect("marker").buffer = Some(b);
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
    if position.is_nil() || pos_marker.is_some_and(|m| m.buffer.is_none()) || b.is_nil() {
        unchain_marker(it, marker);
    } else if let Some(pm) = pos_marker
        && pm.buffer == Some(b)
        && it.heap.marker(marker).expect("marker").buffer == Some(b)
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
        if !pos_marker.is_some_and(|pm| pm.buffer == Some(b)) {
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
    it.heap
        .marker(marker)
        .and_then(|m| m.buffer)
        .unwrap_or(Qnil)
}

eval::defsubr! {
    S_MARKER_BUFFER = "marker-buffer", min 1;
    fn f_marker_buffer(it, marker) -> eval::EvalResult {
        check_marker(it, marker)?;
        Ok(marker_buffer(it, marker))
    }
}

eval::defsubr! {
    /// C: `Fmarker_position`.
    S_MARKER_POSITION = "marker-position", min 1;
    fn f_marker_position(it, marker) -> eval::EvalResult {
        check_marker(it, marker)?;
        let m = *it.heap.marker(marker).expect("marker");
        Ok(if m.buffer.is_none() {
            Qnil
        } else {
            fix(m.charpos)
        })
    }
}

eval::defsubr! {
    /// C: `Fmarker_last_position`.
    S_MARKER_LAST_POSITION = "marker-last-position", min 1;
    fn f_marker_last_position(it, marker) -> eval::EvalResult {
        check_marker(it, marker)?;
        let m = *it.heap.marker(marker).expect("marker");
        Ok(fix(m.charpos))
    }
}

eval::defsubr! {
    /// C: `Fset_marker`.
    S_SET_MARKER = "set-marker", min 2;
    fn f_set_marker(it, marker, position, buffer) -> eval::EvalResult {
        set_marker_internal(it, marker, position, buffer, false)
    }
}

eval::defsubr! {
    /// C: `Fcopy_marker`.
    S_COPY_MARKER = "copy-marker", min 0;
    fn f_copy_marker(it, marker, ty) -> eval::EvalResult {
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
}

eval::defsubr! {
    /// C: `Fmarker_insertion_type`.
    S_MARKER_INSERTION_TYPE = "marker-insertion-type", min 1;
    fn f_marker_insertion_type(it, marker) -> eval::EvalResult {
        check_marker(it, marker)?;
        Ok(bool_to_lisp(
            it.heap.marker(marker).expect("marker").insertion_type,
        ))
    }
}

eval::defsubr! {
    /// C: `Fset_marker_insertion_type`.
    S_SET_MARKER_INSERTION_TYPE = "set-marker-insertion-type", min 2;
    fn f_set_marker_insertion_type(it, marker, type_) -> eval::EvalResult {
        check_marker(it, marker)?;
        it.heap.marker_mut(marker).expect("marker").insertion_type = !type_.is_nil();
        Ok(type_)
    }
}

eval::defsubr! {
    /// C: `Fpoint_marker`, src/editfns.c.
    S_POINT_MARKER = "point-marker", min 0;
    pub fn f_point_marker(it) -> eval::EvalResult {
        let (b, pt, pt_byte) = (it.current_buffer, cur(it).pt, cur(it).pt_byte);
        Ok(build_marker(it, b, pt, pt_byte))
    }
}

eval::defsubr! {
    /// C: `Fpoint_min_marker`.
    S_POINT_MIN_MARKER = "point-min-marker", min 0;
    pub fn f_point_min_marker(it) -> eval::EvalResult {
        let (b, begv, begv_byte) = (it.current_buffer, cur(it).begv, cur(it).begv_byte);
        Ok(build_marker(it, b, begv, begv_byte))
    }
}

eval::defsubr! {
    /// C: `Fpoint_max_marker`.
    S_POINT_MAX_MARKER = "point-max-marker", min 0;
    pub fn f_point_max_marker(it) -> eval::EvalResult {
        let (b, zv, zv_byte) = (it.current_buffer, cur(it).zv, cur(it).zv_byte);
        Ok(build_marker(it, b, zv, zv_byte))
    }
}

eval::defsubr! {
    /// C: `Fmark_marker`.
    S_MARK_MARKER = "mark-marker", min 0;
    fn f_mark_marker(it) -> eval::EvalResult {
        Ok(cur(it).bvar(BufferSlot::Mark))
    }
}

/// C: `syms_of_marker` plus the marker constructors of `syms_of_alloc`
/// and `syms_of_editfns`.
pub fn syms_of_marker(it: &mut Interp) {
    it.register_subrs(&[
        S_MAKE_MARKER,
        S_MARKER_BUFFER,
        S_MARKER_POSITION,
        S_MARKER_LAST_POSITION,
        S_SET_MARKER,
        S_COPY_MARKER,
        S_MARKER_INSERTION_TYPE,
        S_SET_MARKER_INSERTION_TYPE,
        S_POINT_MARKER,
        S_POINT_MIN_MARKER,
        S_POINT_MAX_MARKER,
        S_MARK_MARKER,
    ]);
}
