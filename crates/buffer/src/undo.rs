//! C: src/undo.c — recording changes on `buffer-undo-list`.
//!
//! `truncate_undo_list` (run from the GC against `undo-limit`) and
//! `record_property_change` (text properties) are later slices.

use eval::Interp;
use lisp_core::*;

use crate::{cur, cur_mut, fix, g};

/// C: `prepare_record` — allocate a cons cell to be the undo boundary
/// after this command.
fn prepare_record(it: &mut Interp) {
    if it.global(g().pending_boundary).is_nil() {
        let cell = it.heap.cons(Qnil, Qnil);
        it.set_global(g().pending_boundary, cell);
    }
}

/// C: `record_point` — record point, if necessary, as it was at the
/// beginning of this command.
fn record_point(it: &mut Interp, beg: CharPos) {
    // Don't record position of pt when undo_inhibit_record_point holds.
    if !it.var(Qundo_inhibit_record_point).is_nil() {
        return;
    }
    // Check whether we are at a boundary now, in case we record the
    // first change.
    let undo_list = cur(it).bvar(BufferSlot::UndoList);
    let at_boundary = !undo_list.is_cons() || it.heap.car(undo_list).is_nil();
    // If this is the first change since save, then record this.
    if cur(it).text.modiff <= cur(it).text.save_modiff {
        record_first_change(it);
    }
    // We may need to record point if we are immediately after a boundary,
    // so that this will be restored correctly after undo. We do not need
    // to do this if point is at the start of a change region since it
    // will be restored there anyway, and we must not do this if the
    // buffer has changed since the last command, since the value of
    // point that we have will be for that buffer, not this.
    let pblc = it.global(g().point_before_last_command_or_undo);
    let bblc = it.global(g().buffer_before_last_command_or_undo);
    if at_boundary && pblc.as_fixnum() != Some(beg.0 as i64) && bblc == it.current_buffer {
        let list = cur(it).bvar(BufferSlot::UndoList);
        let new = it.heap.cons(pblc, list);
        cur_mut(it).set_bvar(BufferSlot::UndoList, new);
    }
}

/// C: `record_insert` — record an insertion of LENGTH characters at BEG.
pub fn record_insert(it: &mut Interp, beg: CharPos, length: usize) {
    if cur(it).bvar(BufferSlot::UndoList) == Qt {
        return;
    }
    prepare_record(it);
    record_point(it, beg);
    // If this is following another insertion and consecutive with it in
    // the buffer, combine the two.
    let undo_list = cur(it).bvar(BufferSlot::UndoList);
    if undo_list.is_cons() {
        let elt = it.heap.car(undo_list);
        if elt.is_cons() {
            let (ecar, ecdr) = (it.heap.car(elt), it.heap.cdr(elt));
            if ecar.is_fixnum() && ecdr.as_fixnum() == Some(beg.0 as i64) {
                it.heap.set_cdr(elt, (beg + length).lisp());
                return;
            }
        }
    }
    let entry = it.heap.cons(beg.lisp(), (beg + length).lisp());
    let new = it.heap.cons(entry, undo_list);
    cur_mut(it).set_bvar(BufferSlot::UndoList, new);
}

/// C: `record_marker_adjustments` — record the adjustments of the
/// markers in [FROM, TO] that a deletion will make.
fn record_marker_adjustments(it: &mut Interp, from: CharPos, to: CharPos) {
    prepare_record(it);
    // C iterates the chain from its head (the newest marker); the loop
    // only conses onto the undo list, never touches the chain.
    let n = cur(it).text.markers.len();
    for i in (0..n).rev() {
        let marker = cur(it).text.markers[i];
        let m = match it.heap.marker(marker) {
            Some(m) => *m,
            None => continue,
        };
        let charpos = m.charpos;
        if from <= charpos && charpos <= to {
            // insertion_type nil markers will end up at the beginning of
            // the re-inserted text after undoing a deletion, and must be
            // adjusted to move them to the correct place.
            // insertion_type t markers will automatically move forward
            // upon re-inserting the deleted text, so we have to arrange
            // for them to move backward to the correct position.
            let adjustment = (if m.insertion_type { to } else { from }).delta(charpos);
            if adjustment != 0 {
                let entry = it.heap.cons(marker, LispObject::from_fixnum(adjustment));
                let list = cur(it).bvar(BufferSlot::UndoList);
                let new = it.heap.cons(entry, list);
                cur_mut(it).set_bvar(BufferSlot::UndoList, new);
            }
        }
    }
}

