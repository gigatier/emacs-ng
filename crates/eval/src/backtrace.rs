//! C: the backtrace section of src/eval.c — walking the `SPECPDL_BACKTRACE`
//! entries of the specpdl (`backtrace_top`, `backtrace_next`,
//! `get_backtrace_frame`), `backtrace-frame--internal`, `mapbacktrace`,
//! `backtrace-debug`, `backtrace-eval` / `backtrace--locals` with the
//! specpdl unwind/rewind trick (`specpdl_unrewind`), and
//! `backtrace--frames-from-thread`.

use lisp_core::*;

use crate::interp::{EvalResult, Interp, LetKind, SpecBinding, Unwind};

impl Interp {
    /// C: `backtrace_top` — the innermost frame, if any.
    fn backtrace_top(&self) -> Option<usize> {
        self.specpdl
            .iter()
            .rposition(|b| matches!(b, SpecBinding::Backtrace { .. }))
    }

    /// C: `backtrace_next` — the frame below FRAME, if any.
    fn backtrace_next(&self, frame: usize) -> Option<usize> {
        self.specpdl[..frame]
            .iter()
            .rposition(|b| matches!(b, SpecBinding::Backtrace { .. }))
    }

    /// The function recorded in a frame.
    fn backtrace_function(&self, frame: usize) -> LispObject {
        match &self.specpdl[frame] {
            SpecBinding::Backtrace { function, .. } => *function,
            _ => unreachable!("not a backtrace frame"),
        }
    }

    /// C: `get_backtrace_starting_at` — the top frame, or the frame of
    /// BASE (`(OFFSET . FUNCTION)` skips OFFSET more frames below it).
    fn get_backtrace_starting_at(&mut self, base: LispObject) -> Option<usize> {
        let mut pdl = self.backtrace_top();
        if !base.is_nil() {
            // Skip up to `base'.
            let mut offset: i64 = 0;
            let mut base = base;
            if base.is_cons() && self.heap.car(base).is_fixnum() {
                offset = self.heap.car(base).xfixnum();
                base = self.heap.cdr(base);
            }
            let base = self.indirect_function(base);
            while let Some(f) = pdl {
                let fun = self.backtrace_function(f);
                if base == self.indirect_function(fun) {
                    break;
                }
                pdl = self.backtrace_next(f);
            }
            while let Some(f) = pdl {
                if offset <= 0 {
                    break;
                }
                offset -= 1;
                pdl = self.backtrace_next(f);
            }
        }
        pdl
    }

    /// C: `get_backtrace_frame`.
    fn get_backtrace_frame(
        &mut self,
        nframes: LispObject,
        base: LispObject,
    ) -> Result<Option<usize>, Unwind> {
        let n = self.check_fixnat(nframes)?;
        let mut pdl = self.get_backtrace_starting_at(base);
        // Find the frame requested.
        let mut i = n;
        while i > 0 {
            match pdl {
                Some(f) => pdl = self.backtrace_next(f),
                None => break,
            }
            i -= 1;
        }
        Ok(pdl)
    }

    /// C: `backtrace_frame_apply` — call FUNCTION with (EVALD FUNC ARGS FLAGS).
    fn backtrace_frame_apply(&mut self, function: LispObject, frame: Option<usize>) -> EvalResult {
        let Some(f) = frame else {
            return Ok(Qnil);
        };
        let (func, args, unevalled, debug_on_exit) = match &self.specpdl[f] {
            SpecBinding::Backtrace {
                function,
                args,
                unevalled,
                debug_on_exit,
                ..
            } => (*function, args.clone(), *unevalled, *debug_on_exit),
            _ => unreachable!("not a backtrace frame"),
        };
        let flags = if debug_on_exit {
            self.heap.list(&[QCdebug_on_exit, Qt])
        } else {
            Qnil
        };
        if unevalled {
            self.funcall(&[function, Qnil, func, args[0], flags])
        } else {
            let tem = self.heap.list(&args);
            self.funcall(&[function, Qt, func, tem, flags])
        }
    }

