//! C: src/insdel.c — insertion and deletion in the current buffer with
//! gap management, marker adjustment, undo recording and the change
//! hooks.
//!
//! Text properties (`offset_intervals`, `graft_intervals_into_buffer`),
//! overlays, compositions, tree-sitter and file locking are later
//! slices; where the C calls them the port notes it.

use eval::Interp;
use eval::interp::Unwind;
use lisp_core::*;

use crate::buffer::barf_if_buffer_read_only;
use crate::editfns::make_buffer_string_both;
use crate::marker::{detach_marker, f_make_marker, set_marker_internal};
use crate::undo::{record_delete, record_first_change, record_insert};
use crate::{buf, cur, cur_mut, fix, g};

type R = Result<(), Unwind>;

/// C: `copy_text` — copy BYTES, converting between unibyte and
/// multibyte representations as needed.
pub fn copy_text(bytes: &[u8], from_multibyte: bool, to_multibyte: bool) -> Vec<u8> {
    if from_multibyte == to_multibyte {
        bytes.to_vec()
    } else if from_multibyte {
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            let (c, len) = character::string_char_and_length(&bytes[i..]);
            out.push(if character::ascii_char_p(c) {
                c as u8
            } else {
                (c & 0xFF) as u8
            });
            i += len;
        }
        out
    } else {
        // Convert single-byte to multibyte.
        character::str_to_multibyte(bytes)
    }
}

/// C: `chars_in_text` — the number of characters in BYTES as the current
/// buffer would see them.
pub fn chars_in_text(it: &Interp, bytes: &[u8]) -> usize {
    if it.current_buffer.is_nil() || !cur(it).multibyte() {
        bytes.len()
    } else {
        character::multibyte_chars_in_text(bytes)
    }
}

/// C: `buffer_overflow`.
fn buffer_overflow(it: &mut Interp) -> Unwind {
    it.error("Maximum buffer size exceeded")
}

/// C: `make_gap` on the current buffer.
pub fn make_gap(it: &mut Interp, nbytes_added: usize) -> R {
    if cur_mut(it).text.make_gap(nbytes_added).is_err() {
        return Err(buffer_overflow(it));
    }
    Ok(())
}

/// C: `move_gap_both` on the current buffer.
pub fn move_gap_both(it: &mut Interp, charpos: CharPos, bytepos: BytePos) {
    cur_mut(it).text.move_gap_both(charpos, bytepos);
}

/// C: `adjust_point`.
pub fn adjust_point(it: &mut Interp, nchars: i64, nbytes: i64) {
    let b = cur_mut(it);
    b.pt = b.pt.offset(nchars);
    b.pt_byte = b.pt_byte.offset(nbytes);
}

/// C: `adjust_markers_for_insert` — adjust the markers of the current
/// buffer for an insertion of [FROM, TO).
pub fn adjust_markers_for_insert(
    it: &mut Interp,
    from: CharPos,
    from_byte: BytePos,
    to: CharPos,
    to_byte: BytePos,
    before_markers: bool,
) {
    let nchars = to - from;
    let nbytes = to_byte - from_byte;
    // Walk the chain by index: the loop only mutates marker objects, never
    // the chain itself (C: `for (m = BUF_MARKERS (current_buffer); m; m = m->next)`).
    let n = cur(it).text.markers.len();
    for i in 0..n {
        let marker = cur(it).text.markers[i];
        let Some(m) = it.heap.marker_mut(marker) else {
            continue;
        };
        if m.bytepos == from_byte {
            if m.insertion_type || before_markers {
                m.bytepos = to_byte;
                m.charpos = to;
            }
        } else if m.bytepos > from_byte {
            m.bytepos += nbytes;
            m.charpos += nchars;
        }
    }
    // C: adjust_overlays_for_insert (later).
}

/// C: `adjust_markers_for_delete`.
pub fn adjust_markers_for_delete(
    it: &mut Interp,
    from: CharPos,
    from_byte: BytePos,
    to: CharPos,
    to_byte: BytePos,
) {
    // Walk the chain by index: the loop only mutates marker objects, never
    // the chain itself (C: `for (m = BUF_MARKERS (current_buffer); m; m = m->next)`).
    let n = cur(it).text.markers.len();
    for i in 0..n {
        let marker = cur(it).text.markers[i];
        let Some(m) = it.heap.marker_mut(marker) else {
            continue;
        };
        let charpos = m.charpos;
        // If the marker is after the deletion, relocate by number of
        // chars / bytes deleted.
        if charpos > to {
            m.charpos -= to - from;
            m.bytepos -= to_byte - from_byte;
        } else if charpos > from {
            // Here's the case where a marker is inside text being deleted.
            m.charpos = from;
            m.bytepos = from_byte;
        }
    }
    // C: adjust_overlays_for_delete (later).
}