/// C: `record_delete` — record the deletion of STRING (which was at BEG);
/// RECORD_MARKERS: also the marker adjustments.
pub fn record_delete(it: &mut Interp, beg: CharPos, string: LispObject, record_markers: bool) {
    if cur(it).bvar(BufferSlot::UndoList) == Qt {
        return;
    }
    prepare_record(it);
    record_point(it, beg);
    let nchars = it.heap.string(string).nchars();
    let sbeg = if cur(it).pt == beg + nchars {
        LispObject::from_fixnum(-(beg.0 as i64))
    } else {
        beg.lisp()
    };
    // primitive-undo assumes marker adjustments are recorded immediately
    // before the deletion is recorded. See bug 16818 discussion.
    if record_markers {
        record_marker_adjustments(it, beg, beg + nchars);
    }
    let entry = it.heap.cons(string, sbeg);
    let list = cur(it).bvar(BufferSlot::UndoList);
    let new = it.heap.cons(entry, list);
    cur_mut(it).set_bvar(BufferSlot::UndoList, new);
}

/// C: `record_change` — a replacement of LENGTH characters at BEG.
pub fn record_change(it: &mut Interp, beg: CharPos, length: usize) {
    let s = crate::editfns::make_buffer_string(it, beg, beg + length, true);
    record_delete(it, beg, s, false);
    record_insert(it, beg, length);
}

/// C: `buffer_visited_file_modtime`, src/fileio.c — the modtime encoded
/// as Lisp: 0 for "unknown", -1 for "nonexistent".
fn buffer_visited_file_modtime(b: &Buffer) -> LispObject {
    let ns = b.modtime_nsec;
    if ns < 0 {
        return LispObject::from_fixnum(UNKNOWN_MODTIME_NSECS - ns);
    }
    // A real file modtime (Lisp time list) arrives with files.
    LispObject::from_fixnum(0)
}

/// C: `record_first_change` — the buffer is becoming modified; note the
/// visited file's modtime.
pub fn record_first_change(it: &mut Interp) {
    if cur(it).bvar(BufferSlot::UndoList) == Qt {
        return;
    }
    let modtime = buffer_visited_file_modtime(cur(it));
    let entry = it.heap.cons(Qt, modtime);
    let list = cur(it).bvar(BufferSlot::UndoList);
    let new = it.heap.cons(entry, list);
    cur_mut(it).set_bvar(BufferSlot::UndoList, new);
}

eval::defsubr! {
    /// C: `Fundo_boundary`.
    S_UNDO_BOUNDARY = "undo-boundary", min 0;
    fn f_undo_boundary(it) -> eval::EvalResult {
        let list = cur(it).bvar(BufferSlot::UndoList);
        if list == Qt {
            return Ok(Qnil);
        }
        let tem = it.fcar(list)?;
        if !tem.is_nil() {
            // One way or another, cons nil onto the front of the undo list.
            let pending = it.global(g().pending_boundary);
            if !pending.is_nil() {
                // If we have preallocated the cons cell to use here, use
                // that one.
                it.heap.set_cdr(pending, list);
                cur_mut(it).set_bvar(BufferSlot::UndoList, pending);
                it.set_global(g().pending_boundary, Qnil);
            } else {
                let new = it.heap.cons(Qnil, list);
                cur_mut(it).set_bvar(BufferSlot::UndoList, new);
            }
        }
        it.set(Qundo_auto__last_boundary_cause, Qexplicit)?;
        let pt = cur(it).pt;
        it.set_global(g().point_before_last_command_or_undo, pt.lisp());
        let b = it.current_buffer;
        it.set_global(g().buffer_before_last_command_or_undo, b);
        Ok(Qnil)
    }
}

/// C: `syms_of_undo`.
pub fn syms_of_undo(it: &mut Interp) {
    it.register_subrs(&[S_UNDO_BOUNDARY]);
    it.defvar_int(Qundo_limit, 160000);
    it.defvar_int(Qundo_strong_limit, 240000);
    it.defvar_lisp(Qundo_outer_limit, fix(24000000));
    it.defvar_lisp(Qundo_outer_limit_function, Qnil);
    it.defvar_bool(Qundo_inhibit_record_point, false);
    // C: Qundo_auto__last_boundary_cause is only DEFSYM'd; `undo-boundary`
    // sets it with Fset, which needs a variable: simple.el's defvar.
    // Until simple.el loads, make the set succeed like the C does (Fset
    // on an unbound symbol creates the global value).
}
