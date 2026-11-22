//! C: src/buffer.c — buffer objects: creation, naming, the buffer list,
//! the current buffer, modification flags, killing, multibyteness.
//!
//! Not yet ported (later slices): indirect buffers, overlays,
//! `kill-all-local-variables` and the `local_var_alist` side of
//! `reset_buffer_local_variables` (buffer-local variables), file-related
//! fields (locking, auto-save), windows and frames.

use std::hash::{BuildHasher, Hasher};

use eval::Interp;
use eval::interp::Unwind;
use lisp_core::*;

use crate::editfns::{record_unwind_protect_excursion, widen};
use crate::insdel::{del_range, del_range_2, insert_1_both};
use crate::marker::f_make_marker;
use crate::{bool_to_lisp, buf, buf_mut, cur, cur_mut, fix, g};

type R = Result<(), Unwind>;

/// C: `safe_calln` with no arguments — call FN, turning any error into
/// nil (`internal_condition_case_n` on `Qt` with `safe_eval_handler`,
/// whose log entry goes to *Messages*, which does not exist yet).
fn safe_call0(it: &mut Interp, f: LispObject) -> LispObject {
    let idx = it.push_handler_pub(eval::interp::HandlerKind::ConditionCase { conditions: Qt });
    let r = it.call0(f);
    it.pop_handler_pub(idx);
    match r {
        Ok(v) => v,
        Err(Unwind::Signal { .. }) => Qnil,
        // A throw is not an error; it cannot be swallowed here, but with
        // no catch frame between us and the caller C would have jumped
        // past us too — treat it as nil as the nearest honest behavior.
        Err(Unwind::Throw { .. }) => Qnil,
    }
}

/// C: `nsberror` — "No buffer named %s" / "Invalid buffer argument".
pub fn nsberror(it: &mut Interp, spec: LispObject) -> Unwind {
    if spec.is_string() {
        let name = String::from_utf8_lossy(it.heap.string(spec).bytes()).into_owned();
        return it.error(&format!("No buffer named {name}"));
    }
    it.error("Invalid buffer argument")
}

/// C: `BUFFER_HIDDEN_P` — the name starts with a space.
pub fn buffer_hidden_p(it: &Interp, b: LispObject) -> bool {
    let name = buf(it, b).bvar(BufferSlot::Name);
    name.is_string() && it.heap.string(name).bytes().first() == Some(&b' ')
}

/// C: `Fget_buffer`.
pub fn get_buffer(it: &mut Interp, buffer_or_name: LispObject) -> eval::EvalResult {
    if it.heap.is_buffer(buffer_or_name) {
        return Ok(buffer_or_name);
    }
    it.check_string(buffer_or_name)?;
    // C: assoc_ignore_text_properties over Vbuffer_alist.
    let mut tail = it.heap.buffer_alist();
    while tail.is_cons() {
        let elt = it.heap.car(tail);
        let name = it.heap.car(elt);
        if it.string_equal(name, buffer_or_name)? != Qnil {
            return Ok(it.heap.cdr(elt));
        }
        tail = it.heap.cdr(tail);
    }
    Ok(Qnil)
}

/// C: `run_buffer_list_update_hook`.
pub fn run_buffer_list_update_hook(it: &mut Interp, b: LispObject) -> R {
    let run_hooks = it.var(Qrun_hooks);
    if run_hooks.is_nil() || buf(it, b).inhibit_buffer_hooks {
        return Ok(());
    }
    it.call1(run_hooks, Qbuffer_list_update_hook)?;
    Ok(())
}

/// C: `reset_buffer` — reset the fields of B that are not Lisp variables
/// to their initial values.
pub fn reset_buffer(it: &mut Interp, b: LispObject) {
    let directory = if it.current_buffer.is_nil() {
        Qnil
    } else {
        cur(it).bvar(BufferSlot::Directory)
    };
    let defaults = it.heap.buffer_defaults();
    let (d_mb, d_cursor, d_spacing) = {
        let d = buf(it, defaults);
        (
            d.bvar(BufferSlot::EnableMultibyteCharacters),
            d.bvar(BufferSlot::CursorType),
            d.bvar(BufferSlot::ExtraLineSpacing),
        )
    };
    let b = buf_mut(it, b);
    b.set_bvar(BufferSlot::Filename, Qnil);
    b.set_bvar(BufferSlot::FileTruename, Qnil);
    b.set_bvar(BufferSlot::Directory, directory);
    b.modtime_nsec = UNKNOWN_MODTIME_NSECS;
    b.modtime_size = -1;
    b.set_bvar(BufferSlot::SaveLength, fix(0));
    b.last_window_start = 1;
    // It is more conservative to start out "changed" than "unchanged".
    b.clip_changed = false;
    b.prevent_redisplay_optimizations_p = true;
    b.long_line_optimizations_p = false;
    b.set_bvar(BufferSlot::BackedUp, Qnil);
    b.set_bvar(BufferSlot::LocalMinorModes, Qnil);
    b.auto_save_modified = 0;
    b.set_bvar(BufferSlot::AutoSaveFileName, Qnil);
    b.set_bvar(BufferSlot::ReadOnly, Qnil);
    b.set_bvar(BufferSlot::MarkActive, Qnil);
    b.set_bvar(BufferSlot::PointBeforeScroll, Qnil);
    b.set_bvar(BufferSlot::FileFormat, Qnil);
    b.set_bvar(BufferSlot::AutoSaveFileFormat, Qt);
    b.set_bvar(BufferSlot::LastSelectedWindow, Qnil);
    b.set_bvar(BufferSlot::DisplayCount, fix(0));
    b.set_bvar(BufferSlot::DisplayTime, Qnil);
    b.set_bvar(BufferSlot::EnableMultibyteCharacters, d_mb);
    b.set_bvar(BufferSlot::CursorType, d_cursor);
    b.set_bvar(BufferSlot::ExtraLineSpacing, d_spacing);
    b.set_bvar(BufferSlot::TsParserList, Qnil);
    b.display_error_modiff = 0;
}