/// C: `adjust_markers_for_replace`.
fn adjust_markers_for_replace(
    it: &mut Interp,
    from: CharPos,
    from_byte: BytePos,
    old_chars: usize,
    old_bytes: usize,
    new_chars: usize,
    new_bytes: usize,
) {
    let prev_to_byte = from_byte + old_bytes;
    let diff_chars = new_chars as i64 - old_chars as i64;
    let diff_bytes = new_bytes as i64 - old_bytes as i64;
    // Walk the chain by index: the loop only mutates marker objects, never
    // the chain itself (C: `for (m = BUF_MARKERS (current_buffer); m; m = m->next)`).
    let n = cur(it).text.markers.len();
    for i in 0..n {
        let marker = cur(it).text.markers[i];
        let Some(m) = it.heap.marker_mut(marker) else {
            continue;
        };
        if m.bytepos >= prev_to_byte {
            m.charpos = m.charpos.offset(diff_chars);
            m.bytepos = m.bytepos.offset(diff_bytes);
        } else if m.bytepos > from_byte {
            m.charpos = from;
            m.bytepos = from_byte;
        }
    }
}

/// C: `adjust_markers_bytepos` — recompute the byte positions of markers
/// in [FROM, TO] after a replacement that kept character positions.
fn adjust_markers_bytepos(
    it: &mut Interp,
    from: CharPos,
    from_byte: BytePos,
    to: CharPos,
    to_byte: BytePos,
    use_gap: bool,
) {
    let _ = (from_byte, to_byte, use_gap);
    // Walk the chain by index: the loop only mutates marker objects, never
    // the chain itself (C: `for (m = BUF_MARKERS (current_buffer); m; m = m->next)`).
    let n = cur(it).text.markers.len();
    for i in 0..n {
        let marker = cur(it).text.markers[i];
        let charpos = match it.heap.marker(marker) {
            Some(m) => m.charpos,
            None => continue,
        };
        if from <= charpos && charpos <= to {
            let bp = cur(it).charpos_to_bytepos(charpos);
            if let Some(m) = it.heap.marker_mut(marker) {
                m.bytepos = bp;
            }
        }
    }
}

// ----------------------------------------------------------------------
// Change hooks.
// ----------------------------------------------------------------------

/// C: `run_undoable_change`.
fn run_undoable_change(it: &mut Interp) -> R {
    if cur(it).bvar(BufferSlot::UndoList) == Qt {
        return Ok(());
    }
    it.call0(Qundo_auto__undoable_change)?;
    Ok(())
}

/// C: `reset_var_on_error` — the unwind of `signal_before_change` /
/// `signal_after_change`: ARG is `(VARIABLE . ERRORP)`; while ERRORP is
/// non-nil the hook variable is reset to nil.
fn reset_var_on_error(it: &mut Interp, arg: LispObject) {
    if !it.heap.cdr(arg).is_nil() {
        let var = it.heap.car(arg);
        it.set_var(var, Qnil);
    }
}

/// C: `signal_before_change` — run `first-change-hook` and
/// `before-change-functions` for a change of [START, END). PRESERVE is
/// a position to keep valid across the hooks.
fn signal_before_change(
    it: &mut Interp,
    start_int: CharPos,
    end_int: CharPos,
    preserve: Option<&mut CharPos>,
) -> R {
    // The markers the body creates live only in Rust locals while the
    // hooks run (C: on the conservatively scanned stack); the body roots
    // them as it makes them, and this scope drops the roots.
    it.with_unwind(|it| {
        it.with_root_scope(|it| signal_before_change_body(it, start_int, end_int, preserve))
    })?;
    Ok(())
}

fn signal_before_change_body(
    it: &mut Interp,
    start_int: CharPos,
    end_int: CharPos,
    preserve: Option<&mut CharPos>,
) -> eval::EvalResult {
    let start = start_int.lisp();
    let end = end_int.lisp();
    let mut preserve_marker = Qnil;
    let mut start_marker = Qnil;
    let mut end_marker = Qnil;
    it.specbind(Qinhibit_modification_hooks, Qt)?;

    // C: PRESERVE_VALUE / PRESERVE_START_END / FETCH_START / FETCH_END.
    fn preserve_value(it: &mut Interp, preserve: &Option<&mut CharPos>, pm: &mut LispObject) -> R {
        if let Some(p) = preserve
            && pm.is_nil()
        {
            let m = f_make_marker(it, &[])?;
            it.push_root(m);
            set_marker_internal(it, m, p.lisp(), Qnil, false)?;
            *pm = m;
        }
        Ok(())
    }
    fn preserve_start_end(
        it: &mut Interp,
        start: LispObject,
        end: LispObject,
        sm: &mut LispObject,
        em: &mut LispObject,
    ) -> R {
        if sm.is_nil() {
            let m = f_make_marker(it, &[])?;
            it.push_root(m);
            set_marker_internal(it, m, start, Qnil, false)?;
            *sm = m;
        }
        if em.is_nil() {
            let m = f_make_marker(it, &[])?;
            it.push_root(m);
            set_marker_internal(it, m, end, Qnil, false)?;
            *em = m;
        }
        Ok(())
    }
    fn fetch(it: &Interp, marker: LispObject, fallback: LispObject) -> LispObject {
        if marker.is_nil() {
            fallback
        } else {
            match it.heap.marker(marker) {
                Some(m) if m.buffer.is_some() => m.charpos.lisp(),
                _ => Qnil,
            }
        }
    }

    // If buffer is unmodified, run a special hook for that case. The
    // check for Vfirst_change_hook is just a minor optimization.
    let (save_modiff, modiff) = (cur(it).text.save_modiff, cur(it).text.modiff);
    if save_modiff >= modiff && !it.var(Qfirst_change_hook).is_nil() {
        preserve_value(it, &preserve, &mut preserve_marker)?;
        preserve_start_end(it, start, end, &mut start_marker, &mut end_marker)?;
        it.run_hook(Qfirst_change_hook)?;
    }
    // Now run the before-change-functions if any.
    if !it.var(Qbefore_change_functions).is_nil() {
        preserve_value(it, &preserve, &mut preserve_marker)?;
        preserve_start_end(it, start, end, &mut start_marker, &mut end_marker)?;
        // Mark before-change-functions to be reset to nil in case of error.
        let rvoe = it.heap.cons(Qbefore_change_functions, Qt);
        it.record_unwind_protect(reset_var_on_error, rvoe);
        // Actually run the hook functions.
        let s = fetch(it, start_marker, start);
        let e = fetch(it, end_marker, end);
        it.run_hook_with_args_list(Qbefore_change_functions, &[s, e])?;
        // There was no error: unarm the reset_on_error.
        it.heap.set_cdr(rvoe, Qnil);
    }
    // C: report_overlay_modification (later).
    if !start_marker.is_nil() {
        detach_marker(it, start_marker);
    }
    if !end_marker.is_nil() {
        detach_marker(it, end_marker);
    }
    // C: RESTORE_VALUE.
    if !preserve_marker.is_nil() {
        let pos = it.marker_position(preserve_marker)?;
        if let Some(p) = preserve {
            *p = pos;
        }
        detach_marker(it, preserve_marker);
    }
    Ok(Qnil)
}