    /// C: `specpdl_unrewind (specpdl_ptr, distance, false)` — swap the
    /// current values of the DISTANCE innermost specpdl bindings with
    /// their saved old values (unwind for positive DISTANCE; a negative
    /// DISTANCE rewinds the same entries in the other order).
    pub(crate) fn specpdl_unrewind(&mut self, distance: i64) -> Result<(), Unwind> {
        let len = self.specpdl.len();
        let indices: Vec<usize> = if distance >= 0 {
            let d = distance as usize;
            (len - d..len).rev().collect()
        } else {
            let d = (-distance) as usize;
            (len - d..len).collect()
        };
        for idx in indices {
            if let SpecBinding::Let {
                symbol,
                old_value,
                kind,
            } = self.specpdl[idx]
            {
                if let LetKind::Local(where_) = kind {
                    // C: SPECPDL_LET_LOCAL — swap the binding in WHERE,
                    // but only if that buffer's binding still exists.
                    if self.local_variable_p(symbol, where_)? {
                        let current = self.buffer_local_value_raw(symbol, where_)?;
                        if let SpecBinding::Let {
                            old_value: slot, ..
                        } = &mut self.specpdl[idx]
                        {
                            *slot = current;
                        }
                        self.set_internal(
                            symbol,
                            old_value,
                            where_,
                            crate::data::Bind::ThreadSwitch,
                        )?;
                    }
                    continue;
                }
                // If variable has a trivial value (no forwarding), we can
                // just set it. No need to check for constant symbols here,
                // since that was already done by specbind.
                if symbol.is_symbol()
                    && self.heap.symbol(symbol).redirect == Redirect::PlainVal
                    && kind == LetKind::Plain
                {
                    let current = self.heap.symbol(symbol).value;
                    if let SpecBinding::Let {
                        old_value: slot, ..
                    } = &mut self.specpdl[idx]
                    {
                        *slot = current;
                    }
                    self.heap.symbol_mut(symbol).value = old_value;
                } else {
                    // C: SPECPDL_LET_DEFAULT for forwarded variables.
                    let current = self.default_value_raw(symbol)?;
                    if let SpecBinding::Let {
                        old_value: slot, ..
                    } = &mut self.specpdl[idx]
                    {
                        *slot = current;
                    }
                    self.set_default_internal(symbol, old_value, crate::data::Bind::ThreadSwitch)?;
                }
            }
            // C: SPECPDL_UNWIND with set_buffer_if_live and
            // SPECPDL_UNWIND_EXCURSION need buffers (Phase 3).
        }
        Ok(())
    }
}

/// C: `backtrace_eval_unrewind` as an unwind function (the rewind).
fn backtrace_eval_unrewind(it: &mut Interp, distance: LispObject) {
    // An error here would supersede the one in flight, as in C.
    let _ = it.specpdl_unrewind(distance.xfixnum());
}

/// C: `Fbacktrace_debug`.
fn f_backtrace_debug(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (level, flag, base) = (a[0], a[1], a[2]);
    it.check_fixnum(level)?;
    if let Some(f) = it.get_backtrace_frame(level, base)?
        && let SpecBinding::Backtrace { debug_on_exit, .. } = &mut it.specpdl[f]
    {
        *debug_on_exit = !flag.is_nil();
    }
    Ok(flag)
}

/// C: `Fmapbacktrace`.
fn f_mapbacktrace(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (function, base) = (a[0], a[1]);
    let mut pdl = it.get_backtrace_starting_at(base);
    while let Some(f) = pdl {
        it.backtrace_frame_apply(function, Some(f))?;
        // The index stays valid even if FUNCTION grew the specpdl.
        pdl = it.backtrace_next(f);
    }
    Ok(Qnil)
}