/// C: `reset_buffer_local_variables` — reset B's local variables to their
/// defaults. PERMANENT_TOO as in C: 0 keeps `permanent-local` variables,
/// 1 drops the whole `local_var_alist` without looking, 2 kills even the
/// permanent ones. (The case tables arrive with char-tables.)
pub fn reset_buffer_local_variables(it: &mut Interp, b: LispObject, permanent_too: i32) -> R {
    let fundamental = it.global(g().qs_fundamental);
    let defaults = it.heap.buffer_defaults();
    // A stack copy of the defaults (77 handles), not a heap allocation.
    let default_slots: [LispObject; N_BUFFER_SLOTS] = buf(it, defaults)
        .slots
        .as_slice()
        .try_into()
        .expect("buffer_defaults has every slot");
    // Reset all (or most) per-buffer variables to their defaults.
    if permanent_too == 1 {
        buf_mut(it, b).set_bvar(BufferSlot::LocalVarAlist, Qnil);
    } else {
        let mut tmp = buf(it, b).bvar(BufferSlot::LocalVarAlist);
        let mut last = Qnil;
        while tmp.is_cons() {
            let next = it.heap.cdr(tmp);
            let elt = it.heap.car(tmp);
            let local_var = it.heap.car(elt);
            let prop = it.fget(local_var, Qpermanent_local)?;
            // Watchers are run *before* modifying the var.
            if it.heap.symbol(local_var).trapped_write == TrappedWrite::Trapped {
                let cb = it.current_buffer;
                it.notify_variable_watchers(local_var, Qnil, Qmakunbound, cb)?;
            }
            // Need not do anything if some other buffer's binding is now
            // cached.
            if let Redirect::Localized(idx) = it.heap.symbol(local_var).redirect
                && it.heap.blv(idx).where_ == Some(b)
            {
                // Symbol is set up for this buffer's old local value: swap
                // it out!
                it.heap.swap_in_global_binding(local_var);
            }
            if !prop.is_nil() && permanent_too == 0 {
                // If permanent-local, keep it.
                last = tmp;
                if prop == Qpermanent_local_hook {
                    // This is a partially permanent hook variable. Preserve
                    // only the elements that want to be preserved.
                    let list = it.heap.cdr(elt);
                    let mut newlist = if !list.is_cons() {
                        list
                    } else {
                        let mut acc = Qnil;
                        let mut l = list;
                        while l.is_cons() {
                            let e = it.heap.car(l);
                            // Preserve element ELT if it's t, or if it is a
                            // function with a `permanent-local-hook'
                            // property.
                            if e == Qt
                                || (e.is_symbol() && !it.fget(e, Qpermanent_local_hook)?.is_nil())
                            {
                                acc = it.heap.cons(e, acc);
                            }
                            l = it.heap.cdr(l);
                        }
                        acc
                    };
                    // C: Fnreverse (newlist) — unconditionally, so a
                    // non-list value signals wrong-type-argument arrayp.
                    newlist = it.fnreverse(newlist)?;
                    if it.heap.symbol(local_var).trapped_write == TrappedWrite::Trapped {
                        let cb = it.current_buffer;
                        it.notify_variable_watchers(local_var, newlist, Qmakunbound, cb)?;
                    }
                    it.heap.set_cdr(elt, newlist);
                }
            } else if last.is_nil() {
                // Delete this local variable.
                buf_mut(it, b).set_bvar(BufferSlot::LocalVarAlist, next);
            } else {
                it.heap.set_cdr(last, next);
            }
            tmp = next;
        }
    }
    let bb = buf_mut(it, b);
    // Reset the major mode to Fundamental, together with all the things
    // that depend on the major mode. default-major-mode is handled at a
    // higher level. We ignore it here.
    bb.set_bvar(BufferSlot::MajorMode, Qfundamental_mode);
    bb.set_bvar(BufferSlot::Keymap, Qnil);
    bb.set_bvar(BufferSlot::ModeName, fundamental);
    // C: the standard case table and its extras (char-tables: later).
    bb.set_bvar(BufferSlot::DowncaseTable, Qnil);
    bb.set_bvar(BufferSlot::UpcaseTable, Qnil);
    bb.set_bvar(BufferSlot::CaseCanonTable, Qnil);
    bb.set_bvar(BufferSlot::CaseEqvTable, Qnil);
    bb.set_bvar(BufferSlot::InvisibilitySpec, Qt);
    for i in 0..LAST_PER_BUFFER_IDX {
        let permanent = BufferSlot::ALL
            .iter()
            .any(|s| s.local_flag() as usize == i && s.permanent_local());
        if permanent_too != 0 || !permanent {
            bb.local_flags[i] = 0;
        }
    }
    // For each slot that has a default value, copy that into the slot.
    for slot in BufferSlot::ALL {
        if slot == BufferSlot::UndoList {
            continue;
        }
        let idx = slot.local_flag();
        if idx > 0 && (permanent_too != 0 || !slot.permanent_local()) {
            bb.set_bvar(slot, default_slots[slot as usize]);
        }
    }
    Ok(())
}

eval::defsubr! {
    /// C: `Fkill_all_local_variables`.
    S_KILL_ALL_LOCAL_VARIABLES = "kill-all-local-variables", min 0;
    fn f_kill_all_local_variables(it, kill_permanent) -> eval::EvalResult {
        it.run_hook(Qchange_major_mode_hook)?;
        // Actually eliminate all local bindings of this buffer.
        let cb = it.current_buffer;
        reset_buffer_local_variables(it, cb, if kill_permanent.is_nil() { 0 } else { 2 })?;
        // C: bset_update_mode_line (redisplay).
        Ok(Qnil)
    }
}

/// C: `Fget_buffer_create`.
pub fn get_buffer_create(
    it: &mut Interp,
    buffer_or_name: LispObject,
    inhibit_buffer_hooks: LispObject,
) -> eval::EvalResult {
    let buffer = get_buffer(it, buffer_or_name)?;
    if !buffer.is_nil() {
        return Ok(buffer);
    }
    if it.heap.string(buffer_or_name).nchars() == 0 {
        return Err(it.error("Empty string for buffer name is not allowed"));
    }
    // An ordinary buffer uses its own struct buffer_text; a 20-byte gap,
    // all counters 1 (BufferText::new).
    let mut b = Buffer::new();
    b.set_bvar(BufferSlot::WidthTable, Qnil);
    b.prevent_redisplay_optimizations_p = true;
    // An ordinary buffer normally doesn't need markers to handle BEGV
    // and ZV.
    b.set_bvar(BufferSlot::PtMarker, Qnil);
    b.set_bvar(BufferSlot::BegvMarker, Qnil);
    b.set_bvar(BufferSlot::ZvMarker, Qnil);
    // C: Fcopy_sequence + set_string_intervals (name, NULL).
    let name = {
        let s = it.heap.string(buffer_or_name);
        let (bytes, nchars, mb) = (s.bytes().to_vec(), s.nchars(), s.is_multibyte());
        it.heap.make_specified_string(&bytes, nchars, mb)
    };
    b.set_bvar(BufferSlot::Name, name);
    b.set_bvar(BufferSlot::LastName, name);
    b.inhibit_buffer_hooks = !inhibit_buffer_hooks.is_nil();
    let hidden = it.heap.string(name).bytes().first() == Some(&b' ');
    b.set_bvar(BufferSlot::UndoList, if hidden { Qt } else { Qnil });
    let buffer = it.heap.make_buffer(b);
    reset_buffer(it, buffer);
    reset_buffer_local_variables(it, buffer, 1)?;
    let mark = f_make_marker(it, &[])?;
    buf_mut(it, buffer).set_bvar(BufferSlot::Mark, mark);
    buf_mut(it, buffer).text.markers.clear();
    // Put this in the alist of all live buffers.
    let entry = it.heap.cons(name, buffer);
    let cell = it.heap.list(&[entry]);
    let alist = it.heap.buffer_alist();
    let alist = it.fnconc(&[alist, cell])?;
    it.heap.set_buffer_alist(alist);
    run_buffer_list_update_hook(it, buffer)?;
    Ok(buffer)
}

eval::defsubr! {
    /// C: `Fgenerate_new_buffer_name`.
    S_GENERATE_NEW_BUFFER_NAME = "generate-new-buffer-name", min 1;
    fn f_generate_new_buffer_name(it, name, ignore) -> eval::EvalResult {
        it.check_string(name)?;
        if (!ignore.is_nil() && it.string_equal(name, ignore)? != Qnil)
            || get_buffer(it, name)?.is_nil()
        {
            return Ok(name);
        }
        let genbase = if it.heap.string(name).bytes().first() != Some(&b' ') {
            // See bug#1229.
            name
        } else {
            // C: get_random () % 1000000 — necessarily unreproducible.
            let r = std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish()
                % 1_000_000;
            let suffix = it.heap.make_string(&format!("-{r}"));
            let candidate = it.concat_to_string(&[name, suffix])?;
            if get_buffer(it, candidate)?.is_nil() {
                return Ok(candidate);
            }
            candidate
        };
        let mut count: i64 = 2;
        loop {
            let suffix = it.heap.make_string(&format!("<{count}>"));
            let gentemp = it.concat_to_string(&[genbase, suffix])?;
            if (!ignore.is_nil() && it.string_equal(gentemp, ignore)? != Qnil)
                || get_buffer(it, gentemp)?.is_nil()
            {
                return Ok(gentemp);
            }
            count += 1;
        }
    }
}