/// C: `signal_after_change` — run `after-change-functions` for a change
/// at CHARPOS that deleted LENDEL and inserted LENINS characters.
pub fn signal_after_change(it: &mut Interp, charpos: CharPos, lendel: usize, lenins: usize) -> R {
    if !it.var(Qinhibit_modification_hooks).is_nil() {
        return Ok(());
    }
    // If we are deferring calls to the after-change functions and there
    // are no before-change functions, just record the args that we were
    // going to use.
    let combine = it.var(Qcombine_after_change_calls);
    if !combine.is_nil() && before_change_functions_trivial(it)? {
        let list = it.global(g().combine_after_change_list);
        let combine_buffer = it.global(g().combine_after_change_buffer);
        if !list.is_nil() && it.current_buffer != combine_buffer {
            f_combine_after_change_execute(it, &[])?;
        }
        let z = cur(it).text.z;
        let elt = it.heap.list(&[
            LispObject::from_fixnum((charpos - BEG) as i64),
            LispObject::from_fixnum(
                z.0 as i64 - (charpos.0 as i64 - lendel as i64 + lenins as i64),
            ),
            LispObject::from_fixnum(lenins as i64 - lendel as i64),
        ]);
        let list = it.global(g().combine_after_change_list);
        let new = it.heap.cons(elt, list);
        it.set_global(g().combine_after_change_list, new);
        let b = it.current_buffer;
        it.set_global(g().combine_after_change_buffer, b);
        return Ok(());
    }
    if !it.global(g().combine_after_change_list).is_nil() {
        f_combine_after_change_execute(it, &[])?;
    }
    it.with_unwind(|it| signal_after_change_body(it, charpos, lendel, lenins))?;
    Ok(())
}

fn signal_after_change_body(
    it: &mut Interp,
    charpos: CharPos,
    lendel: usize,
    lenins: usize,
) -> eval::EvalResult {
    it.specbind(Qinhibit_modification_hooks, Qt)?;
    if !it.var(Qafter_change_functions).is_nil() {
        // Mark after-change-functions to be reset to nil in case of error.
        let rvoe = it.heap.cons(Qafter_change_functions, Qt);
        it.record_unwind_protect(reset_var_on_error, rvoe);
        // Actually run the hook functions.
        it.run_hook_with_args_list(
            Qafter_change_functions,
            &[charpos.lisp(), (charpos + lenins).lisp(), fix(lendel)],
        )?;
        // There was no error: unarm the reset_on_error.
        it.heap.set_cdr(rvoe, Qnil);
    }
    // C: report_overlay_modification, report_interval_modification (later).
    Ok(Qnil)
}

/// C: the `before-change-functions` test of `signal_after_change` — nil,
/// or exactly `(t syntax-ppss-flush-cache)` with a nil default.
fn before_change_functions_trivial(it: &mut Interp) -> Result<bool, Unwind> {
    let bcf = it.var(Qbefore_change_functions);
    if bcf.is_nil() {
        return Ok(true);
    }
    if !bcf.is_cons() || it.heap.car(bcf) != Qt {
        return Ok(false);
    }
    if !it.default_value_raw(Qbefore_change_functions)?.is_nil() {
        return Ok(false);
    }
    let tmp = it.heap.cdr(bcf);
    if !tmp.is_cons() || !it.heap.cdr(tmp).is_nil() {
        return Ok(false);
    }
    let flush = it.heap.intern("syntax-ppss-flush-cache");
    Ok(it.heap.car(tmp) == flush)
}