/// C: `Fbacktrace_frame_internal`.
fn f_backtrace_frame_internal(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (function, nframes, base) = (a[0], a[1], a[2]);
    let frame = it.get_backtrace_frame(nframes, base)?;
    it.backtrace_frame_apply(function, frame)
}

/// C: `Fbacktrace__frames_from_thread` — `CHECK_THREAD`; there are no
/// thread objects here, so every argument fails that check.
fn f_backtrace_frames_from_thread(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let threadp = it.heap.intern("threadp");
    Err(it.wrong_type_argument(threadp, a[0]))
}

/// C: `Fbacktrace_eval`.
fn f_backtrace_eval(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (exp, nframes, base) = (a[0], a[1], a[2]);
    let frame = it.get_backtrace_frame(nframes, base)?;
    let count = it.specpdl_index();
    let Some(f) = frame else {
        return Err(it.error("Activation frame not found!"));
    };
    let distance = (it.specpdl.len() - f) as i64;
    it.specpdl_unrewind(distance)?;
    it.record_unwind_protect(backtrace_eval_unrewind, LispObject::from_fixnum(-distance));
    // Use eval_sub rather than Feval since the main motivation behind
    // backtrace-eval is to be able to get/set the value of lexical
    // variables from the debugger.
    let r = it.eval_sub(exp);
    it.unwind_result(count, r)
}

/// C: `Fbacktrace__locals`.
fn f_backtrace_locals(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (nframes, base) = (a[0], a[1]);
    let frame = it.get_backtrace_frame(nframes, base)?;
    let prev_n = LispObject::from_fixnum(nframes.as_fixnum().unwrap_or(0) - 1);
    let prevframe = it.get_backtrace_frame(prev_n, base)?;
    let Some(prev) = prevframe else {
        return Err(it.error("Activation frame not found!"));
    };
    let Some(f) = frame else {
        return Err(it.error("Activation frame not found!"));
    };
    let distance = (it.specpdl.len() - f) as i64;
    // The specpdl entries normally contain the symbol being bound along
    // with its `old_value', so it can be restored. The new value is
    // either the variable's current value or the `old_value' of the next
    // entry for it; `backtrace_eval_unrewind' swaps the roles, so after
    // it `old_value' holds the new value.
    it.specpdl_unrewind(distance)?;
    let mut result = Qnil;
    let mut idx = prev;
    while idx > f {
        if let SpecBinding::Let {
            symbol, old_value, ..
        } = it.specpdl[idx]
        {
            if symbol == Qinternal_interpreter_environment {
                let mut env = old_value;
                while env.is_cons() {
                    let binding = it.heap.car(env);
                    if binding.is_cons() {
                        let pair = it.heap.cons(it.heap.car(binding), it.heap.cdr(binding));
                        result = it.heap.cons(pair, result);
                    }
                    env = it.heap.cdr(env);
                }
            } else {
                let pair = it.heap.cons(symbol, old_value);
                result = it.heap.cons(pair, result);
            }
        }
        idx -= 1;
    }
    // Restore values from specpdl to original place.
    it.specpdl_unrewind(-distance)?;
    Ok(result)
}

/// C: the backtrace DEFUNs of `syms_of_eval`.
pub fn syms_of_backtrace(it: &mut Interp) {
    it.defsubr("backtrace-debug", 2, 3, f_backtrace_debug);
    it.defsubr("mapbacktrace", 1, 2, f_mapbacktrace);
    it.defsubr(
        "backtrace-frame--internal",
        3,
        3,
        f_backtrace_frame_internal,
    );
    it.defsubr(
        "backtrace--frames-from-thread",
        1,
        1,
        f_backtrace_frames_from_thread,
    );
    it.defsubr("backtrace-eval", 2, 3, f_backtrace_eval);
    it.defsubr("backtrace--locals", 1, 2, f_backtrace_locals);
}