eval::defsubr! {
    /// C: `Fbuffer_live_p`.
    S_BUFFER_LIVE_P = "buffer-live-p", min 1;
    fn f_buffer_live_p(it, object) -> eval::EvalResult {
        Ok(bool_to_lisp(it.heap.is_live_buffer(object)))
    }
}

eval::defsubr! {
    /// C: `Fbuffer_list` — the frame-specific ordering arrives with frames.
    S_BUFFER_LIST = "buffer-list", min 0;
    fn f_buffer_list(it, _frame) -> eval::EvalResult {
        let mut out = Vec::new();
        let mut tail = it.heap.buffer_alist();
        while tail.is_cons() {
            let elt = it.heap.car(tail);
            out.push(it.heap.cdr(elt));
            tail = it.heap.cdr(tail);
        }
        Ok(it.heap.list(&out))
    }
}

eval::defsubr! {
    S_GET_BUFFER = "get-buffer", min 1;
    fn f_get_buffer(it, buffer_or_name) -> eval::EvalResult {
        get_buffer(it, buffer_or_name)
    }
}

eval::defsubr! {
    S_GET_BUFFER_CREATE = "get-buffer-create", min 1;
    fn f_get_buffer_create(it, buffer_or_name, inhibit_buffer_hooks) -> eval::EvalResult {
        get_buffer_create(it, buffer_or_name, inhibit_buffer_hooks)
    }
}

eval::defsubr! {
    /// C: `Fbuffer_name`.
    S_BUFFER_NAME = "buffer-name", min 0;
    fn f_buffer_name(it, buffer) -> eval::EvalResult {
        let b = it.decode_buffer(buffer)?;
        Ok(buf(it, b).bvar(BufferSlot::Name))
    }
}

eval::defsubr! {
    /// C: `Fbuffer_last_name`.
    S_BUFFER_LAST_NAME = "buffer-last-name", min 0;
    fn f_buffer_last_name(it, buffer) -> eval::EvalResult {
        let b = it.decode_buffer(buffer)?;
        Ok(buf(it, b).bvar(BufferSlot::LastName))
    }
}

eval::defsubr! {
    /// C: `Fbuffer_file_name`.
    S_BUFFER_FILE_NAME = "buffer-file-name", min 0;
    fn f_buffer_file_name(it, buffer) -> eval::EvalResult {
        let b = it.decode_buffer(buffer)?;
        Ok(buf(it, b).bvar(BufferSlot::Filename))
    }
}

eval::defsubr! {
    /// C: `Fbuffer_base_buffer`.
    S_BUFFER_BASE_BUFFER = "buffer-base-buffer", min 0;
    fn f_buffer_base_buffer(it, buffer) -> eval::EvalResult {
        let b = it.decode_buffer(buffer)?;
        Ok(buf(it, b).base_buffer.unwrap_or(Qnil))
    }
}

/// C: `Fbuffer_modified_p`.
pub fn buffer_modified_p(it: &Interp, b: LispObject) -> LispObject {
    let b = buf(it, b);
    if b.text.save_modiff < b.text.modiff {
        if b.auto_save_modified == b.text.modiff {
            Qautosaved
        } else {
            Qt
        }
    } else {
        Qnil
    }
}

eval::defsubr! {
    S_BUFFER_MODIFIED_P = "buffer-modified-p", min 0;
    fn f_buffer_modified_p(it, buffer) -> eval::EvalResult {
        let b = it.decode_buffer(buffer)?;
        Ok(buffer_modified_p(it, b))
    }
}

eval::defsubr! {
    /// C: `Fforce_mode_line_update` — redisplay bookkeeping only.
    S_FORCE_MODE_LINE_UPDATE = "force-mode-line-update", min 0;
    fn f_force_mode_line_update(it, all) -> eval::EvalResult {
        if !all.is_nil() {
            cur_mut(it).prevent_redisplay_optimizations_p = true;
        }
        // C: else if the buffer is shown in a window (none yet).
        Ok(all)
    }
}

eval::defsubr! {
    /// C: `Frestore_buffer_modified_p`. File locking arrives with files.
    S_RESTORE_BUFFER_MODIFIED_P = "restore-buffer-modified-p", min 1;
    fn f_restore_buffer_modified_p(it, flag) -> eval::EvalResult {
        let b = cur_mut(it);
        if flag.is_nil() {
            // This unavoidably sets recent-auto-save-p to nil.
            b.text.save_modiff = b.text.modiff;
        } else {
            // If SAVE_MODIFF == auto_save_modified == MODIFF, we can either
            // decrease SAVE_MODIFF and auto_save_modified or increase MODIFF.
            if b.text.save_modiff >= b.text.modiff {
                b.text.save_modiff = modiff_incr(&mut b.text.modiff, 1);
            }
            if flag == Qautosaved {
                b.auto_save_modified = b.text.modiff;
            }
        }
        Ok(flag)
    }
}

eval::defsubr! {
    /// C: `Fset_buffer_modified_p`.
    S_SET_BUFFER_MODIFIED_P = "set-buffer-modified-p", min 1;
    fn f_set_buffer_modified_p(it, flag) -> eval::EvalResult {
        f_restore_buffer_modified_p(it, &[flag])?;
        f_force_mode_line_update(it, &[Qnil])
    }
}

eval::defsubr! {
    /// C: `Fbuffer_modified_tick`.
    S_BUFFER_MODIFIED_TICK = "buffer-modified-tick", min 0;
    fn f_buffer_modified_tick(it, buffer) -> eval::EvalResult {
        let b = it.decode_buffer(buffer)?;
        Ok(LispObject::from_fixnum(buf(it, b).text.modiff))
    }
}

eval::defsubr! {
    /// C: `Finternal__set_buffer_modified_tick`.
    S_INTERNAL_SET_BUFFER_MODIFIED_TICK = "internal--set-buffer-modified-tick", min 1;
    fn f_internal_set_buffer_modified_tick(it, arg0, buffer) -> eval::EvalResult {
        let tick = it.check_fixnum(arg0)?;
        let b = it.decode_buffer(buffer)?;
        buf_mut(it, b).text.modiff = tick;
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Fbuffer_chars_modified_tick`.
    S_BUFFER_CHARS_MODIFIED_TICK = "buffer-chars-modified-tick", min 0;
    fn f_buffer_chars_modified_tick(it, buffer) -> eval::EvalResult {
        let b = it.decode_buffer(buffer)?;
        Ok(LispObject::from_fixnum(buf(it, b).text.chars_modiff))
    }
}

eval::defsubr! {
    /// C: `Frename_buffer`.
    S_RENAME_BUFFER = "rename-buffer", min 1;
    fn f_rename_buffer(it, newname, unique) -> eval::EvalResult {
        let mut newname = newname;
        let requestedname = newname;
        let oldname = cur(it).bvar(BufferSlot::Name);
        it.check_string(newname)?;
        if it.heap.string(newname).nchars() == 0 {
            return Err(it.error("Empty string is invalid as a buffer name"));
        }
        let tem = get_buffer(it, newname)?;
        if !tem.is_nil() {
            // Don't short-circuit if UNIQUE is t. That is a useful way to
            // rename the buffer automatically so you can create another
            // with the original name. It makes UNIQUE equivalent to
            // (rename-buffer (generate-new-buffer-name NEWNAME)).
            if unique.is_nil() && tem == it.current_buffer {
                return Ok(oldname);
            }
            if !unique.is_nil() {
                newname = f_generate_new_buffer_name(it, &[newname, oldname])?;
            } else {
                let n = String::from_utf8_lossy(it.heap.string(newname).bytes()).into_owned();
                return Err(it.error(&format!("Buffer name `{n}' is in use")));
            }
        }
        let cur_buf = it.current_buffer;
        {
            let b = cur_mut(it);
            b.set_bvar(BufferSlot::LastName, oldname);
            b.set_bvar(BufferSlot::Name, newname);
        }
        let alist = it.heap.buffer_alist();
        let cell = it.frassq(cur_buf, alist)?;
        if cell.is_cons() {
            it.heap.set_car(cell, newname);
        }
        let (filename, autosave) = {
            let b = cur(it);
            (
                b.bvar(BufferSlot::Filename),
                b.bvar(BufferSlot::AutoSaveFileName),
            )
        };
        if filename.is_nil() && !autosave.is_nil() {
            it.call0(Qrename_auto_save_file)?;
        }
        run_buffer_list_update_hook(it, cur_buf)?;
        it.call2(Quniquify__rename_buffer_advice, requestedname, unique)?;
        // Refetch since that last call may have done GC.
        Ok(cur(it).bvar(BufferSlot::Name))
    }
}