/// C: `prepare_to_modify_buffer_1`.
fn prepare_to_modify_buffer_1(
    it: &mut Interp,
    start: CharPos,
    end: CharPos,
    preserve: Option<&mut CharPos>,
) -> R {
    if !cur(it).bvar(BufferSlot::ReadOnly).is_nil() {
        barf_if_buffer_read_only(it, start.lisp())?;
    }
    run_undoable_change(it)?;
    // C: bset_redisplay; verify_interval_modification (text properties:
    // later).
    if !it.var(Qinhibit_modification_hooks).is_nil() {
        return Ok(());
    }
    // C: Flock_file when visiting a file; the select-active-regions
    // region save (needs transient-mark-mode) — later.
    signal_before_change(it, start, end, preserve)?;
    it.set(Qdeactivate_mark, Qt)?;
    Ok(())
}

/// C: `prepare_to_modify_buffer` — check the buffer is writable and run
/// the before-change hooks for [START, END).
pub fn prepare_to_modify_buffer(
    it: &mut Interp,
    start: CharPos,
    end: CharPos,
    preserve: Option<&mut CharPos>,
) -> R {
    prepare_to_modify_buffer_1(it, start, end, preserve)
    // C: invalidate_buffer_caches (caches are not modeled).
}

/// C: `modify_text` — prepare to modify [START, END) in place and bump the
/// modification counters.
pub fn modify_text(it: &mut Interp, start: CharPos, end: CharPos) -> R {
    prepare_to_modify_buffer(it, start, end, None)?;
    let (modiff, save_modiff) = (cur(it).text.modiff, cur(it).text.save_modiff);
    if modiff <= save_modiff {
        record_first_change(it);
    }
    let b = cur_mut(it);
    modiff_incr(&mut b.text.modiff, end - start);
    b.text.chars_modiff = b.text.modiff;
    b.set_bvar(BufferSlot::PointBeforeScroll, Qnil);
    Ok(())
}

// ----------------------------------------------------------------------
// Insertion.
// ----------------------------------------------------------------------

/// C: `insert_1_both` — insert NCHARS characters / NBYTES bytes at point.
pub fn insert_1_both(
    it: &mut Interp,
    bytes: &[u8],
    nchars: usize,
    nbytes: usize,
    inherit: bool,
    prepare: bool,
    before_markers: bool,
) -> R {
    if nchars == 0 {
        return Ok(());
    }
    let nchars = if cur(it).multibyte() { nchars } else { nbytes };
    if prepare {
        // Do this before moving and increasing the gap, because the
        // before-change hooks might move the gap or make it smaller.
        let pt = cur(it).pt;
        prepare_to_modify_buffer(it, pt, pt, None)?;
    }
    let (pt, pt_byte, gpt, gap_size) = {
        let b = cur(it);
        (b.pt, b.pt_byte, b.text.gpt, b.text.gap_size)
    };
    if pt != gpt {
        move_gap_both(it, pt, pt_byte);
    }
    if gap_size < nbytes {
        make_gap(it, nbytes - gap_size)?;
    }
    // Record deletion of the surrounding text that combines with the
    // insertion. This, together with recording the insertion, will add
    // up to the right stuff in the undo list.
    record_insert(it, pt, nchars);
    {
        let b = cur_mut(it);
        modiff_incr(&mut b.text.modiff, nchars);
        b.text.chars_modiff = b.text.modiff;
        b.text.insert_at_gap(bytes, nchars);
        b.zv += nchars;
        b.zv_byte += nbytes;
        // The insert may have been in the unchanged region, so check again.
        if b.text.z - b.text.gpt < b.text.end_unchanged {
            b.text.end_unchanged = b.text.z - b.text.gpt;
        }
    }
    adjust_markers_for_insert(
        it,
        pt,
        pt_byte,
        pt + nchars,
        pt_byte + nbytes,
        before_markers,
    );
    // C: offset_intervals; set_text_properties for !inherit (later).
    let _ = inherit;
    adjust_point(it, nchars as i64, nbytes as i64);
    Ok(())
}

/// C: `insert` — insert BYTES (in the current buffer's representation)
/// at point and run the after-change hooks.
pub fn insert(it: &mut Interp, bytes: &[u8]) -> R {
    insert_generic(it, bytes, false, false)
}

/// C: `insert_and_inherit`.
pub fn insert_and_inherit(it: &mut Interp, bytes: &[u8]) -> R {
    insert_generic(it, bytes, true, false)
}

/// C: `insert_before_markers`.
pub fn insert_before_markers(it: &mut Interp, bytes: &[u8]) -> R {
    insert_generic(it, bytes, false, true)
}

/// C: `insert_before_markers_and_inherit`.
pub fn insert_before_markers_and_inherit(it: &mut Interp, bytes: &[u8]) -> R {
    insert_generic(it, bytes, true, true)
}

fn insert_generic(it: &mut Interp, bytes: &[u8], inherit: bool, before_markers: bool) -> R {
    if bytes.is_empty() {
        return Ok(());
    }
    let len = chars_in_text(it, bytes);
    insert_1_both(it, bytes, len, bytes.len(), inherit, true, before_markers)?;
    let opoint = cur(it).pt - len;
    signal_after_change(it, opoint, 0, len)
    // C: update_compositions (later).
}

/// C: `insert_from_string_1`.
#[allow(clippy::too_many_arguments)]
fn insert_from_string_1(
    it: &mut Interp,
    string: LispObject,
    pos: usize,
    pos_byte: usize,
    nchars: usize,
    nbytes: usize,
    inherit: bool,
    before_markers: bool,
) -> R {
    let _ = (pos, inherit);
    let string_mb = it.heap.string(string).is_multibyte();
    let src: Vec<u8> = it.heap.string(string).bytes()[pos_byte..pos_byte + nbytes].to_vec();
    // Make OUTGOING_NBYTES describe the text as it will be inserted in
    // this buffer.
    let buf_mb = cur(it).multibyte();
    let outgoing = copy_text(&src, string_mb, buf_mb);
    let outgoing_nbytes = if !buf_mb {
        nchars
    } else if !string_mb {
        character::count_size_as_multibyte(&src)
    } else {
        nbytes
    };
    debug_assert_eq!(outgoing.len(), outgoing_nbytes);
    // Do this before moving and increasing the gap, because the
    // before-change hooks might move the gap or make it smaller.
    let pt = cur(it).pt;
    prepare_to_modify_buffer(it, pt, pt, None)?;
    let (pt, pt_byte, gpt, gap_size) = {
        let b = cur(it);
        (b.pt, b.pt_byte, b.text.gpt, b.text.gap_size)
    };
    if pt != gpt {
        move_gap_both(it, pt, pt_byte);
    }
    if gap_size < outgoing_nbytes {
        make_gap(it, outgoing_nbytes - gap_size)?;
    }
    record_insert(it, pt, nchars);
    {
        let b = cur_mut(it);
        modiff_incr(&mut b.text.modiff, nchars);
        b.text.chars_modiff = b.text.modiff;
        b.text.insert_at_gap(&outgoing, nchars);
        b.zv += nchars;
        b.zv_byte += outgoing_nbytes;
        if b.text.z - b.text.gpt < b.text.end_unchanged {
            b.text.end_unchanged = b.text.z - b.text.gpt;
        }
    }
    adjust_markers_for_insert(
        it,
        pt,
        pt_byte,
        pt + nchars,
        pt_byte + outgoing_nbytes,
        before_markers,
    );
    // C: offset_intervals; graft_intervals_into_buffer (string text
    // properties into the buffer: later).
    adjust_point(it, nchars as i64, outgoing_nbytes as i64);
    Ok(())
}

/// C: `insert_from_string` — insert LENGTH characters (LENGTH_BYTE
/// bytes) of STRING starting at POS/POS_BYTE.
pub fn insert_from_string(
    it: &mut Interp,
    string: LispObject,
    pos: usize,
    pos_byte: usize,
    length: usize,
    length_byte: usize,
    inherit: bool,
) -> R {
    let opoint = cur(it).pt;
    if it.heap.string(string).nchars() == 0 {
        return Ok(());
    }
    insert_from_string_1(
        it,
        string,
        pos,
        pos_byte,
        length,
        length_byte,
        inherit,
        false,
    )?;
    let pt = cur(it).pt;
    signal_after_change(it, opoint, 0, pt - opoint)
}

/// C: `insert_from_string_before_markers`.
pub fn insert_from_string_before_markers(
    it: &mut Interp,
    string: LispObject,
    pos: usize,
    pos_byte: usize,
    length: usize,
    length_byte: usize,
    inherit: bool,
) -> R {
    let opoint = cur(it).pt;
    if it.heap.string(string).nchars() == 0 {
        return Ok(());
    }
    insert_from_string_1(
        it,
        string,
        pos,
        pos_byte,
        length,
        length_byte,
        inherit,
        true,
    )?;
    let pt = cur(it).pt;
    signal_after_change(it, opoint, 0, pt - opoint)
}