/// C: `candidate_buffer`.
fn candidate_buffer(it: &Interp, b: LispObject, buffer: LispObject) -> bool {
    it.heap.is_buffer(b) && b != buffer && it.heap.is_live_buffer(b) && !buffer_hidden_p(it, b)
}

/// C: `Fother_buffer`. Without frames the frame's buffer list is empty;
/// `visible_ok` has no effect (no windows); the fallback calls
/// `get-scratch-buffer-create` under `safe_calln` (errors → nil).
pub fn other_buffer(
    it: &mut Interp,
    buffer: LispObject,
    _visible_ok: LispObject,
    _frame: LispObject,
) -> eval::EvalResult {
    let mut tail = it.heap.buffer_alist();
    while tail.is_cons() {
        let b = it.heap.cdr(it.heap.car(tail));
        if candidate_buffer(it, b, buffer) {
            return Ok(b);
        }
        tail = it.heap.cdr(tail);
    }
    Ok(safe_call0(it, Qget_scratch_buffer_create))
}

eval::defsubr! {
    S_OTHER_BUFFER = "other-buffer", min 0;
    fn f_other_buffer(it, buffer, visible_ok, frame) -> eval::EvalResult {
        other_buffer(it, buffer, visible_ok, frame)
    }
}

eval::defsubr! {
    /// C: `Fbuffer_enable_undo`.
    S_BUFFER_ENABLE_UNDO = "buffer-enable-undo", min 0;
    fn f_buffer_enable_undo(it, buffer) -> eval::EvalResult {
        let real_buffer = if buffer.is_nil() {
            it.current_buffer
        } else {
            let b = get_buffer(it, buffer)?;
            if b.is_nil() {
                return Err(nsberror(it, buffer));
            }
            b
        };
        let b = buf_mut(it, real_buffer);
        if b.bvar(BufferSlot::UndoList) == Qt {
            b.set_bvar(BufferSlot::UndoList, Qnil);
        }
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Fkill_buffer`. Windows, frames, processes, threads, file locks,
    /// indirect buffers and the interactive save query are later phases.
    S_KILL_BUFFER = "kill-buffer", min 0;
    fn f_kill_buffer(it, buffer_or_name) -> eval::EvalResult {
        let buffer = if buffer_or_name.is_nil() {
            it.current_buffer
        } else {
            get_buffer(it, buffer_or_name)?
        };
        if buffer.is_nil() {
            return Err(nsberror(it, buffer_or_name));
        }
        // Avoid trouble for buffer already dead.
        if !it.heap.is_live_buffer(buffer) {
            return Ok(Qnil);
        }
        // Run hooks with the buffer to be killed as the current buffer.
        {
            let outcome = it.with_unwind(|it| {
                record_unwind_protect_excursion(it)?;
                kill_buffer_run_hooks(it, buffer)
            })?;
            if outcome != Qunbound {
                return Ok(outcome);
            }
        }
        // If the hooks have killed the buffer, exit now.
        if !it.heap.is_live_buffer(buffer) {
            return Ok(Qt);
        }
        // Make this buffer not be current. Exit if it is the sole visible
        // buffer.
        if buffer == it.current_buffer {
            let tem = other_buffer(it, buffer, Qnil, Qnil)?;
            set_buffer(it, tem)?;
            if buffer == it.current_buffer {
                return Ok(Qnil);
            }
        }
        // Now there is no question: we can kill the buffer.
        // Once the buffer is removed from Vbuffer_alist, its undo_list field
        // is not traced by the GC in the same way. So set it to nil early.
        buf_mut(it, buffer).set_bvar(BufferSlot::UndoList, Qnil);
        // Remove the buffer from the list of all buffers.
        let alist = it.heap.buffer_alist();
        let cell = it.frassq(buffer, alist)?;
        let alist = it.fdelq(cell, alist)?;
        it.heap.set_buffer_alist(alist);
        // Unchain all markers of this buffer and leave them pointing nowhere.
        let markers = std::mem::take(&mut buf_mut(it, buffer).text.markers);
        for m in markers {
            if let Some(m) = it.heap.marker_mut(m) {
                m.buffer = None;
            }
        }
        // Reset the local variables, so that this buffer's local values
        // won't be protected from GC. They would be protected if they
        // happened to remain cached in their symbols. This gets rid of them
        // for certain.
        reset_buffer_local_variables(it, buffer, 1)?;
        {
            let b = buf_mut(it, buffer);
            let name = b.bvar(BufferSlot::Name);
            b.set_bvar(BufferSlot::LastName, name);
            b.set_bvar(BufferSlot::Name, Qnil);
            // No one shares our buffer text, can free it.
            b.text = BufferText::new();
            b.set_bvar(BufferSlot::WidthTable, Qnil);
        }
        // The killed buffer is no longer in Vbuffer_alist: root it while the
        // hook runs.
        it.with_root(buffer, |it| run_buffer_list_update_hook(it, buffer))?;
        Ok(Qt)
    }
}

/// The hook-running block of `Fkill_buffer`, inside its excursion.
/// Returns `Qunbound` to go on killing, otherwise the value to return.
fn kill_buffer_run_hooks(it: &mut Interp, buffer: LispObject) -> eval::EvalResult {
    it.set_buffer_internal(buffer);
    let inhibit = buf(it, buffer).inhibit_buffer_hooks;
    // First run the query functions; if any query is answered no, don't
    // kill the buffer.
    if !inhibit {
        let tem = it.run_hook_with_args_until_failure_list(Qkill_buffer_query_functions, &[])?;
        if tem.is_nil() {
            return Ok(Qnil);
        }
    }
    // C: the modified-buffer query is interactive only; the auto-save
    // file deletion needs an auto-save file.
    // If the hooks have killed the buffer, exit now.
    if !it.heap.is_live_buffer(buffer) {
        return Ok(Qt);
    }
    // Then run the hooks.
    if !inhibit {
        it.run_hook(Qkill_buffer_hook)?;
    }
    Ok(Qunbound)
}

eval::defsubr! {
    /// C: `Fbury_buffer_internal` — the `Vbuffer_alist` part (frames later).
    S_BURY_BUFFER_INTERNAL = "bury-buffer-internal", min 1;
    fn f_bury_buffer_internal(it, buffer) -> eval::EvalResult {
        it.check_buffer(buffer)?;
        let alist = it.heap.buffer_alist();
        let aelt = it.frassq(buffer, alist)?;
        let aelt_cons = it.fmemq(aelt, alist)?;
        let alist = it.fdelq(aelt, alist)?;
        it.heap.set_cdr(aelt_cons, Qnil);
        let alist = it.fnconc(&[alist, aelt_cons])?;
        it.heap.set_buffer_alist(alist);
        run_buffer_list_update_hook(it, buffer)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Fset_buffer_major_mode`.
    S_SET_BUFFER_MAJOR_MODE = "set-buffer-major-mode", min 1;
    fn f_set_buffer_major_mode(it, buffer) -> eval::EvalResult {
        it.check_buffer(buffer)?;
        if !it.heap.is_live_buffer(buffer) {
            return Err(it.error("Attempt to set major mode for a dead buffer"));
        }
        let name = buf(it, buffer).bvar(BufferSlot::Name);
        let function = if it.heap.string(name).bytes() == b"*scratch*" {
            let sym = it.heap.intern("initial-major-mode");
            it.find_symbol_value(sym)?
        } else {
            let defaults = it.heap.buffer_defaults();
            let mut function = buf(it, defaults).bvar(BufferSlot::MajorMode);
            let cur_mode = cur(it).bvar(BufferSlot::MajorMode);
            if function.is_nil() && it.fget(cur_mode, Qmode_class)?.is_nil() {
                function = cur_mode;
            }
            function
        };
        // If function is `fundamental-mode', allow it to run so that
        // `run-mode-hooks' and thus `hack-local-variables' get run.
        if function.is_nil() {
            return Ok(Qnil);
        }
        // To select a nonfundamental mode, select the buffer temporarily and
        // then call the mode function.
        it.with_unwind(|it| {
            record_unwind_current_buffer(it);
            set_buffer(it, buffer)?;
            it.call0(function)?;
            Ok(Qnil)
        })
    }
}

eval::defsubr! {
    /// C: `Fcurrent_buffer`.
    S_CURRENT_BUFFER = "current-buffer", min 0;
    fn f_current_buffer(it) -> eval::EvalResult {
        Ok(it.current_buffer)
    }
}

/// C: `Fset_buffer`.
pub fn set_buffer(it: &mut Interp, buffer_or_name: LispObject) -> eval::EvalResult {
    let buffer = get_buffer(it, buffer_or_name)?;
    if buffer.is_nil() {
        return Err(nsberror(it, buffer_or_name));
    }
    if !it.heap.is_live_buffer(buffer) {
        return Err(it.error("Selecting deleted buffer"));
    }
    it.set_buffer_internal(buffer);
    Ok(buffer)
}

eval::defsubr! {
    S_SET_BUFFER = "set-buffer", min 1;
    fn f_set_buffer(it, buffer_or_name) -> eval::EvalResult {
        set_buffer(it, buffer_or_name)
    }
}

/// C: `set_buffer_if_live` — the unwind function of
/// `record_unwind_current_buffer`.
pub fn set_buffer_if_live(it: &mut Interp, buffer: LispObject) {
    if it.heap.is_live_buffer(buffer) {
        it.set_buffer_internal(buffer);
    }
}

/// C: `record_unwind_current_buffer`.
pub fn record_unwind_current_buffer(it: &mut Interp) {
    let b = it.current_buffer;
    it.record_unwind_protect(set_buffer_if_live, b);
}

/// C: `Fbarf_if_buffer_read_only`. (`inhibit-read-only` text properties
/// arrive with buffer text properties.)
pub fn barf_if_buffer_read_only(it: &mut Interp, position: LispObject) -> R {
    if !position.is_nil() {
        it.check_fixnum(position)?;
    }
    let read_only = cur(it).bvar(BufferSlot::ReadOnly);
    if !read_only.is_nil() && it.var(Qinhibit_read_only).is_nil() {
        let b = it.current_buffer;
        return Err(it.xsignal1(Qbuffer_read_only, b));
    }
    Ok(())
}

eval::defsubr! {
    S_BARF_IF_BUFFER_READ_ONLY = "barf-if-buffer-read-only", min 0;
    fn f_barf_if_buffer_read_only(it, position) -> eval::EvalResult {
        barf_if_buffer_read_only(it, position)?;
        Ok(Qnil)
    }
}

eval::defsubr! {
    /// C: `Ferase_buffer`.
    S_ERASE_BUFFER = "erase-buffer", min 0;
    fn f_erase_buffer(it) -> eval::EvalResult {
        crate::editfns::labeled_restrictions_remove_in_current_buffer(it)?;
        widen(it)?;
        let z = cur(it).text.z;
        del_range(it, BEG, z)?;
        let b = cur_mut(it);
        b.last_window_start = 1;
        // Prevent warnings, or suspension of auto saving, that would happen
        // if future size is less than past size. Use of erase-buffer implies
        // that the future text is not really related to the past text.
        b.set_bvar(BufferSlot::SaveLength, fix(0));
        Ok(Qnil)
    }
}

/// C: `advance_to_char_boundary`, src/buffer.c.
fn advance_to_char_boundary(b: &Buffer, byte_pos: BytePos) -> BytePos {
    if byte_pos == BEG_BYTE {
        // Beginning of buffer is always a character boundary.
        return BEG_BYTE;
    }
    let mut byte_pos = byte_pos;
    let c = b.text.fetch_byte(byte_pos);
    if c & 0xC0 == 0x80 {
        // We should advance BYTE_POS only when C is a constituent of a
        // multibyte sequence.
        let orig_byte_pos = byte_pos;
        loop {
            byte_pos -= 1;
            let c = b.text.fetch_byte(byte_pos);
            if c & 0xC0 != 0x80 || byte_pos <= BEG_BYTE {
                break;
            }
        }
        byte_pos += b.text.next_char_len(byte_pos);
        if byte_pos < orig_byte_pos {
            byte_pos = orig_byte_pos;
        }
    }
    byte_pos
}

/// C: `chars_in_text` over the bytes [FROM_BYTE, TO_BYTE) of the current
/// buffer's text when it is (being made) multibyte.
fn chars_in_range(b: &Buffer, from_byte: BytePos, to_byte: BytePos) -> usize {
    character::multibyte_chars_in_text(&b.text.copy_bytes(from_byte, to_byte))
}

eval::defsubr! {
    /// C: `Fset_buffer_multibyte`. Intervals, overlays, indirect buffers,
    /// windows and processes are later slices.
    S_SET_BUFFER_MULTIBYTE = "set-buffer-multibyte", min 1;
    fn f_set_buffer_multibyte(it, flag) -> eval::EvalResult {
        let (narrowed, old_undo, is_mb) = {
            let b = cur(it);
            (
                b.text.z != b.zv || BEG != b.begv,
                b.bvar(BufferSlot::UndoList),
                b.multibyte(),
            )
        };
        let modified_p = !buffer_modified_p(it, it.current_buffer).is_nil();
        // Do nothing if nothing actually changes.
        if flag.is_nil() == !is_mb {
            return Ok(flag);
        }
        // Don't record these buffer changes. We will put a special undo
        // entry instead.
        cur_mut(it).set_bvar(BufferSlot::UndoList, Qt);
        if narrowed {
            return Err(it.error("Changing multibyteness in a narrowed buffer"));
        }
        if flag.is_nil() {
            {
                let b = cur_mut(it);
                b.set_bvar(BufferSlot::EnableMultibyteCharacters, Qnil);
                b.text.z = CharPos(b.text.z_byte.0);
                b.begv = CharPos(b.begv_byte.0);
                b.zv = CharPos(b.zv_byte.0);
                b.text.gpt = CharPos(b.text.gpt_byte.0);
                b.pt = CharPos(b.pt_byte.0);
                let n = b.text.markers.len();
                for i in 0..n {
                    let m = cur(it).text.markers[i];
                    if let Some(m) = it.heap.marker_mut(m) {
                        m.charpos = CharPos(m.bytepos.0);
                    }
                }
            }
            // Convert multibyte form of 8-bit characters to unibyte. The
            // buffer is unibyte now: character and byte positions coincide,
            // so POS walks bytes.
            let mut pos = BEG_BYTE;
            loop {
                let z = cur(it).text.z_byte;
                if pos == z {
                    break;
                }
                let byte = cur(it).text.fetch_byte(pos);
                if character::ascii_char_p(u32::from(byte)) {
                    pos += 1;
                } else if character::char_byte8_head_p(byte) {
                    let (c, bytes) = {
                        let t = &cur(it).text;
                        let s =
                            t.copy_bytes(pos, (pos + character::MAX_MULTIBYTE_LENGTH).min(t.z_byte));
                        character::string_char_and_length(&s)
                    };
                    // Delete all bytes for this 8-bit character but the last
                    // one, and change the last one to the character code.
                    let bytes = bytes - 1;
                    del_range_2(
                        it,
                        CharPos(pos.0),
                        pos,
                        CharPos(pos.0 + bytes),
                        pos + bytes,
                        false,
                    )?;
                    cur_mut(it).text.set_byte(pos, character::char_to_byte8(c));
                    pos += 1;
                } else {
                    pos += character::bytes_by_char_head(byte);
                }
            }
        } else {
            let mut pt = cur(it).pt;
            // Be sure not to have a multibyte sequence striding over the GAP.
            // Ex: We change this: "...abc\302 _GAP_ \241def..."
            //     to: "...abc _GAP_ \302\241def..."
            {
                let (gpt_byte, z_byte) = {
                    let t = &cur(it).text;
                    (t.gpt_byte, t.z_byte)
                };
                if flag == Qt && gpt_byte > BEG_BYTE && gpt_byte < z_byte {
                    let after_gap = cur(it).text.fetch_byte(gpt_byte);
                    if after_gap & 0xC0 == 0x80 {
                        let mut q = gpt_byte - 1;
                        while cur(it).text.fetch_byte(q) & 0xC0 == 0x80 && q > BEG_BYTE {
                            q -= 1;
                        }
                        let lead = cur(it).text.fetch_byte(q);
                        // C: LEADING_CODE_P — 0xC0..0xF8.
                        if (0xC0..0xF8).contains(&lead) {
                            let new_gpt = q;
                            cur_mut(it).text.move_gap_both(CharPos(new_gpt.0), new_gpt);
                        }
                    }
                }
            }
            // Make the buffer contents valid as multibyte by converting
            // 8-bit characters to multibyte form. The buffer is still
            // unibyte while this runs (`enable-multibyte-characters` is
            // nil), so character and byte positions coincide and POS walks
            // bytes.
            let mut pos = BEG_BYTE;
            loop {
                let z = cur(it).text.z_byte;
                if pos == z {
                    break;
                }
                let byte = cur(it).text.fetch_byte(pos);
                if character::ascii_char_p(u32::from(byte)) {
                    pos += 1;
                    continue;
                }
                let bytes = if flag == Qt {
                    let t = &cur(it).text;
                    let s = t.copy_bytes(pos, (pos + character::MAX_MULTIBYTE_LENGTH).min(t.z_byte));
                    character::multibyte_length(&s, false)
                } else {
                    0
                };
                if bytes > 0 {
                    pos += bytes;
                } else {
                    let c = character::byte8_to_char(byte);
                    let mut tmp = Vec::new();
                    character::char_string(c, &mut tmp);
                    cur_mut(it).text.set_byte(pos, tmp[0]);
                    {
                        let b = cur_mut(it);
                        b.pt = CharPos(pos.0 + 1);
                        b.pt_byte = pos + 1;
                    }
                    let rest = tmp.len() - 1;
                    insert_1_both(it, &tmp[1..], rest, rest, true, false, false)?;
                    // Now the gap is after the just inserted data.
                    pos = cur(it).text.gpt_byte;
                    if CharPos(pos.0) <= pt {
                        pt += rest;
                    }
                }
            }
            {
                let b = cur_mut(it);
                if pt != b.pt {
                    b.pt = pt;
                    b.pt_byte = BytePos(pt.0);
                }
                // Do this first, so that chars_in_text asks the right
                // question. set_intervals_multibyte needs it too.
                b.set_bvar(BufferSlot::EnableMultibyteCharacters, Qt);
            }
            {
                let b = cur_mut(it);
                let gpt_byte = advance_to_char_boundary(b, b.text.gpt_byte);
                b.text.gpt_byte = gpt_byte;
                b.text.gpt = BEG + chars_in_range(b, BEG_BYTE, gpt_byte);
                let z_byte = b.text.z_byte;
                b.text.z = b.text.gpt + chars_in_range(b, gpt_byte, z_byte);
                let begv_byte = advance_to_char_boundary(b, b.begv_byte);
                b.begv_byte = begv_byte;
                b.begv = if begv_byte > gpt_byte {
                    b.text.gpt + chars_in_range(b, gpt_byte, begv_byte)
                } else {
                    BEG + chars_in_range(b, BEG_BYTE, begv_byte)
                };
                let zv_byte = advance_to_char_boundary(b, b.zv_byte);
                b.zv_byte = zv_byte;
                b.zv = if zv_byte > gpt_byte {
                    b.text.gpt + chars_in_range(b, gpt_byte, zv_byte)
                } else {
                    BEG + chars_in_range(b, BEG_BYTE, zv_byte)
                };
                let byte = advance_to_char_boundary(b, b.pt_byte);
                let position = if byte > gpt_byte {
                    b.text.gpt + chars_in_range(b, gpt_byte, byte)
                } else {
                    BEG + chars_in_range(b, BEG_BYTE, byte)
                };
                b.pt = position;
                b.pt_byte = byte;
            }
            let n = cur(it).text.markers.len();
            for i in 0..n {
                let m = cur(it).text.markers[i];
                let bytepos = it.heap.marker(m).map(|m| m.bytepos).unwrap_or(BEG_BYTE);
                let (bytepos, charpos) = {
                    let b = cur(it);
                    let bp = advance_to_char_boundary(b, bytepos);
                    (bp, b.bytepos_to_charpos(bp))
                };
                if let Some(m) = it.heap.marker_mut(m) {
                    m.bytepos = bytepos;
                    m.charpos = charpos;
                }
            }
        }
        if old_undo != Qt {
            // Represent all the above changes by a special undo entry.
            let entry = it.heap.list(&[
                Qapply,
                Qset_buffer_multibyte,
                if flag.is_nil() { Qt } else { Qnil },
            ]);
            let new_list = it.heap.cons(entry, old_undo);
            cur_mut(it).set_bvar(BufferSlot::UndoList, new_list);
        }
        cur_mut(it).prevent_redisplay_optimizations_p = true;
        // Restore the modifiedness of the buffer.
        if !modified_p && !buffer_modified_p(it, it.current_buffer).is_nil() {
            f_set_buffer_modified_p(it, &[Qnil])?;
        }
        Ok(flag)
    }
}

/// C: `init_buffer_once` — `buffer_defaults` and the per-buffer flag
/// table (the latter is `BufferSlot::local_flag`).
pub fn init_buffer_once(it: &mut Interp) {
    let mut d = Buffer::new();
    let name = it.heap.make_string(" *buffer-defaults*");
    d.set_bvar(BufferSlot::Name, name);
    let mode_line = it.heap.make_string("%-");
    d.set_bvar(BufferSlot::ModeLineFormat, mode_line);
    d.set_bvar(BufferSlot::HeaderLineFormat, Qnil);
    d.set_bvar(BufferSlot::TabLineFormat, Qnil);
    d.set_bvar(BufferSlot::AbbrevMode, Qnil);
    d.set_bvar(BufferSlot::OverwriteMode, Qnil);
    d.set_bvar(BufferSlot::AutoFillFunction, Qnil);
    d.set_bvar(BufferSlot::SelectiveDisplay, Qnil);
    d.set_bvar(BufferSlot::SelectiveDisplayEllipses, Qt);
    d.set_bvar(BufferSlot::AbbrevTable, Qnil);
    d.set_bvar(BufferSlot::DisplayTable, Qnil);
    d.set_bvar(BufferSlot::UndoList, Qnil);
    d.set_bvar(BufferSlot::MarkActive, Qnil);
    d.set_bvar(BufferSlot::FileFormat, Qnil);
    d.set_bvar(BufferSlot::AutoSaveFileFormat, Qt);
    d.set_bvar(BufferSlot::TabWidth, fix(8));
    d.set_bvar(BufferSlot::TruncateLines, Qnil);
    d.set_bvar(BufferSlot::WordWrap, Qnil);
    d.set_bvar(BufferSlot::CtlArrow, Qt);
    d.set_bvar(BufferSlot::BidiDisplayReordering, Qt);
    d.set_bvar(BufferSlot::BidiParagraphDirection, Qnil);
    d.set_bvar(BufferSlot::BidiParagraphStartRe, Qnil);
    d.set_bvar(BufferSlot::BidiParagraphSeparateRe, Qnil);
    d.set_bvar(BufferSlot::CursorType, Qt);
    d.set_bvar(BufferSlot::ExtraLineSpacing, Qnil);
    d.set_bvar(BufferSlot::TsParserList, Qnil);
    d.set_bvar(BufferSlot::TextConversionStyle, Qnil);
    d.set_bvar(BufferSlot::CursorInNonSelectedWindows, Qt);
    d.set_bvar(BufferSlot::EnableMultibyteCharacters, Qt);
    d.set_bvar(BufferSlot::BufferFileCodingSystem, Qnil);
    d.set_bvar(BufferSlot::FillColumn, fix(70));
    d.set_bvar(BufferSlot::LeftMargin, fix(0));
    d.set_bvar(BufferSlot::CacheLongScans, Qt);
    d.set_bvar(BufferSlot::FileTruename, Qnil);
    d.set_bvar(BufferSlot::DisplayCount, fix(0));
    d.set_bvar(BufferSlot::LeftMarginCols, fix(0));
    d.set_bvar(BufferSlot::RightMarginCols, fix(0));
    d.set_bvar(BufferSlot::LeftFringeWidth, Qnil);
    d.set_bvar(BufferSlot::RightFringeWidth, Qnil);
    d.set_bvar(BufferSlot::FringesOutsideMargins, Qnil);
    d.set_bvar(BufferSlot::ScrollBarWidth, Qnil);
    d.set_bvar(BufferSlot::ScrollBarHeight, Qnil);
    d.set_bvar(BufferSlot::VerticalScrollBarType, Qt);
    d.set_bvar(BufferSlot::HorizontalScrollBarType, Qt);
    d.set_bvar(BufferSlot::IndicateEmptyLines, Qnil);
    d.set_bvar(BufferSlot::IndicateBufferBoundaries, Qnil);
    d.set_bvar(BufferSlot::FringeIndicatorAlist, Qnil);
    d.set_bvar(BufferSlot::FringeCursorAlist, Qnil);
    d.set_bvar(BufferSlot::ScrollUpAggressively, Qnil);
    d.set_bvar(BufferSlot::ScrollDownAggressively, Qnil);
    d.set_bvar(BufferSlot::DisplayTime, Qnil);
    d.set_bvar(BufferSlot::MajorMode, Qfundamental_mode);
    let defaults = it.heap.make_buffer(d);
    it.heap.set_buffer_defaults(defaults);
    it.heap.set_buffer_alist(Qnil);
    it.fput(Qkill_buffer_hook, Qpermanent_local, Qt)
        .expect("put on a builtin symbol");
    // Super-magic invisible buffer (C: Vprin1_to_string_buffer), created
    // before Vbuffer_alist is reset so it is in no buffer list.
    let name = it.heap.make_string(" prin1");
    let prin1 = get_buffer_create(it, name, Qt).expect("create \" prin1\"");
    it.prin1_to_string_buffer = prin1;
    it.heap.set_buffer_alist(Qnil);
    // *scratch* is created by init_buffer.
}

/// C: `init_buffer` — create `*scratch*` and make it current, with
/// `default-directory` set to the working directory.
pub fn init_buffer(it: &mut Interp) {
    let scratch = it.heap.make_string("*scratch*");
    let b = get_buffer_create(it, scratch, Qnil).expect("create *scratch*");
    set_buffer(it, b).expect("select *scratch*");
    let dir = match std::env::current_dir() {
        Ok(p) => {
            let mut s = p.to_string_lossy().into_owned();
            if !s.ends_with('/') {
                s.push('/');
            }
            // C keeps the bytes in unibyte form so that file I/O routines
            // get the original bytes.
            it.heap.make_unibyte_string(s.as_bytes())
        }
        Err(e) => {
            eprintln!("Error getting directory: {e}");
            Qnil
        }
    };
    cur_mut(it).set_bvar(BufferSlot::Directory, dir);
}

/// C: `syms_of_buffer`.
pub fn syms_of_buffer(it: &mut Interp) {
    // C: the `choice` and `range` properties of the per-buffer variable
    // predicates.
    let left = it.heap.intern("left");
    let right = it.heap.intern("right");
    let choice = it.heap.list(&[Qnil, Qt, left, right]);
    it.fput(Qvertical_scroll_bar, Qchoice, choice)
        .expect("put on a builtin symbol");
    let zero = it.heap.make_float(0.0);
    let one = it.heap.make_float(1.0);
    let range = it.heap.cons(zero, one);
    it.fput(Qfraction, Qrange, range)
        .expect("put on a builtin symbol");
    let textual = it.heap.intern("overwrite-mode-textual");
    let binary = it.heap.intern("overwrite-mode-binary");
    let choice = it.heap.list(&[Qnil, textual, binary]);
    it.fput(Qoverwrite_mode, Qchoice, choice)
        .expect("put on a builtin symbol");

    it.define_error(
        Qprotected_field,
        "Attempt to modify a protected field",
        Qerror,
    );

    // DEFVAR_PER_BUFFER: (name, slot, predicate).
    let per_buffer: &[(&str, BufferSlot, LispObject)] = &[
        ("tab-line-format", BufferSlot::TabLineFormat, Qnil),
        ("header-line-format", BufferSlot::HeaderLineFormat, Qnil),
        ("mode-line-format", BufferSlot::ModeLineFormat, Qnil),
        ("major-mode", BufferSlot::MajorMode, Qsymbolp),
        ("local-minor-modes", BufferSlot::LocalMinorModes, Qnil),
        ("mode-name", BufferSlot::ModeName, Qnil),
        ("local-abbrev-table", BufferSlot::AbbrevTable, Qnil),
        ("abbrev-mode", BufferSlot::AbbrevMode, Qnil),
        ("fill-column", BufferSlot::FillColumn, Qintegerp),
        ("left-margin", BufferSlot::LeftMargin, Qintegerp),
        ("tab-width", BufferSlot::TabWidth, Qintegerp),
        ("ctl-arrow", BufferSlot::CtlArrow, Qnil),
        (
            "enable-multibyte-characters",
            BufferSlot::EnableMultibyteCharacters,
            Qnil,
        ),
        (
            "buffer-file-coding-system",
            BufferSlot::BufferFileCodingSystem,
            Qnil,
        ),
        (
            "bidi-display-reordering",
            BufferSlot::BidiDisplayReordering,
            Qnil,
        ),
        (
            "bidi-paragraph-start-re",
            BufferSlot::BidiParagraphStartRe,
            Qnil,
        ),
        (
            "bidi-paragraph-separate-re",
            BufferSlot::BidiParagraphSeparateRe,
            Qnil,
        ),
        (
            "bidi-paragraph-direction",
            BufferSlot::BidiParagraphDirection,
            Qnil,
        ),
        ("truncate-lines", BufferSlot::TruncateLines, Qnil),
        ("word-wrap", BufferSlot::WordWrap, Qnil),
        ("default-directory", BufferSlot::Directory, Qstringp),
        ("auto-fill-function", BufferSlot::AutoFillFunction, Qnil),
        ("buffer-file-name", BufferSlot::Filename, Qstringp),
        ("buffer-file-truename", BufferSlot::FileTruename, Qstringp),
        (
            "buffer-auto-save-file-name",
            BufferSlot::AutoSaveFileName,
            Qstringp,
        ),
        ("buffer-read-only", BufferSlot::ReadOnly, Qnil),
        ("buffer-backed-up", BufferSlot::BackedUp, Qnil),
        ("buffer-saved-size", BufferSlot::SaveLength, Qintegerp),
        ("selective-display", BufferSlot::SelectiveDisplay, Qnil),
        (
            "selective-display-ellipses",
            BufferSlot::SelectiveDisplayEllipses,
            Qnil,
        ),
        ("overwrite-mode", BufferSlot::OverwriteMode, Qoverwrite_mode),
        ("buffer-display-table", BufferSlot::DisplayTable, Qnil),
        ("left-margin-width", BufferSlot::LeftMarginCols, Qintegerp),
        ("right-margin-width", BufferSlot::RightMarginCols, Qintegerp),
        ("left-fringe-width", BufferSlot::LeftFringeWidth, Qintegerp),
        (
            "right-fringe-width",
            BufferSlot::RightFringeWidth,
            Qintegerp,
        ),
        (
            "fringes-outside-margins",
            BufferSlot::FringesOutsideMargins,
            Qnil,
        ),
        ("scroll-bar-width", BufferSlot::ScrollBarWidth, Qintegerp),
        ("scroll-bar-height", BufferSlot::ScrollBarHeight, Qintegerp),
        (
            "vertical-scroll-bar",
            BufferSlot::VerticalScrollBarType,
            Qvertical_scroll_bar,
        ),
        (
            "horizontal-scroll-bar",
            BufferSlot::HorizontalScrollBarType,
            Qnil,
        ),
        ("indicate-empty-lines", BufferSlot::IndicateEmptyLines, Qnil),
        (
            "indicate-buffer-boundaries",
            BufferSlot::IndicateBufferBoundaries,
            Qnil,
        ),
        (
            "fringe-indicator-alist",
            BufferSlot::FringeIndicatorAlist,
            Qnil,
        ),
        ("fringe-cursor-alist", BufferSlot::FringeCursorAlist, Qnil),
        (
            "scroll-up-aggressively",
            BufferSlot::ScrollUpAggressively,
            Qfraction,
        ),
        (
            "scroll-down-aggressively",
            BufferSlot::ScrollDownAggressively,
            Qfraction,
        ),
        ("buffer-undo-list", BufferSlot::UndoList, Qnil),
        ("mark-active", BufferSlot::MarkActive, Qnil),
        ("cache-long-scans", BufferSlot::CacheLongScans, Qnil),
        ("point-before-scroll", BufferSlot::PointBeforeScroll, Qnil),
        ("buffer-file-format", BufferSlot::FileFormat, Qnil),
        (
            "buffer-auto-save-file-format",
            BufferSlot::AutoSaveFileFormat,
            Qnil,
        ),
        (
            "buffer-invisibility-spec",
            BufferSlot::InvisibilitySpec,
            Qnil,
        ),
        ("buffer-display-count", BufferSlot::DisplayCount, Qintegerp),
        ("buffer-display-time", BufferSlot::DisplayTime, Qnil),
        ("cursor-type", BufferSlot::CursorType, Qnil),
        ("line-spacing", BufferSlot::ExtraLineSpacing, Qnumberp),
        (
            "cursor-in-non-selected-windows",
            BufferSlot::CursorInNonSelectedWindows,
            Qnil,
        ),
        (
            "text-conversion-style",
            BufferSlot::TextConversionStyle,
            Qnil,
        ),
    ];
    for &(name, slot, predicate) in per_buffer {
        let sym = it.heap.intern(name);
        it.defvar_per_buffer(sym, slot, predicate);
    }
    // C: make_symbol_constant (intern_c_string ("enable-multibyte-characters")).
    let emc = it.heap.intern("enable-multibyte-characters");
    it.heap.symbol_mut(emc).trapped_write = TrappedWrite::NoWrite;

    it.defvar_lisp(Qbefore_change_functions, Qnil);
    it.defvar_lisp(Qafter_change_functions, Qnil);
    it.defvar_lisp(Qfirst_change_hook, Qnil);
    it.defvar_lisp(Qtransient_mark_mode, Qnil);
    it.defvar_lisp(Qinhibit_read_only, Qnil);
    it.defvar_lisp(Qkill_buffer_query_functions, Qnil);
    it.defvar_lisp(Qchange_major_mode_hook, Qnil);
    it.defvar_lisp(Qbuffer_list_update_hook, Qnil);
    it.defvar_bool(Qkill_buffer_delete_auto_save_files, false);
    it.defvar_bool(Qdelete_auto_save_files, true);
    it.defvar_lisp(Qclone_indirect_buffer_hook, Qnil);
    it.defvar_lisp(Qlong_line_threshold, fix(50000));
    it.defvar_int(Qlong_line_optimizations_region_size, 500000);
    it.defvar_int(Qlong_line_optimizations_bol_search_limit, 128);
    it.defvar_int(Qlarge_hscroll_threshold, 10000);
    // C: keyboard.c's `deactivate-mark` and callint.c's
    // `mark-even-if-inactive`, read by the editing primitives here.
    it.defvar_lisp(Qdeactivate_mark, Qnil);
    // C: Fmake_variable_buffer_local (Qdeactivate_mark) in syms_of_keyboard,
    // and (Qcase_fold_search) in syms_of_buffer.
    it.make_variable_buffer_local(Qdeactivate_mark)
        .expect("make deactivate-mark buffer-local");
    it.make_variable_buffer_local(Qcase_fold_search)
        .expect("make case-fold-search buffer-local");
    it.defvar_lisp(Qmark_even_if_inactive, Qt);

    it.register_subrs(&[
        S_BUFFER_LIVE_P,
        S_BUFFER_LIST,
        S_GET_BUFFER,
        S_GET_BUFFER_CREATE,
        S_GENERATE_NEW_BUFFER_NAME,
        S_BUFFER_NAME,
        S_BUFFER_LAST_NAME,
        S_BUFFER_FILE_NAME,
        S_BUFFER_BASE_BUFFER,
        S_BUFFER_MODIFIED_P,
        S_FORCE_MODE_LINE_UPDATE,
        S_SET_BUFFER_MODIFIED_P,
        S_RESTORE_BUFFER_MODIFIED_P,
        S_BUFFER_MODIFIED_TICK,
        S_INTERNAL_SET_BUFFER_MODIFIED_TICK,
        S_BUFFER_CHARS_MODIFIED_TICK,
        S_RENAME_BUFFER,
        S_OTHER_BUFFER,
        S_BUFFER_ENABLE_UNDO,
        S_KILL_BUFFER,
        S_BURY_BUFFER_INTERNAL,
        S_SET_BUFFER_MAJOR_MODE,
        S_CURRENT_BUFFER,
        S_SET_BUFFER,
        S_BARF_IF_BUFFER_READ_ONLY,
        S_ERASE_BUFFER,
        S_SET_BUFFER_MULTIBYTE,
        S_KILL_ALL_LOCAL_VARIABLES,
    ]);
}