/// C: `insert_from_buffer_1`.
fn insert_from_buffer_1(
    it: &mut Interp,
    buffer: LispObject,
    from: CharPos,
    nchars: usize,
    inherit: bool,
) -> R {
    let _ = inherit;
    if nchars == 0 {
        return Ok(());
    }
    let (from_byte, to_byte, src_mb) = {
        let sb = buf(it, buffer);
        (
            sb.charpos_to_bytepos(from),
            sb.charpos_to_bytepos(from + nchars),
            sb.multibyte(),
        )
    };
    let src = buf(it, buffer).text.copy_bytes(from_byte, to_byte);
    let buf_mb = cur(it).multibyte();
    let outgoing = copy_text(&src, src_mb, buf_mb);
    let outgoing_nbytes = outgoing.len();
    // Do this before moving and increasing the gap, because the
    // before-change hooks might move the gap or make it smaller.
    let pt = cur(it).pt;
    prepare_to_modify_buffer(it, pt, pt, None)?;
    let (pt, pt_byte, gpt, gap_size) = {
        let b = cur(it);
        (b.pt, b.pt_byte, b.text.gpt, b.text.gap_size)
    };
    if pt != gpt {
        move_gap_both(it, pt, pt_byte);
    }
    if gap_size < outgoing_nbytes {
        make_gap(it, outgoing_nbytes - gap_size)?;
    }
    record_insert(it, pt, nchars);
    {
        let b = cur_mut(it);
        modiff_incr(&mut b.text.modiff, nchars);
        b.text.chars_modiff = b.text.modiff;
        b.text.insert_at_gap(&outgoing, nchars);
        b.zv += nchars;
        b.zv_byte += outgoing_nbytes;
        if b.text.z - b.text.gpt < b.text.end_unchanged {
            b.text.end_unchanged = b.text.z - b.text.gpt;
        }
    }
    adjust_markers_for_insert(
        it,
        pt,
        pt_byte,
        pt + nchars,
        pt_byte + outgoing_nbytes,
        false,
    );
    // C: offset_intervals; graft_intervals_into_buffer (later).
    adjust_point(it, nchars as i64, outgoing_nbytes as i64);
    Ok(())
}

/// C: `insert_from_buffer`.
pub fn insert_from_buffer(
    it: &mut Interp,
    buffer: LispObject,
    charpos: CharPos,
    nchars: usize,
    inherit: bool,
) -> R {
    let opoint = cur(it).pt;
    insert_from_buffer_1(it, buffer, charpos, nchars, inherit)?;
    let pt = cur(it).pt;
    signal_after_change(it, opoint, 0, pt - opoint)
}

// ----------------------------------------------------------------------
// Deletion and replacement.
// ----------------------------------------------------------------------

/// C: `del_range_2` — delete [FROM, TO) whose byte bounds are known; the
/// deleted text as a string when RET_STRING (or when undo needs it).
pub fn del_range_2(
    it: &mut Interp,
    from: CharPos,
    from_byte: BytePos,
    to: CharPos,
    to_byte: BytePos,
    ret_string: bool,
) -> eval::EvalResult {
    let nchars_del = to - from;
    let nbytes_del = to_byte - from_byte;
    // Make sure the gap is somewhere in or next to what we are deleting.
    let gpt = cur(it).text.gpt;
    if from > gpt {
        cur_mut(it).text.gap_right(from, from_byte);
    }
    let gpt = cur(it).text.gpt;
    if to < gpt {
        cur_mut(it).text.gap_left(to, to_byte);
    }
    let deletion = if ret_string || cur(it).bvar(BufferSlot::UndoList) != Qt {
        make_buffer_string_both(it, from, from_byte, to, to_byte, true)
    } else {
        Qnil
    };
    // Record marker adjustments, and text deletion into undo history.
    if !deletion.is_nil() {
        record_delete(it, from, deletion, true);
    } else {
        // C: record_delete returns at once when undo is off.
    }
    // Relocate all markers pointing into the new, larger gap to point at
    // the end of the text before the gap.
    adjust_markers_for_delete(it, from, from_byte, to, to_byte);
    {
        let b = cur_mut(it);
        modiff_incr(&mut b.text.modiff, nchars_del);
        b.text.chars_modiff = b.text.modiff;
    }
    // Relocate point as if it were a marker.
    let (pt, pt_byte) = (cur(it).pt, cur(it).pt_byte);
    if from < pt {
        adjust_point(
            it,
            from.delta(pt.min(to)),
            from_byte.delta(pt_byte.min(to_byte)),
        );
    }
    // C: offset_intervals (later).
    {
        let b = cur_mut(it);
        b.text
            .delete_around_gap(from, from_byte, to_byte, nchars_del);
        b.zv -= nchars_del;
        b.zv_byte -= nbytes_del;
        if b.text.gpt - BEG < b.text.beg_unchanged {
            b.text.beg_unchanged = b.text.gpt - BEG;
        }
        if b.text.z - b.text.gpt < b.text.end_unchanged {
            b.text.end_unchanged = b.text.z - b.text.gpt;
        }
    }
    Ok(deletion)
}

/// C: `del_range_1` — delete [FROM, TO), clipped to the accessible
/// region; PREPARE runs the change hooks.
pub fn del_range_1(
    it: &mut Interp,
    from: i64,
    to: i64,
    prepare: bool,
    ret_string: bool,
) -> eval::EvalResult {
    let (begv, zv) = (cur(it).begv.0 as i64, cur(it).zv.0 as i64);
    let mut from = from.max(begv);
    let mut to = to.min(zv);
    if to <= from {
        return Ok(Qnil);
    }
    if prepare {
        let range_length = to - from;
        let mut f = CharPos(from as usize);
        prepare_to_modify_buffer(it, f, CharPos(to as usize), Some(&mut f))?;
        from = f.0 as i64;
        to = (cur(it).zv.0 as i64).min(from + range_length);
    }
    let (from, to) = (CharPos(from as usize), CharPos(to as usize));
    let from_byte = cur(it).charpos_to_bytepos(from);
    let to_byte = cur(it).charpos_to_bytepos(to);
    let deletion = del_range_2(it, from, from_byte, to, to_byte, ret_string)?;
    // DELETION is only in this Rust local while the hooks run: root it.
    it.with_root(deletion, |it| signal_after_change(it, from, to - from, 0))?;
    // C: update_compositions (later).
    Ok(deletion)
}

/// C: `del_range`.
pub fn del_range(it: &mut Interp, from: CharPos, to: CharPos) -> R {
    del_range_1(it, from.0 as i64, to.0 as i64, true, false)?;
    Ok(())
}

/// C: `del_range_both`.
pub fn del_range_both(
    it: &mut Interp,
    from: CharPos,
    from_byte: BytePos,
    to: CharPos,
    to_byte: BytePos,
    prepare: bool,
) -> R {
    let b = cur(it);
    let (begv, begv_byte, zv, zv_byte) = (b.begv, b.begv_byte, b.zv, b.zv_byte);
    let mut from_byte = from_byte.max(begv_byte);
    let mut to_byte = to_byte.min(zv_byte);
    if to_byte <= from_byte {
        return Ok(());
    }
    let mut from = from.max(begv);
    let mut to = to.min(zv);
    if prepare {
        let z = cur(it).text.z;
        let old_from = from;
        let old_to = z - to;
        let range_length = to - from;
        let mut f = from;
        prepare_to_modify_buffer(it, from, to, Some(&mut f))?;
        from = f;
        to = from + range_length;
        if old_from != from {
            from_byte = cur(it).charpos_to_bytepos(from);
        }
        let b = cur(it);
        if to > b.zv {
            to = b.zv;
            to_byte = b.zv_byte;
        } else if old_to == b.text.z - to {
            to_byte = b.charpos_to_bytepos(to);
        }
    }
    del_range_2(it, from, from_byte, to, to_byte, false)?;
    signal_after_change(it, from, to - from, 0)
}

/// C: `replace_range` — replace [FROM, TO) with the string NEW.
#[allow(clippy::too_many_arguments)]
pub fn replace_range(
    it: &mut Interp,
    from: CharPos,
    to: CharPos,
    new: LispObject,
    prepare: bool,
    inherit: bool,
    markers: bool,
    adjust_match_data: bool,
    inhibit_mod_hooks: bool,
) -> R {
    let _ = (inherit, adjust_match_data);
    let (inschars, insbytes, new_mb) = {
        let s = it.heap.string(new);
        (s.nchars(), s.nbytes(), s.is_multibyte())
    };
    let mut from = from;
    let mut to = to;
    if prepare {
        let range_length = to - from;
        let mut f = from;
        prepare_to_modify_buffer(it, from, to, Some(&mut f))?;
        from = f;
        to = from + range_length;
    }
    // Make args be valid.
    {
        let b = cur(it);
        from = from.max(b.begv);
        to = to.min(b.zv);
    }
    let from_byte = cur(it).charpos_to_bytepos(from);
    let to_byte = cur(it).charpos_to_bytepos(to);
    let nchars_del = to - from;
    let nbytes_del = to_byte - from_byte;
    if nbytes_del == 0 && insbytes == 0 {
        return Ok(());
    }
    // Make OUTGOING_INSBYTES describe the text as it will be inserted in
    // this buffer.
    let buf_mb = cur(it).multibyte();
    let src: Vec<u8> = it.heap.string(new).bytes().to_vec();
    let outgoing = copy_text(&src, new_mb, buf_mb);
    let outgoing_insbytes = outgoing.len();
    // Make sure the gap is somewhere in or next to what we are deleting.
    let gpt = cur(it).text.gpt;
    if from > gpt {
        cur_mut(it).text.gap_right(from, from_byte);
    }
    let gpt = cur(it).text.gpt;
    if to < gpt {
        cur_mut(it).text.gap_left(to, to_byte);
    }
    // Even if we don't record for undo, we must keep the original text
    // because we may have to recover it because of inappropriate byte
    // combining.
    let deletion = if cur(it).bvar(BufferSlot::UndoList) != Qt {
        make_buffer_string_both(it, from, from_byte, to, to_byte, true)
    } else {
        Qnil
    };
    {
        let b = cur_mut(it);
        b.text
            .delete_around_gap(from, from_byte, to_byte, nchars_del);
        b.zv -= nchars_del;
        b.zv_byte -= nbytes_del;
        if b.text.gpt - BEG < b.text.beg_unchanged {
            b.text.beg_unchanged = b.text.gpt - BEG;
        }
        if b.text.z - b.text.gpt < b.text.end_unchanged {
            b.text.end_unchanged = b.text.z - b.text.gpt;
        }
    }
    let gap_size = cur(it).text.gap_size;
    if gap_size < outgoing_insbytes {
        make_gap(it, outgoing_insbytes - gap_size)?;
    }
    // Record the insertion first, so that when we undo, the deletion will
    // be undone first. Thus, undo will insert before deleting, and thus
    // will keep the markers before and after this text separate.
    if !deletion.is_nil() {
        let del_chars = it.heap.string(deletion).nchars();
        record_insert(it, from + del_chars, inschars);
        record_delete(it, from, deletion, false);
    }
    {
        let b = cur_mut(it);
        b.text.insert_at_gap(&outgoing, inschars);
        b.zv += inschars;
        b.zv_byte += outgoing_insbytes;
    }
    // Adjust markers for the deletion and the insertion.
    if markers {
        adjust_markers_for_replace(
            it,
            from,
            from_byte,
            nchars_del,
            nbytes_del,
            inschars,
            outgoing_insbytes,
        );
    } else {
        // The character positions of the markers remain intact, but we
        // still need to update their byte positions, because the deleted
        // and the inserted text might have multibyte sequences which make
        // the original byte positions of the markers invalid.
        adjust_markers_bytepos(
            it,
            from,
            from_byte,
            from + inschars,
            from_byte + outgoing_insbytes,
            true,
        );
    }
    // C: offset_intervals; graft_intervals_into_buffer (later).
    // Relocate point as if it were a marker.
    let (pt, pt_byte) = (cur(it).pt, cur(it).pt_byte);
    if from < pt {
        adjust_point(
            it,
            (from + inschars).delta(pt.min(to)),
            (from_byte + outgoing_insbytes).delta(pt_byte.min(to_byte)),
        );
    }
    {
        let b = cur_mut(it);
        modiff_incr(&mut b.text.modiff, nchars_del + inschars);
        b.text.chars_modiff = b.text.modiff;
    }
    // C: update_search_regs (match data: Phase 4).
    if !inhibit_mod_hooks {
        let gpt = cur(it).text.gpt;
        signal_after_change(it, from, nchars_del, gpt - from)?;
    }
    Ok(())
}

// ----------------------------------------------------------------------
// combine-after-change-calls.
// ----------------------------------------------------------------------

/// C: `Fcombine_after_change_execute_1` — the unwind restoring
/// `combine-after-change-calls`.
fn combine_after_change_execute_1(it: &mut Interp, val: LispObject) {
    it.set_var(Qcombine_after_change_calls, val);
}

eval::defsubr! {
    /// C: `Fcombine_after_change_execute`.
    S_COMBINE_AFTER_CHANGE_EXECUTE = "combine-after-change-execute", min 0;
    fn f_combine_after_change_execute(it) -> eval::EvalResult {
        let list = it.global(g().combine_after_change_list);
        if list.is_nil() {
            return Ok(Qnil);
        }
        // It is rare for combine_after_change_buffer to be invalid, but
        // possible.
        let cbuf = it.global(g().combine_after_change_buffer);
        if !it.heap.is_live_buffer(cbuf) {
            it.set_global(g().combine_after_change_list, Qnil);
            return Ok(Qnil);
        }
        it.with_unwind(|it| combine_after_change_execute_body(it, cbuf, list))
    }
}

fn combine_after_change_execute_body(
    it: &mut Interp,
    cbuf: LispObject,
    list: LispObject,
) -> eval::EvalResult {
    crate::buffer::record_unwind_current_buffer(it);
    crate::buffer::set_buffer(it, cbuf)?;
    // # chars unchanged at beginning of buffer.
    let z = cur(it).text.z;
    let mut beg = (z - BEG) as i64;
    // # chars unchanged at end of buffer.
    let mut end = beg;
    // Total amount of insertion (negative for deletion).
    let mut change: i64 = 0;
    // Scan the various individual changes, accumulating the range info
    // in BEG, END and CHANGE.
    let mut tail = list;
    while tail.is_cons() {
        let mut elt = it.heap.car(tail);
        tail = it.heap.cdr(tail);
        if !elt.is_cons() {
            continue;
        }
        let thisbeg = it.heap.car(elt).as_fixnum().unwrap_or(0);
        elt = it.heap.cdr(elt);
        if !elt.is_cons() {
            continue;
        }
        let thisend = it.heap.car(elt).as_fixnum().unwrap_or(0);
        elt = it.heap.cdr(elt);
        if !elt.is_cons() {
            continue;
        }
        let thischange = it.heap.car(elt).as_fixnum().unwrap_or(0);
        // Merge this range into the accumulated range.
        change += thischange;
        if thisbeg < beg {
            beg = thisbeg;
        }
        if thisend < end {
            end = thisend;
        }
    }
    // Get the current start and end positions of the range that was
    // changed.
    let begpos = BEG.0 as i64 + beg;
    let endpos = z.0 as i64 - end;
    // We are about to handle these, so discard them.
    it.set_global(g().combine_after_change_list, Qnil);
    // Now run the after-change functions for real. Turn off the flag
    // that defers them.
    let combine = it.var(Qcombine_after_change_calls);
    it.record_unwind_protect(combine_after_change_execute_1, combine);
    signal_after_change(
        it,
        CharPos(begpos as usize),
        (endpos - begpos - change).max(0) as usize,
        (endpos - begpos).max(0) as usize,
    )?;
    Ok(Qnil)
}

/// C: `syms_of_insdel`.
pub fn syms_of_insdel(it: &mut Interp) {
    it.defvar_lisp(Qcombine_after_change_calls, Qnil);
    it.defvar_bool(Qinhibit_modification_hooks, false);
    it.register_subrs(&[S_COMBINE_AFTER_CHANGE_EXECUTE]);
}
