//! C: src/data.c — type predicates, cons and symbol cells, getting and
//! setting symbol values (with aliases, constants, forwarding and
//! watchers), arrays, and arithmetic (fixnums, bignums, floats).
//!
//! Bool-vectors, char-tables, markers and buffers are later phases'
//! types; the predicates for them return nil and the operations on them
//! are not defined.

use lisp_core::character::{MAX_CHAR, char_string, string_char_and_length};
use lisp_core::*;
use num_traits::{FromPrimitive, Signed, ToPrimitive, Zero};
use reader::float_to_string;

use crate::interp::{EvalResult, Interp, Unwind};

/// C: `enum Set_Internal_Bind`, src/lisp.h.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bind {
    /// C: `SET_INTERNAL_SET`.
    Set,
    /// C: `SET_INTERNAL_BIND`.
    Bind,
    /// C: `SET_INTERNAL_UNBIND`.
    Unbind,
    /// C: `SET_INTERNAL_THREAD_SWITCH`.
    ThreadSwitch,
}

impl Interp {
    // ----------------------------------------------------------------
    // Predicates and simple accessors.
    // ----------------------------------------------------------------

    /// C: `NUMBERP` (fixnum, bignum, float).
    pub fn numberp(&self, x: LispObject) -> bool {
        x.is_fixnum() || x.is_float() || self.heap.bignum(x).is_some()
    }

    /// C: `INTEGERP` — fixnum or bignum.
    pub fn integerp(&self, x: LispObject) -> bool {
        self.heap.is_integer(x)
    }

    /// C: `CHECK_NUMBER`.
    pub fn check_number(&mut self, x: LispObject) -> Result<(), Unwind> {
        if self.numberp(x) {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qnumberp, x))
        }
    }

    /// C: `CHECK_INTEGER`.
    pub fn check_integer(&mut self, x: LispObject) -> Result<(), Unwind> {
        if self.integerp(x) {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qintegerp, x))
        }
    }

    /// C: `CHARACTERP`, src/character.h.
    pub fn characterp(&self, x: LispObject) -> bool {
        x.as_fixnum()
            .is_some_and(|n| n >= 0 && n <= MAX_CHAR as i64)
    }

    /// C: `CHECK_CHARACTER`.
    pub fn check_character(&mut self, x: LispObject) -> Result<u32, Unwind> {
        if self.characterp(x) {
            Ok(x.xfixnum() as u32)
        } else {
            Err(self.wrong_type_argument(Qcharacterp, x))
        }
    }

    /// C: `Fkeywordp` — a symbol whose name starts with `:` and which is
    /// interned in the initial obarray.
    pub fn keywordp(&self, object: LispObject) -> bool {
        object.is_symbol()
            && self.heap.symbol(object).interned == Interned::InternedInInitialObarray
            && self
                .heap
                .string(self.heap.symbol(object).name)
                .bytes()
                .first()
                == Some(&b':')
    }

    /// C: `SYMBOL_CONSTANT_P`.
    pub fn symbol_constant_p(&self, sym: LispObject) -> bool {
        self.heap.symbol(sym).trapped_write == TrappedWrite::NoWrite
    }

    /// C: `Fcar` — signals `wrong-type-argument listp` on a non-list.
    pub fn fcar(&mut self, list: LispObject) -> EvalResult {
        if list.is_cons() {
            Ok(self.heap.car(list))
        } else if list.is_nil() {
            Ok(Qnil)
        } else {
            Err(self.wrong_type_argument(Qlistp, list))
        }
    }

    /// C: `Fcdr`.
    pub fn fcdr(&mut self, list: LispObject) -> EvalResult {
        if list.is_cons() {
            Ok(self.heap.cdr(list))
        } else if list.is_nil() {
            Ok(Qnil)
        } else {
            Err(self.wrong_type_argument(Qlistp, list))
        }
    }

    /// C: `indirect_function`, src/data.c — follow symbol function
    /// indirections to the end of the chain.
    pub fn indirect_function(&self, object: LispObject) -> LispObject {
        let mut object = object;
        while object.is_symbol() && !object.is_nil() {
            object = self.heap.symbol(object).function;
        }
        object
    }

    // ----------------------------------------------------------------
    // Symbol values. C: find_symbol_value / set_internal and friends.
    // ----------------------------------------------------------------

    /// C: `find_symbol_value` — the value, or `Qunbound` if void.
    pub fn find_symbol_value(&mut self, symbol: LispObject) -> EvalResult {
        self.check_symbol(symbol)?;
        let mut sym = symbol;
        loop {
            let s = self.heap.symbol(sym);
            match s.redirect {
                Redirect::VarAlias(alias) => sym = alias,
                // C: do_symval_forwarding for Lisp_Fwd_Buffer_Obj — the
                // slot of the current buffer.
                Redirect::Forwarded(Fwd::BufferObj { slot, .. }) => {
                    return Ok(self.per_buffer_value(self.current_buffer, slot));
                }
                Redirect::Localized(idx) => {
                    self.swap_in_symval_forwarding(sym, idx);
                    return Ok(match self.heap.blv(idx).fwd {
                        Some(_) => self.heap.simple_fwd_value(sym),
                        None => self.heap.blv_value(idx),
                    });
                }
                // Other forwarded variables keep their value in the cell
                // (do_symval_forwarding reads the C global, which we
                // store there directly).
                Redirect::PlainVal | Redirect::Forwarded(_) => {
                    return Ok(s.value);
                }
            }
        }
    }

    /// C: `Fsymbol_value`.
    pub fn symbol_value(&mut self, symbol: LispObject) -> EvalResult {
        let val = self.find_symbol_value(symbol)?;
        if val != Qunbound {
            Ok(val)
        } else {
            Err(self.xsignal1(Qvoid_variable, symbol))
        }
    }

    /// C: `Fboundp`.
    pub fn boundp(&mut self, symbol: LispObject) -> EvalResult {
        self.check_symbol(symbol)?;
        let mut sym = symbol;
        loop {
            let s = self.heap.symbol(sym);
            match s.redirect {
                Redirect::PlainVal => return Ok(if s.value == Qunbound { Qnil } else { Qt }),
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::Localized(idx) => {
                    // In set_internal, we un-forward vars when their value
                    // is set to Qunbound.
                    if self.heap.blv(idx).fwd.is_some() {
                        return Ok(Qt);
                    }
                    self.swap_in_symval_forwarding(sym, idx);
                    let v = self.heap.blv_value(idx);
                    return Ok(if v == Qunbound { Qnil } else { Qt });
                }
                Redirect::Forwarded(_) => return Ok(Qt),
            }
        }
    }

    /// C: `Fset`.
    pub fn set(&mut self, symbol: LispObject, newval: LispObject) -> EvalResult {
        self.set_internal(symbol, newval, Qnil, Bind::Set)?;
        Ok(newval)
    }

    /// C: `per_buffer_value` — SLOT of BUF, or of `buffer_defaults` when
    /// BUF is nil (no current buffer yet).
    pub fn per_buffer_value(&self, buf: LispObject, slot: BufferSlot) -> LispObject {
        let b = if buf.is_nil() {
            self.heap.buffer_defaults()
        } else {
            buf
        };
        match self.heap.buffer(b) {
            Some(b) => b.bvar(slot),
            None => Qnil,
        }
    }

    /// C: `set_per_buffer_value`.
    pub fn set_per_buffer_value(&mut self, buf: LispObject, slot: BufferSlot, value: LispObject) {
        let b = if buf.is_nil() {
            self.heap.buffer_defaults()
        } else {
            buf
        };
        if let Some(b) = self.heap.buffer_mut(b) {
            b.set_bvar(slot, value);
        }
    }

    /// C: `PER_BUFFER_VALUE_P (buf, idx)` for SLOT (false when the slot has
    /// no `local_flags` index).
    pub fn per_buffer_value_p(&self, buf: LispObject, slot: BufferSlot) -> bool {
        let idx = slot.local_flag();
        idx > 0
            && self
                .heap
                .buffer(buf)
                .is_some_and(|b| b.local_flags[idx as usize] != 0)
    }

    /// C: `SET_PER_BUFFER_VALUE_P`.
    pub fn set_per_buffer_value_p(&mut self, buf: LispObject, slot: BufferSlot, val: bool) {
        let idx = slot.local_flag();
        if idx > 0
            && let Some(b) = self.heap.buffer_mut(buf)
        {
            b.local_flags[idx as usize] = u8::from(val);
        }
    }

    /// C: `buffer_lisp_local_variables`, src/buffer.c — the
    /// `local_var_alist` of BUF as an alist of current values (a bare
    /// symbol for a void binding unless CLONE).
    pub fn buffer_lisp_local_variables(&mut self, buf: LispObject, clone: bool) -> EvalResult {
        let mut result = Qnil;
        let mut tail = self
            .heap
            .buffer(buf)
            .map(|b| b.bvar(BufferSlot::LocalVarAlist))
            .unwrap_or(Qnil);
        while tail.is_cons() {
            let elt = self.heap.car(tail);
            let sym = self.heap.car(elt);
            // Reference each variable in the alist in buf. If inquiring
            // about the current buffer, this gets the current values, so
            // store them into the alist so the alist is up to date. If
            // inquiring about some other buffer, this swaps out any values
            // for that buffer, making the alist up to date automatically.
            let mut val = self.find_symbol_value(sym)?;
            // Use the current buffer value only if buf is the current
            // buffer.
            if buf != self.current_buffer {
                val = self.heap.cdr(elt);
            }
            let entry = if !clone && val == Qunbound {
                sym
            } else {
                self.heap.cons(sym, val)
            };
            result = self.heap.cons(entry, result);
            tail = self.heap.cdr(tail);
        }
        Ok(result)
    }

    /// C: `swap_in_symval_forwarding`, src/data.c — load the current
    /// buffer's binding of localized SYM into its blv (and the forwarded
    /// value cell), if a different buffer's binding was loaded.
    pub fn swap_in_symval_forwarding(&mut self, sym: LispObject, idx: BlvIdx) {
        let blv = *self.heap.blv(idx);
        let cb = self.current_buffer;
        if blv.where_ != Some(cb) {
            // Unload the previously loaded binding.
            if blv.fwd.is_some() {
                let v = self.heap.simple_fwd_value(sym);
                self.heap.set_blv_value(idx, v);
            }
            // Choose the new binding.
            let alist = self
                .heap
                .buffer(cb)
                .map(|b| b.bvar(BufferSlot::LocalVarAlist))
                .unwrap_or(Qnil);
            let mut tem1 = self.assq_no_quit(sym, alist);
            let found = !tem1.is_nil();
            if !found {
                tem1 = blv.defcell;
            }
            // Load the new binding.
            {
                let b = self.heap.blv_mut(idx);
                b.where_ = Some(cb);
                b.found = found;
                b.valcell = tem1;
            }
            if let Some(fwd) = blv.fwd {
                let v = self.heap.blv_value(idx);
                self.heap.store_simple_fwd(sym, fwd, v);
            }
        }
    }

    /// C: `Fmake_variable_buffer_local`.
    pub fn make_variable_buffer_local(&mut self, variable: LispObject) -> EvalResult {
        self.check_symbol(variable)?;
        let mut sym = variable;
        let mut blv: Option<BlvIdx> = None;
        let mut forwarded: Option<Fwd> = None;
        let mut value = Qnil;
        loop {
            match self.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => {
                    value = self.heap.symbol(sym).value;
                    if value == Qunbound {
                        value = Qnil;
                    }
                    break;
                }
                Redirect::Localized(idx) => {
                    blv = Some(idx);
                    break;
                }
                Redirect::Forwarded(fwd) => {
                    if matches!(fwd, Fwd::BufferObj { .. }) {
                        return Ok(variable);
                    }
                    forwarded = Some(fwd);
                    break;
                }
            }
        }
        if self.symbol_constant_p(variable) {
            return Err(self.xsignal1(Qsetting_constant, variable));
        }
        let idx = match blv {
            Some(idx) => idx,
            None => {
                let init = match forwarded {
                    Some(_) => self.heap.simple_fwd_value(sym),
                    None => value,
                };
                let idx = self.heap.make_blv(sym, forwarded, init);
                self.heap.symbol_mut(sym).redirect = Redirect::Localized(idx);
                idx
            }
        };
        self.heap.blv_mut(idx).local_if_set = true;
        Ok(variable)
    }

    /// C: `Flocal_variable_p` for VARIABLE in BUFFER (a live or killed
    /// buffer object, nil for the current one).
    pub fn local_variable_p(
        &mut self,
        variable: LispObject,
        buffer: LispObject,
    ) -> Result<bool, Unwind> {
        let buf = self.decode_buffer(buffer)?;
        self.check_symbol(variable)?;
        let mut sym = variable;
        loop {
            match self.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => return Ok(false),
                Redirect::Localized(idx) => {
                    let blv = *self.heap.blv(idx);
                    if blv.where_ == Some(buf) {
                        // The binding is already loaded.
                        return Ok(blv.found);
                    }
                    let alist = self
                        .heap
                        .buffer(buf)
                        .map(|b| b.bvar(BufferSlot::LocalVarAlist))
                        .unwrap_or(Qnil);
                    return Ok(!self.assq_no_quit(sym, alist).is_nil());
                }
                Redirect::Forwarded(Fwd::BufferObj { slot, .. }) => {
                    return Ok(slot.local_flag() == -1 || self.per_buffer_value_p(buf, slot));
                }
                Redirect::Forwarded(_) => return Ok(false),
            }
        }
    }

    /// C: `decode_buffer` — nil means the current buffer; anything else
    /// must be a buffer (live or not).
    pub fn decode_buffer(&mut self, b: LispObject) -> Result<LispObject, Unwind> {
        if b.is_nil() {
            Ok(self.current_buffer)
        } else if self.heap.is_buffer(b) {
            Ok(b)
        } else {
            Err(self.wrong_type_argument(Qbufferp, b))
        }
    }

    /// C: `CHECK_BUFFER`.
    pub fn check_buffer(&mut self, x: LispObject) -> Result<(), Unwind> {
        if self.heap.is_buffer(x) {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qbufferp, x))
        }
    }

    /// C: `buffer_local_value`, src/buffer.c — `Qunbound` when void.
    pub fn buffer_local_value_raw(
        &mut self,
        variable: LispObject,
        buffer: LispObject,
    ) -> EvalResult {
        self.check_symbol(variable)?;
        self.check_buffer(buffer)?;
        let mut sym = variable;
        loop {
            match self.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => return Ok(self.heap.symbol(sym).value),
                Redirect::Localized(idx) => {
                    // Look in local_var_alist.
                    let alist = self
                        .heap
                        .buffer(buffer)
                        .map(|b| b.bvar(BufferSlot::LocalVarAlist))
                        .unwrap_or(Qnil);
                    let result = self.assq_no_quit(sym, alist);
                    if !result.is_nil() {
                        if self.heap.blv(idx).fwd.is_some() {
                            // What binding is loaded right now? The value
                            // of the currently loaded binding is not stored
                            // in it, but rather in the realvalue slot. Store
                            // that value into the binding it belongs to in
                            // case that is the one we are about to use.
                            let v = self.heap.simple_fwd_value(sym);
                            self.heap.set_blv_value(idx, v);
                        }
                        // Now get the (perhaps updated) value out of the
                        // binding.
                        return Ok(self.heap.cdr(result));
                    }
                    return self.default_value_raw(sym);
                }
                Redirect::Forwarded(Fwd::BufferObj { slot, .. }) => {
                    return Ok(self.per_buffer_value(buffer, slot));
                }
                Redirect::Forwarded(_) => return self.default_value_raw(sym),
            }
        }
    }

    /// C: the predicate check of `store_symval_forwarding` for
    /// `Lisp_Fwd_Buffer_Obj` — `choice` and `range` properties, else a
    /// function predicate.
    fn check_per_buffer_predicate(
        &mut self,
        predicate: LispObject,
        newval: LispObject,
    ) -> Result<(), Unwind> {
        if newval.is_nil() || predicate.is_nil() {
            return Ok(());
        }
        let choiceprop = self.fget(predicate, Qchoice)?;
        if !choiceprop.is_nil() {
            if self.memq_no_quit(newval, choiceprop).is_nil() {
                return Err(self.wrong_choice(choiceprop, newval));
            }
            return Ok(());
        }
        let rangeprop = self.fget(predicate, Qrange)?;
        if rangeprop.is_cons() {
            let (min, max) = (self.heap.car(rangeprop), self.heap.cdr(rangeprop));
            let in_range = self.numberp(newval)
                && self.arithcompare(min, newval, ArithComparison::LessOrEqual)? == Qt
                && self.arithcompare(newval, max, ArithComparison::LessOrEqual)? == Qt;
            if !in_range {
                return Err(self.wrong_range(min, max, newval));
            }
        } else if self.functionp(predicate) && self.call1(predicate, newval)?.is_nil() {
            return Err(self.wrong_type_argument(predicate, newval));
        }
        Ok(())
    }

    /// C: `wrong_choice`, src/data.c — "One of A, B or C should be
    /// specified".
    fn wrong_choice(&mut self, choice: LispObject, wrong: LispObject) -> Unwind {
        let mut msg = String::from("One of ");
        let mut obj = choice;
        while obj.is_cons() {
            let sym = self.heap.car(obj);
            msg.push_str(self.heap.symbol_name(sym));
            let rest = self.heap.cdr(obj);
            msg.push_str(if rest.is_nil() {
                " should be specified"
            } else if self.heap.cdr(rest).is_nil() {
                " or "
            } else {
                ", "
            });
            obj = rest;
        }
        let m = self.heap.make_string(&msg);
        self.xsignal2(Qerror, m, wrong)
    }

    /// C: `wrong_range`, src/data.c.
    fn wrong_range(&mut self, min: LispObject, max: LispObject, wrong: LispObject) -> Unwind {
        let text = |it: &mut Interp, n: LispObject| -> String {
            match it.number_to_string(n) {
                Ok(s) => String::from_utf8_lossy(it.heap.string(s).bytes()).into_owned(),
                Err(_) => String::new(),
            }
        };
        let mins = text(self, min);
        let maxs = text(self, max);
        let msg = format!("Value should be from {mins} to {maxs}");
        let m = self.heap.make_string(&msg);
        self.xsignal2(Qerror, m, wrong)
    }

    /// C: `store_symval_forwarding` for the forwarding kinds we model.
    /// BUF is the buffer a per-buffer variable is stored into (nil: the
    /// current buffer).
    fn store_symval_forwarding(
        &mut self,
        sym: LispObject,
        fwd: Fwd,
        newval: LispObject,
        buf: LispObject,
    ) -> Result<(), Unwind> {
        if let Fwd::BufferObj { slot, predicate } = fwd {
            self.check_per_buffer_predicate(predicate, newval)?;
            let buf = if buf.is_nil() {
                self.current_buffer
            } else {
                buf
            };
            self.set_per_buffer_value(buf, slot, newval);
            return Ok(());
        }
        let stored = match fwd {
            Fwd::BufferObj { .. } => unreachable!("handled above"),
            Fwd::Int => {
                self.check_integer(newval)?;
                if !newval.is_fixnum() {
                    // C: integer_to_intmax fails → overflow-error.
                    return Err(self.xsignal1(Qoverflow_error, newval));
                }
                newval
            }
            Fwd::Bool => {
                if newval.is_nil() {
                    Qnil
                } else {
                    Qt
                }
            }
            Fwd::Lisp => newval,
        };
        self.heap.symbol_mut(sym).value = stored;
        Ok(())
    }

    /// C: `set_internal`, src/data.c. WHERE (a buffer) is unused until
    /// buffer-local variables exist.
    pub fn set_internal(
        &mut self,
        symbol: LispObject,
        newval: LispObject,
        where_: LispObject,
        bindflag: Bind,
    ) -> Result<(), Unwind> {
        let voide = newval == Qunbound;
        self.check_symbol(symbol)?;
        match self.heap.symbol(symbol).trapped_write {
            TrappedWrite::NoWrite => {
                let cur = self.symbol_value(symbol)?;
                if !self.keywordp(symbol) || newval != cur {
                    return Err(self.xsignal1(Qsetting_constant, symbol));
                }
                // Allow setting keywords to their own value.
                return Ok(());
            }
            TrappedWrite::Trapped => {
                // Setting due to thread-switching doesn't count.
                if bindflag != Bind::ThreadSwitch {
                    let op = match bindflag {
                        Bind::Bind => Qlet,
                        Bind::Unbind => Qunlet,
                        _ if voide => Qmakunbound,
                        _ => Qset,
                    };
                    let nv = if voide { Qnil } else { newval };
                    self.notify_variable_watchers(symbol, nv, op, where_)?;
                }
            }
            TrappedWrite::Untrapped => {}
        }

        let mut sym = symbol;
        loop {
            match self.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => {
                    self.heap.symbol_mut(sym).value = newval;
                    return Ok(());
                }
                Redirect::Localized(idx) => {
                    let where_ = if where_.is_nil() {
                        self.current_buffer
                    } else {
                        where_
                    };
                    let blv = *self.heap.blv(idx);
                    // If the current buffer is not the buffer whose binding
                    // is loaded, or if it's a Lisp_Buffer_Local_Value and
                    // the default binding is loaded, the loaded binding may
                    // be the wrong one.
                    if blv.where_ != Some(where_) || blv.valcell == blv.defcell {
                        // The currently loaded binding is not necessarily
                        // valid. We need to unload it, and choose a new
                        // binding. Write out `realvalue' to the old loaded
                        // binding.
                        if blv.fwd.is_some() {
                            let v = self.heap.simple_fwd_value(sym);
                            self.heap.set_blv_value(idx, v);
                        }
                        // Find the new binding.
                        let alist = self
                            .heap
                            .buffer(where_)
                            .map(|b| b.bvar(BufferSlot::LocalVarAlist))
                            .unwrap_or(Qnil);
                        let mut tem1 = self.assq_no_quit(sym, alist);
                        {
                            let b = self.heap.blv_mut(idx);
                            b.where_ = Some(where_);
                            b.found = true;
                        }
                        if tem1.is_nil() {
                            // This buffer still sees the default value. If
                            // the variable is a Lisp_Some_Buffer_Local_Value,
                            // or if this is `let' rather than `set', make
                            // CURRENT-ALIST-ELEMENT point to itself,
                            // indicating that we're seeing the default
                            // value. Likewise if the variable has been
                            // let-bound in the current buffer.
                            if bindflag != Bind::Set
                                || !blv.local_if_set
                                || self.let_shadows_buffer_binding_p(sym)
                            {
                                self.heap.blv_mut(idx).found = false;
                                tem1 = blv.defcell;
                            } else {
                                // If it's a local_if_set, being set not
                                // bound, and we're not within a let that was
                                // made for this buffer, create a new
                                // buffer-local binding for the variable.
                                let dv = self.heap.cdr(blv.defcell);
                                tem1 = self.heap.cons(sym, dv);
                                let new_alist = self.heap.cons(tem1, alist);
                                if let Some(b) = self.heap.buffer_mut(where_) {
                                    b.set_bvar(BufferSlot::LocalVarAlist, new_alist);
                                }
                            }
                        }
                        // Record which binding is now loaded.
                        self.heap.blv_mut(idx).valcell = tem1;
                    }
                    // Store the new value in the cons cell.
                    self.heap.set_blv_value(idx, newval);
                    if let Some(fwd) = self.heap.blv(idx).fwd {
                        if voide {
                            // If storing void (making the symbol void),
                            // forward only through buffer-local indicator,
                            // not through Lisp_Objfwd, etc.
                            self.heap.blv_mut(idx).fwd = None;
                        } else {
                            self.store_symval_forwarding(sym, fwd, newval, where_)?;
                        }
                    }
                    return Ok(());
                }
                Redirect::Forwarded(fwd) => {
                    let buf = if self.heap.is_buffer(where_) {
                        where_
                    } else {
                        self.current_buffer
                    };
                    if let Fwd::BufferObj { slot, .. } = fwd {
                        let idx = slot.local_flag();
                        if idx > 0 && bindflag == Bind::Set && !self.per_buffer_value_p(buf, slot) {
                            if self.let_shadows_buffer_binding_p(sym) {
                                return self.set_default_internal(symbol, newval, bindflag);
                            }
                            self.set_per_buffer_value_p(buf, slot, true);
                        }
                    }
                    if voide {
                        // If storing void (making the symbol void),
                        // forward only through buffer-local indicator,
                        // not through Lisp_Objfwd, etc.
                        let s = self.heap.symbol_mut(sym);
                        s.redirect = Redirect::PlainVal;
                        s.value = newval;
                        return Ok(());
                    }
                    return self.store_symval_forwarding(sym, fwd, newval, buf);
                }
            }
        }
    }

    /// C: `default_value` — Qunbound if void.
    pub fn default_value_raw(&mut self, symbol: LispObject) -> EvalResult {
        self.check_symbol(symbol)?;
        let mut sym = symbol;
        loop {
            match self.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                // For a built-in buffer-local variable, get the default
                // value rather than letting do_symval_forwarding get the
                // current value.
                Redirect::Forwarded(Fwd::BufferObj { slot, .. }) if slot.local_flag() != 0 => {
                    let defaults = self.heap.buffer_defaults();
                    return Ok(self.per_buffer_value(defaults, slot));
                }
                Redirect::Localized(idx) => {
                    // If var is set up for a buffer that lacks a local value
                    // for it, the current value is nominally the default
                    // value. But the `realvalue' slot may be more up to
                    // date, since ordinary setq stores just that slot. So
                    // use that.
                    let blv = *self.heap.blv(idx);
                    if blv.fwd.is_some() && blv.valcell == blv.defcell {
                        return Ok(self.heap.simple_fwd_value(sym));
                    }
                    return Ok(self.heap.cdr(blv.defcell));
                }
                _ => return self.find_symbol_value(sym),
            }
        }
    }

    /// C: `Fdefault_value`.
    pub fn default_value(&mut self, symbol: LispObject) -> EvalResult {
        let v = self.default_value_raw(symbol)?;
        if v != Qunbound {
            Ok(v)
        } else {
            Err(self.xsignal1(Qvoid_variable, symbol))
        }
    }

    /// C: `Fdefault_boundp`.
    pub fn default_boundp(&mut self, symbol: LispObject) -> EvalResult {
        let v = self.default_value_raw(symbol)?;
        Ok(if v == Qunbound { Qnil } else { Qt })
    }

    /// C: `set_default_internal`.
    pub fn set_default_internal(
        &mut self,
        symbol: LispObject,
        value: LispObject,
        bindflag: Bind,
    ) -> Result<(), Unwind> {
        self.check_symbol(symbol)?;
        match self.heap.symbol(symbol).trapped_write {
            TrappedWrite::NoWrite => {
                let cur = self.symbol_value(symbol)?;
                if !self.keywordp(symbol) || value != cur {
                    return Err(self.xsignal1(Qsetting_constant, symbol));
                }
                return Ok(());
            }
            TrappedWrite::Trapped => {
                // Don't notify here if we're going to call Fset anyway.
                if self.heap.symbol(symbol).redirect != Redirect::PlainVal
                    && bindflag != Bind::ThreadSwitch
                {
                    self.notify_variable_watchers(symbol, value, Qset_default, Qnil)?;
                }
            }
            TrappedWrite::Untrapped => {}
        }
        let mut sym = symbol;
        loop {
            match self.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                // Handle variables like case-fold-search that have special
                // slots in the buffer. Make them work apparently like
                // Lisp_Buffer_Local_Value variables.
                Redirect::Forwarded(Fwd::BufferObj { slot, .. }) => {
                    let defaults = self.heap.buffer_defaults();
                    self.set_per_buffer_value(defaults, slot, value);
                    // If this variable is not always local in all buffers,
                    // set it in the buffers that don't nominally have a
                    // local value.
                    if slot.local_flag() > 0 {
                        let mut tail = self.heap.buffer_alist();
                        while tail.is_cons() {
                            let buf = self.heap.cdr(self.heap.car(tail));
                            if self.heap.is_live_buffer(buf) && !self.per_buffer_value_p(buf, slot)
                            {
                                self.set_per_buffer_value(buf, slot, value);
                            }
                            tail = self.heap.cdr(tail);
                        }
                    }
                    return Ok(());
                }
                Redirect::PlainVal | Redirect::Forwarded(_) => {
                    return self.set_internal(symbol, value, Qnil, bindflag);
                }
                Redirect::Localized(idx) => {
                    let blv = *self.heap.blv(idx);
                    // Store new value into the DEFAULT-VALUE slot.
                    self.heap.set_cdr(blv.defcell, value);
                    // If the default binding is now loaded, set the
                    // REALVALUE slot too.
                    if let Some(fwd) = blv.fwd
                        && blv.defcell == blv.valcell
                    {
                        self.store_symval_forwarding(sym, fwd, value, Qnil)?;
                    }
                    return Ok(());
                }
            }
        }
    }

    /// C: `Fset_default`.
    pub fn set_default(&mut self, symbol: LispObject, value: LispObject) -> EvalResult {
        self.set_default_internal(symbol, value, Bind::Set)?;
        Ok(value)
    }

    /// C: `notify_variable_watchers`, src/data.c.
    pub fn notify_variable_watchers(
        &mut self,
        symbol: LispObject,
        newval: LispObject,
        operation: LispObject,
        where_: LispObject,
    ) -> Result<(), Unwind> {
        let symbol = self.indirect_variable(symbol);
        self.with_unwind(|it| {
            it.record_unwind_protect(restore_symbol_trapped_write, symbol);
            // Avoid recursion.
            it.heap.symbol_mut(symbol).trapped_write = TrappedWrite::Untrapped;
            let mut where_ = where_;
            if where_.is_nil()
                && operation != Qset_default
                && operation != Qmakunbound
                && !it.current_buffer.is_nil()
            {
                let cb = it.current_buffer;
                if f_local_variable_if_set_p(it, &[symbol, cb])? != Qnil {
                    where_ = cb;
                }
            }
            let operation = if operation == Qset_default {
                Qset
            } else {
                operation
            };
            let watchers = it.fget(symbol, Qwatchers)?;
            it.with_root(watchers, |it| {
                let mut watchers = watchers;
                while watchers.is_cons() {
                    let watcher = it.heap.car(watchers);
                    it.funcall(&[watcher, symbol, newval, operation, where_])?;
                    watchers = it.heap.cdr(watchers);
                }
                Ok(Qnil)
            })
        })?;
        Ok(())
    }

    fn set_symbol_trapped_write(
        &mut self,
        symbol: LispObject,
        trap: TrappedWrite,
    ) -> Result<(), Unwind> {
        if self.heap.symbol(symbol).trapped_write == TrappedWrite::NoWrite {
            return Err(self.xsignal1(Qtrapping_constant, symbol));
        }
        self.heap.symbol_mut(symbol).trapped_write = trap;
        Ok(())
    }

    /// C: `Findirect_variable`.
    pub fn indirect_variable(&self, object: LispObject) -> LispObject {
        let mut object = object;
        if object.is_symbol() {
            while let Redirect::VarAlias(a) = self.heap.symbol(object).redirect {
                object = a;
            }
        }
        object
    }

    /// C: `Ffset`.
    pub fn fset(&mut self, symbol: LispObject, definition: LispObject) -> EvalResult {
        self.check_symbol(symbol)?;
        // Perhaps not quite the right error signal, but seems good enough.
        if symbol.is_nil() && !definition.is_nil() {
            return Err(self.xsignal1(Qsetting_constant, symbol));
        }
        // Ensure non-circularity.
        let mut s = definition;
        while s.is_symbol() && !s.is_nil() {
            if s == symbol {
                return Err(self.xsignal1(Qcyclic_function_indirection, symbol));
            }
            s = self.heap.symbol(s).function;
        }
        self.heap.symbol_mut(symbol).function = definition;
        Ok(definition)
    }

    /// C: `add_to_function_history`, src/data.c.
    fn add_to_function_history(
        &mut self,
        symbol: LispObject,
        olddef: LispObject,
    ) -> Result<(), Unwind> {
        let past = self.fget(symbol, Qfunction_history)?;
        // C: the file is the last string of Vcurrent_load_list.
        let mut file = Qnil;
        let mut tail = self.var(Qcurrent_load_list);
        while tail.is_cons() {
            let car = self.heap.car(tail);
            let cdr = self.heap.cdr(tail);
            if cdr.is_nil() && car.is_string() {
                file = car;
            }
            tail = cdr;
        }
        let tem = self.plist_member(past, file)?;
        if !tem.is_nil() {
            // New def from a file used before. Overwrite the previous
            // record associated with this file.
            if tem == past {
                return Ok(());
            }
            let pastlen = self.flength(past)?.xfixnum();
            let temlen = self.flength(tem)?.xfixnum();
            let tempos = pastlen - temlen;
            let prev = self.fnthcdr(tempos - 2, past)?;
            let tcdr = self.heap.cdr(tem);
            self.heap.set_cdr(prev, tcdr);
        }
        let inner = self.heap.cons(olddef, past);
        let new = self.heap.cons(file, inner);
        self.fput(symbol, Qfunction_history, new)?;
        Ok(())
    }

    /// C: `defalias` (static) + `Fdefalias`, src/data.c.
    pub fn defalias(
        &mut self,
        symbol: LispObject,
        definition: LispObject,
        docstring: LispObject,
    ) -> EvalResult {
        self.check_symbol(symbol)?;
        // LOADHIST_ATTACH (Fcons (Qdefun, symbol)) — load history is
        // Phase 7.
        let olddef = self.heap.symbol(symbol).function;
        if !olddef.is_nil() {
            self.add_to_function_history(symbol, olddef)?;
        }
        // Handle automatic advice activation.
        let hook = self.fget(symbol, Qdefalias_fset_function)?;
        if !hook.is_nil() {
            self.call2(hook, symbol, definition)?;
        } else {
            self.fset(symbol, definition)?;
        }
        if !docstring.is_nil() {
            self.fput(symbol, Qfunction_documentation, docstring)?;
        }
        // We used to return `definition', but now that `defun' and
        // `defmacro' expand to a call to `defalias', we return `symbol'.
        Ok(symbol)
    }

    // ----------------------------------------------------------------
    // Arrays. C: Faref / Faset.
    // ----------------------------------------------------------------

    /// C: `string_char_to_byte`, src/fns.c — byte offset of char IDX.
    pub fn string_char_to_byte(&self, string: LispObject, char_index: usize) -> usize {
        let s = self.heap.string(string);
        if !s.is_multibyte() {
            return char_index;
        }
        let bytes = s.bytes();
        let mut byte = 0;
        for _ in 0..char_index {
            let (_, len) = string_char_and_length(&bytes[byte..]);
            byte += len;
        }
        byte
    }

    /// C: `Faref`.
    pub fn faref(&mut self, array: LispObject, idx: LispObject) -> EvalResult {
        let idxval = self.check_fixnum(idx)?;
        if array.is_string() {
            let nchars = self.heap.string(array).nchars();
            if idxval < 0 || idxval as usize >= nchars {
                return Err(self.args_out_of_range(array, idx));
            }
            let s = self.heap.string(array);
            if !s.is_multibyte() {
                return Ok(LispObject::from_fixnum(s.bytes()[idxval as usize] as i64));
            }
            let byte = self.string_char_to_byte(array, idxval as usize);
            let (c, _) = string_char_and_length(&self.heap.string(array).bytes()[byte..]);
            return Ok(LispObject::from_fixnum(c as i64));
        }
        if let Some(bv) = self.heap.bool_vector(array) {
            if idxval < 0 || idxval as usize >= bv.size {
                return Err(self.args_out_of_range(array, idx));
            }
            return Ok(if bv.bitref(idxval as usize) { Qt } else { Qnil });
        }
        if self.heap.is_char_table(array) {
            let c = self.check_character(idx)?;
            return Ok(self.heap.char_table_ref(array, c));
        }
        match self.heap.pvsize(array) {
            Some(size) => {
                if idxval < 0 || idxval as usize >= size {
                    return Err(self.args_out_of_range(array, idx));
                }
                Ok(self.heap.vector_ref(array, idxval as usize))
            }
            None => Err(self.wrong_type_argument(Qarrayp, array)),
        }
    }

    /// C: `ARRAYP` — vector, string, char-table or bool-vector.
    pub fn arrayp(&self, x: LispObject) -> bool {
        x.is_string()
            || self.heap.is_plain_vector(x)
            || self.heap.is_char_table(x)
            || self.heap.is_bool_vector(x)
    }

    /// C: `Faset`.
    pub fn faset(&mut self, array: LispObject, idx: LispObject, newelt: LispObject) -> EvalResult {
        let idxval = self.check_fixnum(idx)?;
        if !self.heap.is_record(array) && !self.arrayp(array) {
            return Err(self.wrong_type_argument(Qarrayp, array));
        }
        if self.heap.is_plain_vector(array) || self.heap.is_record(array) {
            let size = self.heap.pvsize(array).unwrap();
            if idxval < 0 || idxval as usize >= size {
                return Err(self.args_out_of_range(array, idx));
            }
            self.heap.vector_set(array, idxval as usize, newelt);
            return Ok(newelt);
        }
        if self.heap.is_bool_vector(array) {
            let size = self.heap.bool_vector(array).unwrap().size;
            if idxval < 0 || idxval as usize >= size {
                return Err(self.args_out_of_range(array, idx));
            }
            self.heap
                .bool_vector_mut(array)
                .unwrap()
                .set(idxval as usize, !newelt.is_nil());
            return Ok(newelt);
        }
        if self.heap.is_char_table(array) {
            let c = self.check_character(idx)?;
            self.heap.char_table_set(array, c, newelt);
            return Ok(newelt);
        }
        // STRINGP
        let nchars = self.heap.string(array).nchars();
        if idxval < 0 || idxval as usize >= nchars {
            return Err(self.args_out_of_range(array, idx));
        }
        let c = self.check_character(newelt)?;
        let idxval = idxval as usize;
        let multibyte = self.heap.string(array).is_multibyte();
        let (byte_pos, prev_bytes);
        if multibyte {
            byte_pos = self.string_char_to_byte(array, idxval);
            let head = self.heap.string(array).bytes()[byte_pos];
            prev_bytes = lisp_core::character::bytes_by_char_head(head);
        } else if c < 0x100 {
            // SINGLE_BYTE_CHAR_P: store the byte.
            let mut data = self.heap.string(array).bytes().to_vec();
            data[idxval] = c as u8;
            self.heap.string_set_contents(array, data, nchars, false);
            return Ok(newelt);
        } else {
            if self
                .heap
                .string(array)
                .bytes()
                .iter()
                .any(|b| !b.is_ascii())
            {
                return Err(self.args_out_of_range(array, newelt));
            }
            // ARRAY is an ASCII string. Convert it to a multibyte string.
            byte_pos = idxval;
            prev_bytes = 1;
        }
        let mut data = self.heap.string(array).bytes().to_vec();
        let mut new_char = Vec::with_capacity(5);
        char_string(c, &mut new_char);
        data.splice(byte_pos..byte_pos + prev_bytes, new_char);
        self.heap.string_set_contents(array, data, nchars, true);
        Ok(newelt)
    }

    // ----------------------------------------------------------------
    // Integers. C: src/bignum.c helpers.
    // ----------------------------------------------------------------

    /// C: `make_integer_mpz` + `make_bignum_bits`'s `integer-width`
    /// check: a fixnum when VALUE fits, a bignum otherwise, or
    /// `overflow-error` when the value needs more than `integer-width`
    /// bits (and more than twice the machine word).
    pub fn make_integer(&mut self, value: BigInt) -> EvalResult {
        let bits = value.bits();
        let width = self.var_int(Qinteger_width);
        if (width as u64) < bits && 128 < bits {
            return Err(self.overflow_error());
        }
        Ok(self.heap.make_integer(value))
    }

    /// C: `make_int` for an `i128` result of two-fixnum arithmetic.
    pub fn make_int(&mut self, n: i128) -> EvalResult {
        if (MOST_NEGATIVE_FIXNUM as i128..=MOST_POSITIVE_FIXNUM as i128).contains(&n) {
            Ok(LispObject::from_fixnum(n as i64))
        } else {
            self.make_integer(BigInt::from(n))
        }
    }

    /// C: `bignum_integer` — the value of a Lisp integer as a `BigInt`.
    /// Panics if X is not an integer (callers check).
    pub fn integer_value(&self, x: LispObject) -> BigInt {
        self.heap
            .integer_value(x)
            .expect("integer_value on non-integer")
    }

    /// C: `bignum_to_double` (`mpz_get_d_rounded` — nearest double).
    pub fn bignum_to_double(&self, x: LispObject) -> f64 {
        self.heap
            .bignum(x)
            .and_then(|b| b.to_f64())
            .unwrap_or(f64::INFINITY)
    }

    /// C: `XFLOATINT` — a number as f64 (bignums rounded to nearest).
    pub fn xfloatint(&self, x: LispObject) -> f64 {
        if x.is_float() {
            self.heap.float_value(x)
        } else if let Some(n) = x.as_fixnum() {
            n as f64
        } else {
            self.bignum_to_double(x)
        }
    }

    /// C: `double_to_integer`, src/bignum.c — D truncated to an integer;
    /// `overflow-error` unless finite.
    pub fn double_to_integer(&mut self, d: f64) -> EvalResult {
        if !d.is_finite() {
            return Err(self.overflow_error());
        }
        let v = BigInt::from_f64(d.trunc()).expect("finite double converts");
        self.make_integer(v)
    }

    // ----------------------------------------------------------------
    // Arithmetic. C: arith_driver and friends.
    // ----------------------------------------------------------------

    /// C: `check_number_coerce_marker` (markers arrive with Phase 3).
    pub fn check_number_coerce_marker(&mut self, x: LispObject) -> EvalResult {
        if self.numberp(x) {
            Ok(x)
        } else if self.heap.is_marker(x) {
            Ok(self.marker_position(x)?.lisp())
        } else {
            Err(self.wrong_type_argument(Qnumber_or_marker_p, x))
        }
    }

    /// C: `marker_position`, src/marker.c — errors when the marker points
    /// nowhere.
    pub fn marker_position(&mut self, marker: LispObject) -> Result<CharPos, Unwind> {
        let m = *self.heap.marker(marker).expect("marker");
        if m.buffer.is_none() {
            return Err(self.error("Marker does not point anywhere"));
        }
        Ok(m.charpos)
    }

    /// C: `marker_byte_position`.
    pub fn marker_byte_position(&mut self, marker: LispObject) -> Result<BytePos, Unwind> {
        let m = *self.heap.marker(marker).expect("marker");
        if m.buffer.is_none() {
            return Err(self.error("Marker does not point anywhere"));
        }
        Ok(m.bytepos)
    }

    /// C: `fix_position`, src/buffer.c — a fixnum or marker position as
    /// an integer; bignums clip to the fixnum range.
    pub fn fix_position(&mut self, pos: LispObject) -> Result<i64, Unwind> {
        if let Some(n) = pos.as_fixnum() {
            return Ok(n);
        }
        if self.heap.is_marker(pos) {
            return Ok(self.marker_position(pos)?.0 as i64);
        }
        match self.heap.bignum(pos) {
            Some(b) => Ok(if b.is_negative() {
                MOST_NEGATIVE_FIXNUM
            } else {
                MOST_POSITIVE_FIXNUM
            }),
            None => Err(self.wrong_type_argument(Qinteger_or_marker_p, pos)),
        }
    }

    /// C: `check_integer_coerce_marker`.
    pub fn check_integer_coerce_marker(&mut self, x: LispObject) -> EvalResult {
        if self.integerp(x) {
            Ok(x)
        } else if self.heap.is_marker(x) {
            Ok(self.marker_position(x)?.lisp())
        } else {
            Err(self.wrong_type_argument(Qinteger_or_marker_p, x))
        }
    }

    /// C: `arith_driver`, src/data.c: the fixnum fast path, falling
    /// into `bignum_arith_driver` on overflow or a bignum argument, or
    /// `float_arith_driver` on a float.
    pub fn arith_driver(
        &mut self,
        code: ArithOp,
        args: &[LispObject],
        val: LispObject,
    ) -> EvalResult {
        let nargs = args.len();
        debug_assert!(nargs >= 2);
        let mut argnum = 0usize;
        let mut val = val;
        let mut accum: i64 = val.as_fixnum().unwrap_or(0);
        if val.is_fixnum() {
            loop {
                argnum += 1;
                if argnum == nargs {
                    return self.make_int(accum as i128);
                }
                val = self.check_number_coerce_marker(args[argnum])?;
                // Set NEXT to the next value if it fits, else exit the loop.
                let Some(next) = val.as_fixnum() else { break };
                // Set ACCUM to the next operation's result if it fits,
                // else exit the loop (C: intmax_t overflow).
                let a = match code {
                    ArithOp::Add => accum.checked_add(next),
                    ArithOp::Mult => accum.checked_mul(next),
                    ArithOp::Sub => accum.checked_sub(next),
                    ArithOp::Div => {
                        if next == 0 {
                            return Err(self.xsignal0(Qarith_error));
                        }
                        // Cannot overflow: |accum| <= MOST_POSITIVE_FIXNUM.
                        accum /= next;
                        continue;
                    }
                    ArithOp::Logand => {
                        accum &= next;
                        continue;
                    }
                    ArithOp::Logior => {
                        accum |= next;
                        continue;
                    }
                    ArithOp::Logxor => {
                        accum ^= next;
                        continue;
                    }
                };
                match a {
                    Some(a) => accum = a,
                    None => break,
                }
            }
            if val.is_fixnum() {
                // intmax_t overflow in C → bignum driver with the current
                // accumulator and this argument.
                return self.bignum_arith_driver(code, args, argnum, BigInt::from(accum), val);
            }
        }
        if val.is_float() {
            return self.float_arith_driver(code, args, argnum, accum as f64, val);
        }
        self.bignum_arith_driver(code, args, argnum, BigInt::from(accum), val)
    }

    fn bignum_step(&mut self, code: ArithOp, accum: BigInt, next: BigInt) -> EvalResult2 {
        Ok(match code {
            ArithOp::Add => accum + next,
            ArithOp::Sub => accum - next,
            ArithOp::Mult => accum * next,
            ArithOp::Logand => accum & next,
            ArithOp::Logior => accum | next,
            ArithOp::Logxor => accum ^ next,
            ArithOp::Div => {
                if next.is_zero() {
                    return Err(self.xsignal0(Qarith_error));
                }
                accum / next // mpz_tdiv_q: truncating
            }
        })
    }

    /// C: `bignum_arith_driver`.
    fn bignum_arith_driver(
        &mut self,
        code: ArithOp,
        args: &[LispObject],
        argnum: usize,
        iaccum: BigInt,
        val: LispObject,
    ) -> EvalResult {
        let nargs = args.len();
        let mut argnum = argnum;
        let mut val = val;
        let mut accum = if argnum == 0 {
            self.integer_value(val)
        } else {
            let next = self.integer_value(val);
            self.bignum_step(code, iaccum, next)?
        };
        loop {
            argnum += 1;
            if argnum == nargs {
                return self.make_integer(accum);
            }
            val = self.check_number_coerce_marker(args[argnum])?;
            if val.is_float() {
                let d = accum.to_f64().unwrap_or(f64::INFINITY);
                return self.float_arith_driver(code, args, argnum, d, val);
            }
            let next = self.integer_value(val);
            accum = self.bignum_step(code, accum, next)?;
        }
    }

    /// C: `float_arith_driver` — CODE must be a floating-point op.
    fn float_arith_driver(
        &mut self,
        code: ArithOp,
        args: &[LispObject],
        argnum: usize,
        accum: f64,
        next: LispObject,
    ) -> EvalResult {
        if !code.is_floating_point_op() {
            return Err(self.wrong_type_argument(Qinteger_or_marker_p, next));
        }
        let nf = self.heap.float_value(next);
        self.floatop_arith_driver(code, args, argnum, accum, nf)
    }

    /// C: `floatop_arith_driver`.
    pub fn floatop_arith_driver(
        &mut self,
        code: ArithOp,
        args: &[LispObject],
        argnum: usize,
        accum: f64,
        next: f64,
    ) -> EvalResult {
        let nargs = args.len();
        let mut argnum = argnum;
        let mut accum = accum;
        let mut next = next;
        if argnum == 0 {
            accum = next;
        } else {
            accum = self.float_step(code, accum, next);
        }
        loop {
            argnum += 1;
            if argnum == nargs {
                return Ok(self.heap.make_float(accum));
            }
            let v = self.check_number_coerce_marker(args[argnum])?;
            next = self.xfloatint(v);
            accum = self.float_step(code, accum, next);
        }
    }

    fn float_step(&self, code: ArithOp, accum: f64, next: f64) -> f64 {
        match code {
            ArithOp::Add => accum + next,
            ArithOp::Sub => accum - next,
            ArithOp::Mult => accum * next,
            // IEEE floating point: division by zero yields inf/nan.
            ArithOp::Div => accum / next,
            _ => unreachable!("not a floating-point op"),
        }
    }

    /// C: `mpz_cmp_d` — compare the integer B with the finite double F:
    /// -1, 0, 1.
    pub(crate) fn bignum_cmp_double(b: &BigInt, f: f64) -> i64 {
        debug_assert!(f.is_finite());
        let fl = f.floor();
        let fb = BigInt::from_f64(fl).expect("finite");
        match b.cmp(&fb) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Greater => 1,
            // b == floor(f): equal iff f is integral, else b < f.
            std::cmp::Ordering::Equal => {
                if fl == f {
                    0
                } else {
                    -1
                }
            }
        }
    }

    /// C: `arithcompare`, src/data.c.
    pub fn arithcompare(
        &mut self,
        num1: LispObject,
        num2: LispObject,
        comparison: ArithComparison,
    ) -> EvalResult {
        let num1 = self.check_number_coerce_marker(num1)?;
        let num2 = self.check_number_coerce_marker(num2)?;
        let (mut lt, mut eq, mut gt) = (false, true, false);
        let (mut i1, mut i2): (i64, i64) = (0, 0);
        if num1.is_float() {
            let f1 = self.heap.float_value(num1);
            if num2.is_float() {
                let f2 = self.heap.float_value(num2);
                lt = f1 < f2;
                eq = f1 == f2;
                gt = f1 > f2;
            } else if num2.is_fixnum() {
                // Compare a float to an integer by converting the integer
                // to a double, and breaking a tie with the integers.
                let f2 = num2.xfixnum() as f64;
                lt = f1 < f2;
                eq = f1 == f2;
                gt = f1 > f2;
                i1 = f2 as i64;
                i2 = num2.xfixnum();
            } else if f1.is_nan() {
                lt = false;
                eq = false;
                gt = false;
            } else if f1.is_infinite() {
                i2 = if f1 > 0.0 { -1 } else { 1 };
            } else {
                let b2 = self.integer_value(num2);
                i2 = Self::bignum_cmp_double(&b2, f1);
            }
        } else if num1.is_fixnum() {
            if num2.is_float() {
                let f1 = num1.xfixnum() as f64;
                let f2 = self.heap.float_value(num2);
                lt = f1 < f2;
                eq = f1 == f2;
                gt = f1 > f2;
                i1 = num1.xfixnum();
                i2 = f1 as i64;
            } else if num2.is_fixnum() {
                i1 = num1.xfixnum();
                i2 = num2.xfixnum();
            } else {
                // A bignum never fits a fixnum: its sign decides.
                i2 = if self.integer_value(num2).is_negative() {
                    -1
                } else {
                    1
                };
            }
        } else if num2.is_float() {
            let f2 = self.heap.float_value(num2);
            if f2.is_nan() {
                lt = false;
                eq = false;
                gt = false;
            } else if f2.is_infinite() {
                i1 = if f2 > 0.0 { -1 } else { 1 };
            } else {
                let b1 = self.integer_value(num1);
                i1 = Self::bignum_cmp_double(&b1, f2);
            }
        } else if num2.is_fixnum() {
            i1 = if self.integer_value(num1).is_negative() {
                -1
            } else {
                1
            };
        } else {
            let (b1, b2) = (self.integer_value(num1), self.integer_value(num2));
            i1 = match b1.cmp(&b2) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            };
        }
        if eq {
            // The two-double comparison either reported equality, or was
            // not done. Break the tie by comparing the integers.
            lt = i1 < i2;
            eq = i1 == i2;
            gt = i1 > i2;
        }
        let test = match comparison {
            ArithComparison::Equal => eq,
            ArithComparison::NotEqual => !eq,
            ArithComparison::Less => lt,
            ArithComparison::LessOrEqual => lt | eq,
            ArithComparison::Grtr => gt,
            ArithComparison::GrtrOrEqual => gt | eq,
        };
        Ok(if test { Qt } else { Qnil })
    }

    fn arithcompare_driver(
        &mut self,
        args: &[LispObject],
        comparison: ArithComparison,
    ) -> EvalResult {
        for i in 1..args.len() {
            if self
                .arithcompare(args[i - 1], args[i], comparison)?
                .is_nil()
            {
                return Ok(Qnil);
            }
        }
        Ok(Qt)
    }

    /// C: `integer_remainder` — NUM % DEN (or NUM mod DEN if MODULO).
    fn integer_remainder(&mut self, num: LispObject, den: LispObject, modulo: bool) -> EvalResult {
        if let Some(d) = den.as_fixnum() {
            if d == 0 {
                return Err(self.xsignal0(Qarith_error));
            }
            let mut r: i64 = if let Some(n) = num.as_fixnum() {
                n.wrapping_rem(d)
            } else {
                // C: mpz_tdiv_ui on |d| then re-sign by the dividend.
                let n = self.integer_value(num);
                let rem = (&n % BigInt::from(d.unsigned_abs())).abs();
                let r = rem.to_i64().unwrap_or(0);
                if n.is_negative() { -r } else { r }
            };
            // If MODULO and the remainder has the wrong sign, fix it.
            if modulo && (if d < 0 { r > 0 } else { r < 0 }) {
                r += d;
            }
            return Ok(LispObject::from_fixnum(r));
        }
        let d = self.integer_value(den);
        let n = self.integer_value(num);
        let mut r = &n % &d; // truncating remainder (mpz_tdiv_r)
        if modulo {
            // If the remainder has the wrong sign, fix it.
            let wrong = if d.is_negative() {
                r.is_positive()
            } else {
                r.is_negative()
            };
            if wrong {
                r += &d;
            }
        }
        self.make_integer(r)
    }

    /// C: `fmod_float`, src/floatfns.c.
    pub fn fmod_float(&mut self, x: LispObject, y: LispObject) -> EvalResult {
        let f1 = self.xfloatint(x);
        let f2 = self.xfloatint(y);
        let mut f1 = f1 % f2;
        // If the "remainder" comes out with the wrong sign, fix it.
        if if f2 < 0.0 { f1 > 0.0 } else { f1 < 0.0 } {
            f1 += f2;
        }
        Ok(self.heap.make_float(f1))
    }

    fn minmax_driver(&mut self, args: &[LispObject], comparison: ArithComparison) -> EvalResult {
        let mut accum = self.check_number_coerce_marker(args[0])?;
        for &a in &args[1..] {
            let val = self.check_number_coerce_marker(a)?;
            if !self.arithcompare(val, accum, comparison)?.is_nil() {
                accum = val;
            } else if val.is_float() && self.heap.float_value(val).is_nan() {
                return Ok(val);
            }
        }
        Ok(accum)
    }

    /// C: `Fnumber_to_string`.
    pub fn number_to_string(&mut self, number: LispObject) -> EvalResult {
        if let Some(n) = number.as_fixnum() {
            return Ok(self.heap.make_unibyte_string(n.to_string().as_bytes()));
        }
        if let Some(b) = self.heap.bignum(number) {
            // C: bignum_to_string (number, 10).
            let s = b.to_string();
            return Ok(self.heap.make_unibyte_string(s.as_bytes()));
        }
        if number.is_float() {
            let s = float_to_string(self.heap.float_value(number));
            return Ok(self.heap.make_unibyte_string(s.as_bytes()));
        }
        Err(self.wrong_type_argument(Qnumberp, number))
    }

    /// C: `expt_integer`, src/data.c — X ** Y for integers, Y >= 0.
    pub fn expt_integer(&mut self, x: LispObject, y: LispObject) -> EvalResult {
        // Special cases for -1 <= x <= 1, which never overflow.
        if x == LispObject::from_fixnum(1) {
            return Ok(x);
        }
        if x == LispObject::from_fixnum(0) {
            return Ok(if x == y {
                LispObject::from_fixnum(1)
            } else {
                x
            });
        }
        if x == LispObject::from_fixnum(-1) {
            let odd = if let Some(n) = y.as_fixnum() {
                n & 1 != 0
            } else {
                self.integer_value(y).bit(0)
            };
            return Ok(if odd { x } else { LispObject::from_fixnum(1) });
        }
        let Some(exp) = y.as_fixnum() else {
            // C: a bignum exponent never fits unsigned long here.
            return Err(self.overflow_error());
        };
        // C computes the power (emacs_mpz_pow_ui's limb limit is far
        // beyond any `integer-width`) and make_integer_mpz then rejects
        // it. Skip the computation when a lower bound on the result's
        // size already guarantees that rejection: |x| >= 2^(b-1) gives
        // |x|^y >= 2^((b-1)y), i.e. at least (b-1)y+1 bits.
        let base = self.integer_value(x);
        let min_bits = (base.bits() as u128 - 1) * (exp as u128) + 1;
        let width = self.var_int(Qinteger_width) as u128;
        if min_bits > width.max(128) {
            return Err(self.overflow_error());
        }
        let r = num_traits::Pow::pow(base, exp as u64);
        self.make_integer(r)
    }

    /// C: `Ftype_of`.
    pub fn type_of(&mut self, object: LispObject) -> LispObject {
        if object.is_symbol() {
            Qsymbol
        } else if self.integerp(object) {
            Qinteger
        } else if self.heap.subr(object).is_some() {
            Qsubr
        } else {
            self.cl_type_of(object)
        }
    }

    /// C: `Fcl_type_of`.
    pub fn cl_type_of(&mut self, object: LispObject) -> LispObject {
        match object.xtype() {
            LispType::Fixnum => Qfixnum,
            LispType::Symbol => {
                if object.is_nil() {
                    Qnull
                } else if object == Qt {
                    Qboolean
                } else {
                    Qsymbol
                }
            }
            LispType::String => Qstring,
            LispType::Cons => Qcons,
            LispType::Float => Qfloat,
            LispType::Vectorlike => match self.heap.vectorlike(object) {
                Vectorlike::Normal(_) => Qvector,
                Vectorlike::Obarray(_) => Qobarray,
                Vectorlike::Bignum(_) => Qbignum,
                Vectorlike::HashTable(_) => Qhash_table,
                Vectorlike::BoolVector(_) => Qbool_vector,
                Vectorlike::Buffer(_) => Qbuffer,
                Vectorlike::Marker(_) => Qmarker,
                Vectorlike::CharTable(_) => Qchar_table,
                Vectorlike::SubCharTable(_) => Qsub_char_table,
                Vectorlike::Subr(s) => {
                    if s.max_args == UNEVALLED {
                        Qspecial_form
                    } else {
                        Qprimitive_function
                    }
                }
                Vectorlike::Closure(slots) => {
                    if slots[crate::eval::CLOSURE_CODE].is_cons() {
                        Qinterpreted_function
                    } else {
                        Qbyte_code_function
                    }
                }
                Vectorlike::Record(slots) => {
                    let t = slots[0];
                    // Return the type name field of the class!
                    if self.heap.is_record(t) && self.heap.pvsize(t).unwrap_or(0) > 1 {
                        self.heap.vector_ref(t, 1)
                    } else {
                        t
                    }
                }
            },
        }
    }
}

type EvalResult2 = Result<BigInt, Unwind>;

/// C: `restore_symbol_trapped_write` — unwind function.
fn restore_symbol_trapped_write(it: &mut Interp, symbol: LispObject) {
    // C: set_symbol_trapped_write (symbol, SYMBOL_TRAPPED_WRITE); the
    // constant check cannot fail here since the symbol was trapped.
    if it.heap.symbol(symbol).trapped_write != TrappedWrite::NoWrite {
        it.heap.symbol_mut(symbol).trapped_write = TrappedWrite::Trapped;
    }
}

/// C: `enum arithop`, src/data.c.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArithOp {
    Add,
    Sub,
    Mult,
    Div,
    Logand,
    Logior,
    Logxor,
}

impl ArithOp {
    /// C: `floating_point_op`.
    fn is_floating_point_op(self) -> bool {
        matches!(
            self,
            ArithOp::Add | ArithOp::Sub | ArithOp::Mult | ArithOp::Div
        )
    }
}

/// C: `enum Arith_Comparison`, src/lisp.h.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArithComparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Grtr,
    GrtrOrEqual,
}

// --------------------------------------------------------------------
// DEFUN wrappers.
// --------------------------------------------------------------------

fn bool_to_lisp(b: bool) -> LispObject {
    if b { Qt } else { Qnil }
}

crate::defsubr! {
    S_EQ = "eq", min 2;
    fn f_eq(_it, obj1, obj2) -> EvalResult {
        Ok(bool_to_lisp(obj1 == obj2))
    }
}
crate::defsubr! {
    S_NULL = "null", min 1;
    fn f_null(_it, object) -> EvalResult {
        Ok(bool_to_lisp(object.is_nil()))
    }
}
crate::defsubr! {
    S_TYPE_OF = "type-of", min 1;
    fn f_type_of(it, object) -> EvalResult {
        Ok(it.type_of(object))
    }
}
crate::defsubr! {
    S_CL_TYPE_OF = "cl-type-of", min 1;
    fn f_cl_type_of(it, object) -> EvalResult {
        Ok(it.cl_type_of(object))
    }
}
crate::defsubr! {
    S_CONSP = "consp", min 1;
    fn f_consp(_it, object) -> EvalResult {
        Ok(bool_to_lisp(object.is_cons()))
    }
}
crate::defsubr! {
    S_ATOM = "atom", min 1;
    fn f_atom(_it, object) -> EvalResult {
        Ok(bool_to_lisp(!object.is_cons()))
    }
}
crate::defsubr! {
    S_LISTP = "listp", min 1;
    fn f_listp(_it, object) -> EvalResult {
        Ok(bool_to_lisp(object.is_cons() || object.is_nil()))
    }
}
crate::defsubr! {
    S_NLISTP = "nlistp", min 1;
    fn f_nlistp(_it, object) -> EvalResult {
        Ok(bool_to_lisp(!(object.is_cons() || object.is_nil())))
    }
}
crate::defsubr! {
    S_SYMBOLP = "symbolp", min 1;
    fn f_symbolp(_it, object) -> EvalResult {
        Ok(bool_to_lisp(object.is_symbol()))
    }
}
crate::defsubr! {
    /// C: `Fbare_symbol_p` (symbols with position are not modeled: every
    /// symbol is bare).
    S_BARE_SYMBOL_P = "bare-symbol-p", min 1;
    fn f_bare_symbol_p(_it, object) -> EvalResult {
        Ok(bool_to_lisp(object.is_symbol()))
    }
}
crate::defsubr! {
    S_SYMBOL_WITH_POS_P = "symbol-with-pos-p", min 1;
    fn f_symbol_with_pos_p(_it, _object) -> EvalResult {
        Ok(Qnil)
    }
}
crate::defsubr! {
    S_KEYWORDP = "keywordp", min 1;
    fn f_keywordp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.keywordp(object)))
    }
}
crate::defsubr! {
    S_VECTORP = "vectorp", min 1;
    fn f_vectorp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.heap.is_plain_vector(object)))
    }
}
crate::defsubr! {
    S_RECORDP = "recordp", min 1;
    fn f_recordp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.heap.is_record(object)))
    }
}
crate::defsubr! {
    S_STRINGP = "stringp", min 1;
    fn f_stringp(_it, object) -> EvalResult {
        Ok(bool_to_lisp(object.is_string()))
    }
}
crate::defsubr! {
    S_MULTIBYTE_STRING_P = "multibyte-string-p", min 1;
    fn f_multibyte_string_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(
            object.is_string() && it.heap.string(object).is_multibyte(),
        ))
    }
}
crate::defsubr! {
    S_CHAR_TABLE_P = "char-table-p", min 1;
    fn f_char_table_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.heap.is_char_table(object)))
    }
}
crate::defsubr! {
    S_VECTOR_OR_CHAR_TABLE_P = "vector-or-char-table-p", min 1;
    fn f_vector_or_char_table_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(
            it.heap.is_plain_vector(object) || it.heap.is_char_table(object),
        ))
    }
}
crate::defsubr! {
    S_ARRAYP = "arrayp", min 1;
    fn f_arrayp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.arrayp(object)))
    }
}
crate::defsubr! {
    S_SEQUENCEP = "sequencep", min 1;
    fn f_sequencep(it, object) -> EvalResult {
        Ok(bool_to_lisp(
            object.is_cons() || object.is_nil() || it.arrayp(object),
        ))
    }
}
crate::defsubr! {
    S_BUFFERP = "bufferp", min 1;
    fn f_bufferp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.heap.is_buffer(object)))
    }
}
crate::defsubr! {
    S_MARKERP = "markerp", min 1;
    fn f_markerp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.heap.is_marker(object)))
    }
}
crate::defsubr! {
    /// C: `Flocal_variable_p`.
    S_LOCAL_VARIABLE_P = "local-variable-p", min 1;
    fn f_local_variable_p(it, variable, buffer) -> EvalResult {
        Ok(bool_to_lisp(it.local_variable_p(variable, buffer)?))
    }
}
crate::defsubr! {
    /// C: `Flocal_variable_if_set_p`.
    S_LOCAL_VARIABLE_IF_SET_P = "local-variable-if-set-p", min 1;
    fn f_local_variable_if_set_p(it, variable, buffer) -> EvalResult {
        it.check_symbol(variable)?;
        let mut sym = variable;
        loop {
            match it.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => return Ok(Qnil),
                Redirect::Localized(idx) => {
                    if it.heap.blv(idx).local_if_set {
                        return Ok(Qt);
                    }
                    return f_local_variable_p(it, &[sym, buffer]);
                }
                // All BUFFER_OBJFWD slots become local if they are set.
                Redirect::Forwarded(Fwd::BufferObj { .. }) => return Ok(Qt),
                Redirect::Forwarded(_) => return Ok(Qnil),
            }
        }
    }
}
crate::defsubr! {
    /// C: `Fbuffer_local_value`, src/buffer.c.
    S_BUFFER_LOCAL_VALUE = "buffer-local-value", min 2;
    fn f_buffer_local_value(it, variable, buffer) -> EvalResult {
        let result = it.buffer_local_value_raw(variable, buffer)?;
        if result == Qunbound {
            return Err(it.xsignal1(Qvoid_variable, variable));
        }
        Ok(result)
    }
}
crate::defsubr! {
    /// C: `Fbuffer_local_variables`, src/buffer.c — `local_var_alist`
    /// entries (next slice) then the per-buffer slots.
    S_BUFFER_LOCAL_VARIABLES = "buffer-local-variables", min 0;
    fn f_buffer_local_variables(it, buffer) -> EvalResult {
        let buf = it.decode_buffer(buffer)?;
        let mut result = it.buffer_lisp_local_variables(buf, false)?;
        // C: buffer_local_variables_1 over FOR_EACH_PER_BUFFER_OBJECT_AT,
        // which stops before `undo_list`; that one is added last.
        let mut slots: Vec<(BufferSlot, LispObject)> = BufferSlot::ALL
            .iter()
            .filter(|s| **s != BufferSlot::UndoList)
            .map(|s| (*s, Qnil))
            .collect();
        slots.push((BufferSlot::UndoList, Qbuffer_undo_list));
        for (slot, forced_sym) in slots {
            let idx = slot.local_flag();
            let psym = it.per_buffer_symbols[slot as usize];
            if (idx == -1 || it.per_buffer_value_p(buf, slot)) && psym.is_symbol() && !psym.is_nil() {
                let sym = if forced_sym.is_nil() {
                    psym
                } else {
                    forced_sym
                };
                let val = it.per_buffer_value(buf, slot);
                let tem = if val == Qunbound {
                    sym
                } else {
                    it.heap.cons(sym, val)
                };
                result = it.heap.cons(tem, result);
            }
        }
        Ok(result)
    }
}
crate::defsubr! {
    S_SUBRP = "subrp", min 1;
    fn f_subrp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.heap.subr(object).is_some()))
    }
}
crate::defsubr! {
    S_CLOSUREP = "closurep", min 1;
    fn f_closurep(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.heap.is_closure(object)))
    }
}
crate::defsubr! {
    S_BYTE_CODE_FUNCTION_P = "byte-code-function-p", min 1;
    fn f_byte_code_function_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(
            it.heap.is_closure(object)
                && it
                    .heap
                    .vector_ref(object, crate::eval::CLOSURE_CODE)
                    .is_string(),
        ))
    }
}
crate::defsubr! {
    S_INTERPRETED_FUNCTION_P = "interpreted-function-p", min 1;
    fn f_interpreted_function_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(
            it.heap.is_closure(object)
                && it
                    .heap
                    .vector_ref(object, crate::eval::CLOSURE_CODE)
                    .is_cons(),
        ))
    }
}
crate::defsubr! {
    S_MODULE_FUNCTION_P = "module-function-p", min 1;
    fn f_module_function_p(_it, _object) -> EvalResult {
        Ok(Qnil)
    }
}
crate::defsubr! {
    S_CHAR_OR_STRING_P = "char-or-string-p", min 1;
    fn f_char_or_string_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.characterp(object) || object.is_string()))
    }
}
crate::defsubr! {
    S_CHARACTERP = "characterp", min 1;
    fn f_characterp(it, object, _ignore) -> EvalResult {
        Ok(bool_to_lisp(it.characterp(object)))
    }
}
crate::defsubr! {
    S_INTEGERP = "integerp", min 1;
    fn f_integerp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.integerp(object)))
    }
}
crate::defsubr! {
    S_INTEGER_OR_MARKER_P = "integer-or-marker-p", min 1;
    fn f_integer_or_marker_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.integerp(object) || it.heap.is_marker(object)))
    }
}
crate::defsubr! {
    /// C: `Fnatnump`.
    S_NATNUMP = "natnump", min 1;
    fn f_natnump(it, object) -> EvalResult {
        if let Some(n) = object.as_fixnum() {
            return Ok(bool_to_lisp(n >= 0));
        }
        Ok(bool_to_lisp(
            it.heap.bignum(object).is_some_and(|b| !b.is_negative()),
        ))
    }
}
crate::defsubr! {
    S_NUMBERP = "numberp", min 1;
    fn f_numberp(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.numberp(object)))
    }
}
crate::defsubr! {
    S_NUMBER_OR_MARKER_P = "number-or-marker-p", min 1;
    fn f_number_or_marker_p(it, object) -> EvalResult {
        Ok(bool_to_lisp(it.numberp(object) || it.heap.is_marker(object)))
    }
}
crate::defsubr! {
    S_FLOATP = "floatp", min 1;
    fn f_floatp(_it, object) -> EvalResult {
        Ok(bool_to_lisp(object.is_float()))
    }
}
crate::defsubr! {
    S_THREADP = "threadp", min 1;
    fn f_threadp(_it, _object) -> EvalResult {
        Ok(Qnil)
    }
}
crate::defsubr! {
    S_MUTEXP = "mutexp", min 1;
    fn f_mutexp(_it, _object) -> EvalResult {
        Ok(Qnil)
    }
}
crate::defsubr! {
    S_CONDITION_VARIABLE_P = "condition-variable-p", min 1;
    fn f_condition_variable_p(_it, _object) -> EvalResult {
        Ok(Qnil)
    }
}

crate::defsubr! {
    S_CAR = "car", min 1;
    fn f_car(it, list) -> EvalResult {
        it.fcar(list)
    }
}
crate::defsubr! {
    S_CAR_SAFE = "car-safe", min 1;
    fn f_car_safe(it, object) -> EvalResult {
        Ok(if object.is_cons() {
            it.heap.car(object)
        } else {
            Qnil
        })
    }
}
crate::defsubr! {
    S_CDR = "cdr", min 1;
    fn f_cdr(it, list) -> EvalResult {
        it.fcdr(list)
    }
}
crate::defsubr! {
    S_CDR_SAFE = "cdr-safe", min 1;
    fn f_cdr_safe(it, object) -> EvalResult {
        Ok(if object.is_cons() {
            it.heap.cdr(object)
        } else {
            Qnil
        })
    }
}
crate::defsubr! {
    S_SETCAR = "setcar", min 2;
    fn f_setcar(it, cell, newcar) -> EvalResult {
        it.check_cons(cell)?;
        it.heap.set_car(cell, newcar);
        Ok(newcar)
    }
}
crate::defsubr! {
    S_SETCDR = "setcdr", min 2;
    fn f_setcdr(it, cell, newcdr) -> EvalResult {
        it.check_cons(cell)?;
        it.heap.set_cdr(cell, newcdr);
        Ok(newcdr)
    }
}

crate::defsubr! {
    S_BOUNDP = "boundp", min 1;
    fn f_boundp(it, symbol) -> EvalResult {
        it.boundp(symbol)
    }
}
crate::defsubr! {
    S_FBOUNDP = "fboundp", min 1;
    fn f_fboundp(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        Ok(bool_to_lisp(!it.heap.symbol(symbol).function.is_nil()))
    }
}
crate::defsubr! {
    S_MAKUNBOUND = "makunbound", min 1;
    fn f_makunbound(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        if it.symbol_constant_p(symbol) {
            return Err(it.xsignal1(Qsetting_constant, symbol));
        }
        it.set(symbol, Qunbound)?;
        Ok(symbol)
    }
}
crate::defsubr! {
    S_FMAKUNBOUND = "fmakunbound", min 1;
    fn f_fmakunbound(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        if symbol.is_nil() || symbol == Qt {
            return Err(it.xsignal1(Qsetting_constant, symbol));
        }
        it.heap.symbol_mut(symbol).function = Qnil;
        Ok(symbol)
    }
}
crate::defsubr! {
    S_SYMBOL_FUNCTION = "symbol-function", min 1;
    fn f_symbol_function(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        Ok(it.heap.symbol(symbol).function)
    }
}
crate::defsubr! {
    S_SYMBOL_PLIST = "symbol-plist", min 1;
    fn f_symbol_plist(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        Ok(it.heap.symbol(symbol).plist)
    }
}
crate::defsubr! {
    S_SYMBOL_NAME = "symbol-name", min 1;
    fn f_symbol_name(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        Ok(it.heap.symbol(symbol).name)
    }
}
crate::defsubr! {
    S_BARE_SYMBOL = "bare-symbol", min 1;
    fn f_bare_symbol(it, sym) -> EvalResult {
        if sym.is_symbol() {
            return Ok(sym);
        }
        let preds = it.heap.list(&[Qsymbolp, Qsymbol_with_pos_p]);
        Err(it.xsignal2(Qwrong_type_argument, preds, sym))
    }
}
crate::defsubr! {
    S_REMOVE_POS_FROM_SYMBOL = "remove-pos-from-symbol", min 1;
    fn f_remove_pos_from_symbol(_it, arg) -> EvalResult {
        Ok(arg)
    }
}
crate::defsubr! {
    S_FSET = "fset", min 2;
    fn f_fset(it, symbol, definition) -> EvalResult {
        it.fset(symbol, definition)
    }
}
crate::defsubr! {
    S_DEFALIAS = "defalias", min 2;
    fn f_defalias(it, symbol, definition, docstring) -> EvalResult {
        it.defalias(symbol, definition, docstring)
    }
}
crate::defsubr! {
    S_SETPLIST = "setplist", min 2;
    fn f_setplist(it, symbol, newplist) -> EvalResult {
        it.check_symbol(symbol)?;
        it.heap.symbol_mut(symbol).plist = newplist;
        Ok(newplist)
    }
}
crate::defsubr! {
    S_SUBR_ARITY = "subr-arity", min 1;
    fn f_subr_arity(it, arg0) -> EvalResult {
        let Some(subr) = it.heap.subr(arg0).copied() else {
            return Err(it.wrong_type_argument(Qsubrp, arg0));
        };
        Ok(it.subr_arity_of(subr))
    }
}
crate::defsubr! {
    S_SUBR_NAME = "subr-name", min 1;
    fn f_subr_name(it, arg0) -> EvalResult {
        let Some(subr) = it.heap.subr(arg0).copied() else {
            return Err(it.wrong_type_argument(Qsubrp, arg0));
        };
        Ok(it.heap.make_string(subr.name))
    }
}
crate::defsubr! {
    S_NATIVE_COMP_FUNCTION_P = "native-comp-function-p", min 1;
    fn f_native_comp_function_p(_it, _object) -> EvalResult {
        Ok(Qnil)
    }
}
crate::defsubr! {
    S_SUBR_NATIVE_LAMBDA_LIST = "subr-native-lambda-list", min 1;
    fn f_subr_native_lambda_list(it, subr) -> EvalResult {
        if it.heap.subr(subr).is_none() {
            return Err(it.wrong_type_argument(Qsubrp, subr));
        }
        Ok(Qt)
    }
}
crate::defsubr! {
    S_SUBR_TYPE = "subr-type", min 1;
    fn f_subr_type(it, subr) -> EvalResult {
        if it.heap.subr(subr).is_none() {
            return Err(it.wrong_type_argument(Qsubrp, subr));
        }
        Ok(Qnil)
    }
}

crate::defsubr! {
    /// C: `Finteractive_form`.
    S_INTERACTIVE_FORM = "interactive-form", min 1;
    fn f_interactive_form(it, cmd) -> EvalResult {
        let fun = it.indirect_function(cmd);
        if fun.is_nil() {
            return Ok(Qnil);
        }
        // Use an `interactive-form' property if present, analogous to the
        // function-documentation property.
        let mut fun = cmd;
        while fun.is_symbol() {
            let tmp = it.fget(fun, Qinteractive_form)?;
            if !tmp.is_nil() {
                return Ok(tmp);
            }
            fun = it.heap.symbol(fun).function;
        }
        let mut genfun = false;
        if it.heap.subr(fun).is_some() {
            // No ported primitive has an interactive spec.
        } else if it.heap.is_closure(fun) {
            let size = it.heap.pvsize(fun).unwrap_or(0);
            if size > crate::eval::CLOSURE_INTERACTIVE {
                let form = it.heap.vector_ref(fun, crate::eval::CLOSURE_INTERACTIVE);
                // The vector form is the new form, where the first element is
                // the interactive spec, and the second is the command modes.
                let spec = if it.heap.is_plain_vector(form) {
                    it.heap.vector_ref(form, 0)
                } else {
                    form
                };
                return Ok(it.heap.list(&[Qinteractive, spec]));
            } else if size > crate::eval::CLOSURE_DOC_STRING {
                let doc = it.heap.vector_ref(fun, crate::eval::CLOSURE_DOC_STRING);
                genfun = !(doc.is_nil() || it.valid_docstring_p(doc));
            }
        } else if fun.is_cons() && it.heap.car(fun) == Qautoload {
            let loaded = it.autoload_do_load(fun, cmd, Qnil)?;
            return f_interactive_form(it, &[loaded]);
        } else if fun.is_cons() {
            let funcar = it.heap.car(fun);
            if funcar == Qlambda {
                let form = it.fcdr(it.heap.cdr(fun))?;
                let spec = it.fassq(Qinteractive, form)?;
                let specd = it.fcdr(spec)?;
                if it.fcdr(specd)?.is_nil() {
                    return Ok(spec);
                } else {
                    let s = it.fcar(specd)?;
                    return Ok(it.heap.list(&[Qinteractive, s]));
                }
            }
        }
        if genfun && !it.heap.symbol(Qoclosure_interactive_form).function.is_nil() {
            return it.call1(Qoclosure_interactive_form, fun);
        }
        Ok(Qnil)
    }
}

crate::defsubr! {
    /// C: `Fcommand_modes`.
    S_COMMAND_MODES = "command-modes", min 1;
    fn f_command_modes(it, command) -> EvalResult {
        let fun = it.indirect_function(command);
        if fun.is_nil() {
            return Ok(Qnil);
        }
        let mut fun = command;
        while fun.is_symbol() {
            let modes = it.fget(fun, Qcommand_modes)?;
            if !modes.is_nil() {
                return Ok(modes);
            }
            fun = it.heap.symbol(fun).function;
        }
        if it.heap.subr(fun).is_some() {
            return Ok(Qnil);
        } else if it.heap.is_closure(fun) {
            if it.heap.pvsize(fun).unwrap_or(0) <= crate::eval::CLOSURE_INTERACTIVE {
                return Ok(Qnil);
            }
            let form = it.heap.vector_ref(fun, crate::eval::CLOSURE_INTERACTIVE);
            return Ok(if it.heap.is_plain_vector(form) {
                it.heap.vector_ref(form, 1)
            } else {
                Qnil
            });
        } else if fun.is_cons() && it.heap.car(fun) == Qautoload {
            let modes = it.fnth(3, fun)?;
            return Ok(if modes.is_cons() { modes } else { Qnil });
        } else if fun.is_cons() && it.heap.car(fun) == Qlambda {
            let form = it.fcdr(it.heap.cdr(fun))?;
            let spec = it.fassq(Qinteractive, form)?;
            let d = it.fcdr(spec)?;
            return it.fcdr(d);
        }
        Ok(Qnil)
    }
}

crate::defsubr! {
    S_INDIRECT_VARIABLE = "indirect-variable", min 1;
    fn f_indirect_variable(it, object) -> EvalResult {
        Ok(it.indirect_variable(object))
    }
}
crate::defsubr! {
    S_SYMBOL_VALUE = "symbol-value", min 1;
    fn f_symbol_value(it, symbol) -> EvalResult {
        it.symbol_value(symbol)
    }
}
crate::defsubr! {
    S_SET = "set", min 2;
    fn f_set(it, symbol, newval) -> EvalResult {
        it.set(symbol, newval)
    }
}
crate::defsubr! {
    S_ADD_VARIABLE_WATCHER = "add-variable-watcher", min 2;
    fn f_add_variable_watcher(it, arg0, watch_function) -> EvalResult {
        let symbol = it.indirect_variable(arg0);
        it.check_symbol(symbol)?;
        it.set_symbol_trapped_write(symbol, TrappedWrite::Trapped)?;
        // C: map_obarray (Vobarray, harmonize_variable_watchers, symbol) —
        // propagate the trap to every alias of SYMBOL.
        let oa = it.heap.initial_obarray();
        for s in it.heap.obarray_symbols(oa) {
            if s != symbol && it.indirect_variable(s) == symbol {
                it.set_symbol_trapped_write(s, TrappedWrite::Trapped)?;
            }
        }
        let watchers = it.fget(symbol, Qwatchers)?;
        if it.fmember(watch_function, watchers)?.is_nil() {
            let new = it.heap.cons(watch_function, watchers);
            it.fput(symbol, Qwatchers, new)?;
        }
        Ok(Qnil)
    }
}
crate::defsubr! {
    S_REMOVE_VARIABLE_WATCHER = "remove-variable-watcher", min 2;
    fn f_remove_variable_watcher(it, arg0, watch_function) -> EvalResult {
        let symbol = it.indirect_variable(arg0);
        let watchers = it.fget(symbol, Qwatchers)?;
        let watchers = it.fdelete(watch_function, watchers)?;
        if watchers.is_nil() {
            it.set_symbol_trapped_write(symbol, TrappedWrite::Untrapped)?;
            let oa = it.heap.initial_obarray();
            for s in it.heap.obarray_symbols(oa) {
                if s != symbol && it.indirect_variable(s) == symbol {
                    it.set_symbol_trapped_write(s, TrappedWrite::Untrapped)?;
                }
            }
        }
        it.fput(symbol, Qwatchers, watchers)?;
        Ok(Qnil)
    }
}
crate::defsubr! {
    S_GET_VARIABLE_WATCHERS = "get-variable-watchers", min 1;
    fn f_get_variable_watchers(it, symbol) -> EvalResult {
        if symbol.is_symbol() && it.heap.symbol(symbol).trapped_write == TrappedWrite::Trapped {
            let s = it.indirect_variable(symbol);
            it.fget(s, Qwatchers)
        } else {
            Ok(Qnil)
        }
    }
}
crate::defsubr! {
    S_DEFAULT_BOUNDP = "default-boundp", min 1;
    fn f_default_boundp(it, symbol) -> EvalResult {
        it.default_boundp(symbol)
    }
}
crate::defsubr! {
    S_DEFAULT_VALUE = "default-value", min 1;
    fn f_default_value(it, symbol) -> EvalResult {
        it.default_value(symbol)
    }
}
crate::defsubr! {
    S_SET_DEFAULT = "set-default", min 2;
    fn f_set_default(it, symbol, value) -> EvalResult {
        it.set_default(symbol, value)
    }
}
crate::defsubr! {
    /// C: `Fvariable_binding_locus`.
    S_VARIABLE_BINDING_LOCUS = "variable-binding-locus", min 1;
    fn f_variable_binding_locus(it, variable) -> EvalResult {
        it.check_symbol(variable)?;
        // Make sure the current binding is actually swapped in.
        it.find_symbol_value(variable)?;
        let mut sym = variable;
        loop {
            match it.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => return Ok(Qnil),
                Redirect::Forwarded(fwd) => {
                    if !matches!(fwd, Fwd::BufferObj { .. }) {
                        return Ok(Qnil);
                    }
                    return Ok(if it.local_variable_p(variable, Qnil)? {
                        it.current_buffer
                    } else {
                        Qnil
                    });
                }
                Redirect::Localized(idx) => {
                    // For a local variable, record both the symbol and which
                    // buffer's or frame's value we are saving.
                    if it.local_variable_p(variable, Qnil)? {
                        return Ok(it.current_buffer);
                    }
                    let blv = *it.heap.blv(idx);
                    return Ok(blv.where_.filter(|_| blv.found).unwrap_or(Qnil));
                }
            }
        }
    }
}

crate::defsubr! {
    /// C: `Fmake_variable_buffer_local`.
    S_MAKE_VARIABLE_BUFFER_LOCAL = "make-variable-buffer-local", min 1;
    fn f_make_variable_buffer_local(it, variable) -> EvalResult {
        it.make_variable_buffer_local(variable)
    }
}

crate::defsubr! {
    /// C: `Fmake_local_variable`.
    S_MAKE_LOCAL_VARIABLE = "make-local-variable", min 1;
    fn f_make_local_variable(it, variable) -> EvalResult {
        it.check_symbol(variable)?;
        let mut sym = variable;
        let mut blv: Option<BlvIdx> = None;
        let mut forwarded: Option<Fwd> = None;
        let mut value = Qnil;
        loop {
            match it.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => {
                    value = it.heap.symbol(sym).value;
                    break;
                }
                Redirect::Localized(idx) => {
                    blv = Some(idx);
                    break;
                }
                Redirect::Forwarded(fwd) => {
                    forwarded = Some(fwd);
                    break;
                }
            }
        }
        if it.heap.symbol(sym).trapped_write == TrappedWrite::NoWrite {
            return Err(it.xsignal1(Qsetting_constant, variable));
        }
        let idx = match blv {
            Some(idx) => idx,
            None => {
                if let Some(Fwd::BufferObj { slot, .. }) = forwarded {
                    let cb = it.current_buffer;
                    if slot.local_flag() > 0 {
                        // If idx < 0, it's always buffer local, like `mode-name`.
                        it.set_per_buffer_value_p(cb, slot, true);
                    }
                    return Ok(variable);
                }
                let init = match forwarded {
                    Some(_) => it.heap.simple_fwd_value(sym),
                    None => value,
                };
                let idx = it.heap.make_blv(sym, forwarded, init);
                it.heap.symbol_mut(sym).redirect = Redirect::Localized(idx);
                idx
            }
        };
        // Make sure this buffer has its own value of symbol.
        let variable = sym; // Update in case of aliasing.
        let cb = it.current_buffer;
        let alist = it
            .heap
            .buffer(cb)
            .map(|b| b.bvar(BufferSlot::LocalVarAlist))
            .unwrap_or(Qnil);
        let tem = it.assq_no_quit(variable, alist);
        if tem.is_nil() {
            if it.let_shadows_buffer_binding_p(sym) {
                let fmt = it
                    .heap
                    .make_string("Making %s buffer-local while locally let-bound!");
                let name = it.heap.symbol(variable).name;
                let message = it.heap.intern("message");
                it.call2(message, fmt, name)?;
            }
            let blv = *it.heap.blv(idx);
            if blv.where_ == Some(cb) {
                // Make sure the current value is permanently recorded, if it's
                // the default value.
                it.heap.swap_in_global_binding(sym);
            }
            let dv = it.heap.cdr(it.heap.blv(idx).defcell);
            let cell = it.heap.cons(variable, dv);
            let new_alist = it.heap.cons(cell, alist);
            if let Some(b) = it.heap.buffer_mut(cb) {
                b.set_bvar(BufferSlot::LocalVarAlist, new_alist);
            }
            // If the symbol forwards into a C variable, then load the binding
            // for this buffer now, to preserve the invariant that forwarded
            // variables must always hold the value corresponding to the current
            // buffer (they are swapped eagerly). See bug#34318.
            if it.heap.blv(idx).fwd.is_some() {
                it.swap_in_symval_forwarding(sym, idx);
            }
        }
        Ok(variable)
    }
}

crate::defsubr! {
    /// C: `Fkill_local_variable`.
    S_KILL_LOCAL_VARIABLE = "kill-local-variable", min 1;
    fn f_kill_local_variable(it, variable) -> EvalResult {
        it.check_symbol(variable)?;
        let mut sym = variable;
        let idx = loop {
            match it.heap.symbol(sym).redirect {
                Redirect::VarAlias(alias) => sym = alias,
                Redirect::PlainVal => return Ok(variable),
                Redirect::Forwarded(fwd) => {
                    if let Fwd::BufferObj { slot, .. } = fwd
                        && slot.local_flag() > 0
                    {
                        let cb = it.current_buffer;
                        it.set_per_buffer_value_p(cb, slot, false);
                        let defaults = it.heap.buffer_defaults();
                        let dv = it.per_buffer_value(defaults, slot);
                        it.set_per_buffer_value(cb, slot, dv);
                    }
                    return Ok(variable);
                }
                Redirect::Localized(idx) => break idx,
            }
        };
        if it.heap.symbol(sym).trapped_write == TrappedWrite::Trapped {
            let cb = it.current_buffer;
            it.notify_variable_watchers(variable, Qnil, Qmakunbound, cb)?;
        }
        // Get rid of this buffer's alist element, if any.
        let variable = sym; // Propagate variable indirection.
        let cb = it.current_buffer;
        let alist = it
            .heap
            .buffer(cb)
            .map(|b| b.bvar(BufferSlot::LocalVarAlist))
            .unwrap_or(Qnil);
        let tem = it.assq_no_quit(variable, alist);
        if !tem.is_nil() {
            let new_alist = it.fdelq(tem, alist)?;
            if let Some(b) = it.heap.buffer_mut(cb) {
                b.set_bvar(BufferSlot::LocalVarAlist, new_alist);
            }
        }
        // If the symbol is set up with the current buffer's binding loaded,
        // recompute its value. We have to do it now, or else forwarded objects
        // won't work right.
        if it.heap.blv(idx).where_ == Some(cb) {
            it.heap.swap_in_global_binding(sym);
        }
        Ok(variable)
    }
}
crate::defsubr! {
    S_INDIRECT_FUNCTION = "indirect-function", min 1;
    fn f_indirect_function(it, object, _noerror) -> EvalResult {
        Ok(it.indirect_function(object))
    }
}
crate::defsubr! {
    S_AREF = "aref", min 2;
    fn f_aref(it, array, idx) -> EvalResult {
        it.faref(array, idx)
    }
}
crate::defsubr! {
    S_ASET = "aset", min 3;
    fn f_aset(it, array, idx, newelt) -> EvalResult {
        it.faset(array, idx, newelt)
    }
}

crate::defsubr! {
    S_EQLSIGN = "=", min 1;
    fn f_eqlsign(it, &rest a) -> EvalResult {
        it.arithcompare_driver(a, ArithComparison::Equal)
    }
}
crate::defsubr! {
    S_LSS = "<", min 1;
    fn f_lss(it, &rest a) -> EvalResult {
        it.arithcompare_driver(a, ArithComparison::Less)
    }
}
crate::defsubr! {
    S_GTR = ">", min 1;
    fn f_gtr(it, &rest a) -> EvalResult {
        it.arithcompare_driver(a, ArithComparison::Grtr)
    }
}
crate::defsubr! {
    S_LEQ = "<=", min 1;
    fn f_leq(it, &rest a) -> EvalResult {
        it.arithcompare_driver(a, ArithComparison::LessOrEqual)
    }
}
crate::defsubr! {
    S_GEQ = ">=", min 1;
    fn f_geq(it, &rest a) -> EvalResult {
        it.arithcompare_driver(a, ArithComparison::GrtrOrEqual)
    }
}
crate::defsubr! {
    S_NEQ = "/=", min 2;
    fn f_neq(it, num1, num2) -> EvalResult {
        it.arithcompare(num1, num2, ArithComparison::NotEqual)
    }
}
crate::defsubr! {
    S_NUMBER_TO_STRING = "number-to-string", min 1;
    fn f_number_to_string(it, number) -> EvalResult {
        it.number_to_string(number)
    }
}
crate::defsubr! {
    /// C: `Fstring_to_number`.
    S_STRING_TO_NUMBER = "string-to-number", min 1;
    fn f_string_to_number(it, string, base) -> EvalResult {
        it.check_string(string)?;
        let b = if base.is_nil() {
            10
        } else {
            let b = it.check_fixnum(base)?;
            if !(2..=16).contains(&b) {
                return Err(it.xsignal1(Qargs_out_of_range, base));
            }
            b as u32
        };
        let bytes = it.heap.string(string).bytes().to_vec();
        let mut p = 0;
        while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
            p += 1;
        }
        match reader::string_to_number(&mut it.heap, &bytes[p..], b) {
            Ok((Some(v), _)) => Ok(v),
            Ok((None, _)) => Ok(LispObject::from_fixnum(0)),
            Err(e) => Err(it.read_error_to_unwind(e)),
        }
    }
}

crate::defsubr! {
    S_PLUS = "+", min 0;
    fn f_plus(it, &rest a) -> EvalResult {
        if a.is_empty() {
            return Ok(LispObject::from_fixnum(0));
        }
        let x = it.check_number_coerce_marker(a[0])?;
        if a.len() == 1 {
            Ok(x)
        } else {
            it.arith_driver(ArithOp::Add, a, x)
        }
    }
}
crate::defsubr! {
    S_MINUS = "-", min 0;
    fn f_minus(it, &rest a) -> EvalResult {
        if a.is_empty() {
            return Ok(LispObject::from_fixnum(0));
        }
        let x = it.check_number_coerce_marker(a[0])?;
        if a.len() == 1 {
            if let Some(n) = x.as_fixnum() {
                return it.make_int(-(n as i128));
            }
            if x.is_float() {
                let f = it.heap.float_value(x);
                return Ok(it.heap.make_float(-f));
            }
            let b = it.integer_value(x);
            return it.make_integer(-b);
        }
        it.arith_driver(ArithOp::Sub, a, x)
    }
}
crate::defsubr! {
    S_TIMES = "*", min 0;
    fn f_times(it, &rest a) -> EvalResult {
        if a.is_empty() {
            return Ok(LispObject::from_fixnum(1));
        }
        let x = it.check_number_coerce_marker(a[0])?;
        if a.len() == 1 {
            Ok(x)
        } else {
            it.arith_driver(ArithOp::Mult, a, x)
        }
    }
}
crate::defsubr! {
    S_QUO = "/", min 1;
    fn f_quo(it, &rest a) -> EvalResult {
        let x = it.check_number_coerce_marker(a[0])?;
        if a.len() == 1 {
            if let Some(n) = x.as_fixnum() {
                if n == 0 {
                    return Err(it.xsignal0(Qarith_error));
                }
                return Ok(LispObject::from_fixnum(1 / n));
            }
            if x.is_float() {
                let f = it.heap.float_value(x);
                return Ok(it.heap.make_float(1.0 / f));
            }
            // Dividing 1 by any bignum yields 0.
            return Ok(LispObject::from_fixnum(0));
        }
        // Do all computation in floating-point if any arg is a float.
        for &arg in &a[2..] {
            if arg.is_float() {
                let f = it.xfloatint(x);
                return it.floatop_arith_driver(ArithOp::Div, a, 0, 0.0, f);
            }
        }
        it.arith_driver(ArithOp::Div, a, x)
    }
}
crate::defsubr! {
    S_REM = "%", min 2;
    fn f_rem(it, arg0, arg1) -> EvalResult {
        let x = it.check_integer_coerce_marker(arg0)?;
        let y = it.check_integer_coerce_marker(arg1)?;
        it.integer_remainder(x, y, false)
    }
}
crate::defsubr! {
    S_MOD = "mod", min 2;
    fn f_mod(it, arg0, arg1) -> EvalResult {
        let x = it.check_number_coerce_marker(arg0)?;
        let y = it.check_number_coerce_marker(arg1)?;
        if x.is_float() || y.is_float() {
            return it.fmod_float(x, y);
        }
        it.integer_remainder(x, y, true)
    }
}
crate::defsubr! {
    S_MAX = "max", min 1;
    fn f_max(it, &rest a) -> EvalResult {
        it.minmax_driver(a, ArithComparison::Grtr)
    }
}
crate::defsubr! {
    S_MIN = "min", min 1;
    fn f_min(it, &rest a) -> EvalResult {
        it.minmax_driver(a, ArithComparison::Less)
    }
}
crate::defsubr! {
    S_LOGAND = "logand", min 0;
    fn f_logand(it, &rest a) -> EvalResult {
        if a.is_empty() {
            return Ok(LispObject::from_fixnum(-1));
        }
        let x = it.check_integer_coerce_marker(a[0])?;
        if a.len() == 1 {
            Ok(x)
        } else {
            it.arith_driver(ArithOp::Logand, a, x)
        }
    }
}
crate::defsubr! {
    S_LOGIOR = "logior", min 0;
    fn f_logior(it, &rest a) -> EvalResult {
        if a.is_empty() {
            return Ok(LispObject::from_fixnum(0));
        }
        let x = it.check_integer_coerce_marker(a[0])?;
        if a.len() == 1 {
            Ok(x)
        } else {
            it.arith_driver(ArithOp::Logior, a, x)
        }
    }
}
crate::defsubr! {
    S_LOGXOR = "logxor", min 0;
    fn f_logxor(it, &rest a) -> EvalResult {
        if a.is_empty() {
            return Ok(LispObject::from_fixnum(0));
        }
        let x = it.check_integer_coerce_marker(a[0])?;
        if a.len() == 1 {
            Ok(x)
        } else {
            it.arith_driver(ArithOp::Logxor, a, x)
        }
    }
}
crate::defsubr! {
    /// C: `Flogcount`.
    S_LOGCOUNT = "logcount", min 1;
    fn f_logcount(it, value) -> EvalResult {
        it.check_integer(value)?;
        if let Some(n) = value.as_fixnum() {
            let v: u64 = if n < 0 { (-1 - n) as u64 } else { n as u64 };
            return Ok(LispObject::from_fixnum(v.count_ones() as i64));
        }
        let b = it.integer_value(value);
        // C: popcount of the complement for negatives.
        let nonneg = if b.is_negative() { !b } else { b };
        Ok(LispObject::from_fixnum(
            nonneg.magnitude().count_ones() as i64
        ))
    }
}
crate::defsubr! {
    /// C: `Fash`.
    S_ASH = "ash", min 2;
    fn f_ash(it, value, count) -> EvalResult {
        it.check_integer(value)?;
        it.check_integer(count)?;
        let Some(c) = count.as_fixnum() else {
            // A bignum COUNT.
            if value == LispObject::from_fixnum(0) {
                return Ok(value);
            }
            if it.integer_value(count).is_negative() {
                let neg = if let Some(v) = value.as_fixnum() {
                    v < 0
                } else {
                    it.integer_value(value).is_negative()
                };
                return Ok(LispObject::from_fixnum(if neg { -1 } else { 0 }));
            }
            return Err(it.overflow_error());
        };
        if c <= 0 {
            if c == 0 {
                return Ok(value);
            }
            if let Some(v) = value.as_fixnum() {
                let shift = -c;
                let result = if shift < 64 {
                    v >> shift
                } else if v < 0 {
                    -1
                } else {
                    0
                };
                return Ok(LispObject::from_fixnum(result));
            }
        }
        let zval = it.integer_value(value);
        if c < 0 {
            // mpz_fdiv_q_2exp: arithmetic (floor) shift.
            let shift = (-c) as u64;
            if shift > u32::MAX as u64 {
                return Ok(LispObject::from_fixnum(if zval.is_negative() {
                    -1
                } else {
                    0
                }));
            }
            return it.make_integer(zval >> (shift as usize));
        }
        // C: emacs_mpz_mul_2exp, then make_integer_mpz's integer-width
        // check. The result has exactly bits(VALUE) + COUNT bits (0 stays
        // 0), so the rejection is decided without computing it.
        if zval.is_zero() {
            return Ok(LispObject::from_fixnum(0));
        }
        let width = it.var_int(Qinteger_width).max(128) as u64;
        if zval.bits() + c as u64 > width {
            return Err(it.overflow_error());
        }
        it.make_integer(zval << (c as usize))
    }
}
crate::defsubr! {
    S_ADD1 = "1+", min 1;
    fn f_add1(it, number) -> EvalResult {
        let n = it.check_number_coerce_marker(number)?;
        if let Some(i) = n.as_fixnum() {
            return it.make_int(i as i128 + 1);
        }
        if n.is_float() {
            let f = it.heap.float_value(n);
            return Ok(it.heap.make_float(1.0 + f));
        }
        let b = it.integer_value(n) + 1;
        it.make_integer(b)
    }
}
crate::defsubr! {
    S_SUB1 = "1-", min 1;
    fn f_sub1(it, number) -> EvalResult {
        let n = it.check_number_coerce_marker(number)?;
        if let Some(i) = n.as_fixnum() {
            return it.make_int(i as i128 - 1);
        }
        if n.is_float() {
            let f = it.heap.float_value(n);
            return Ok(it.heap.make_float(-1.0 + f));
        }
        let b = it.integer_value(n) - 1;
        it.make_integer(b)
    }
}
crate::defsubr! {
    S_LOGNOT = "lognot", min 1;
    fn f_lognot(it, number) -> EvalResult {
        it.check_integer(number)?;
        if let Some(n) = number.as_fixnum() {
            return Ok(LispObject::from_fixnum(!n));
        }
        let b = !it.integer_value(number);
        it.make_integer(b)
    }
}
crate::defsubr! {
    /// C: `Fbyteorder` — 108 (`l`) on every supported target.
    S_BYTEORDER = "byteorder", min 0;
    fn f_byteorder(_it) -> EvalResult {
        Ok(LispObject::from_fixnum(108))
    }
}

crate::defsubr! {
    /// C: `Fstring`, src/character.c — a string of the argument characters;
    /// unibyte when all are ASCII (`make_string_from_bytes` semantics).
    S_STRING = "string", min 0;
    fn f_string(it, &rest a) -> EvalResult {
        let mut bytes = Vec::with_capacity(a.len());
        for &c in a {
            let c = it.check_character(c)?;
            char_string(c, &mut bytes);
        }
        if bytes.len() == a.len() {
            return Ok(it.heap.make_unibyte_string(&bytes));
        }
        Ok(it.heap.make_multibyte_string(bytes, a.len()))
    }
}

crate::defsubr! {
    /// C: `Funibyte_string`, src/character.c.
    S_UNIBYTE_STRING = "unibyte-string", min 0;
    fn f_unibyte_string(it, &rest a) -> EvalResult {
        let mut bytes = Vec::with_capacity(a.len());
        for &b in a {
            // C: CHECK_RANGED_INTEGER (args[i], 0, 255).
            match b.as_fixnum() {
                Some(n) if (0..=255).contains(&n) => bytes.push(n as u8),
                _ => {
                    let lo = LispObject::from_fixnum(0);
                    let hi = LispObject::from_fixnum(255);
                    return Err(it.args_out_of_range_3(b, lo, hi));
                }
            }
        }
        Ok(it.heap.make_unibyte_string(&bytes))
    }
}

crate::defsubr! {
    /// C: `Fmax_char`, src/character.c.
    S_MAX_CHAR = "max-char", min 0;
    fn f_max_char(_it, unicode) -> EvalResult {
        Ok(LispObject::from_fixnum(if unicode.is_nil() {
            MAX_CHAR as i64
        } else {
            lisp_core::character::MAX_UNICODE_CHAR as i64
        }))
    }
}

/// C: `syms_of_data` (minus the error hierarchy, see `errors.rs`).
pub fn syms_of_data(it: &mut Interp) {
    it.register_subrs(&[
        S_INDIRECT_VARIABLE,
        S_INTERACTIVE_FORM,
        S_COMMAND_MODES,
        S_EQ,
        S_NULL,
        S_TYPE_OF,
        S_CL_TYPE_OF,
        S_LISTP,
        S_NLISTP,
        S_CONSP,
        S_ATOM,
        S_INTEGERP,
        S_INTEGER_OR_MARKER_P,
        S_NUMBERP,
        S_NUMBER_OR_MARKER_P,
        S_FLOATP,
        S_NATNUMP,
        S_BARE_SYMBOL_P,
        S_SYMBOL_WITH_POS_P,
        S_SYMBOLP,
        S_KEYWORDP,
        S_STRINGP,
        S_MULTIBYTE_STRING_P,
        S_VECTORP,
        S_RECORDP,
        S_CHAR_TABLE_P,
        S_VECTOR_OR_CHAR_TABLE_P,
        S_ARRAYP,
        S_SEQUENCEP,
        S_BUFFERP,
        S_MARKERP,
        S_SUBRP,
        S_BYTE_CODE_FUNCTION_P,
        S_INTERPRETED_FUNCTION_P,
        S_CLOSUREP,
        S_MODULE_FUNCTION_P,
        S_CHAR_OR_STRING_P,
    ]);
    // C: src/character.c, needed by CHECK_CHARACTER users here.
    it.register_subrs(&[
        S_CHARACTERP,
        S_MAX_CHAR,
        S_STRING,
        S_UNIBYTE_STRING,
        S_THREADP,
        S_MUTEXP,
        S_CONDITION_VARIABLE_P,
        S_CAR,
        S_CDR,
        S_CAR_SAFE,
        S_CDR_SAFE,
        S_SETCAR,
        S_SETCDR,
        S_SYMBOL_FUNCTION,
        S_INDIRECT_FUNCTION,
        S_SYMBOL_PLIST,
        S_SYMBOL_NAME,
        S_BARE_SYMBOL,
        S_REMOVE_POS_FROM_SYMBOL,
        S_MAKUNBOUND,
        S_MAKE_VARIABLE_BUFFER_LOCAL,
        S_MAKE_LOCAL_VARIABLE,
        S_KILL_LOCAL_VARIABLE,
        S_FMAKUNBOUND,
        S_BOUNDP,
        S_FBOUNDP,
        S_FSET,
        S_DEFALIAS,
        S_SETPLIST,
        S_SYMBOL_VALUE,
        S_SET,
        S_DEFAULT_BOUNDP,
        S_DEFAULT_VALUE,
        S_SET_DEFAULT,
        S_LOCAL_VARIABLE_P,
        S_LOCAL_VARIABLE_IF_SET_P,
        S_BUFFER_LOCAL_VALUE,
        S_BUFFER_LOCAL_VARIABLES,
        S_VARIABLE_BINDING_LOCUS,
        S_AREF,
        S_ASET,
        S_NUMBER_TO_STRING,
        S_STRING_TO_NUMBER,
        S_EQLSIGN,
        S_LSS,
        S_GTR,
        S_LEQ,
        S_GEQ,
        S_NEQ,
        S_PLUS,
        S_MINUS,
        S_TIMES,
        S_QUO,
        S_REM,
        S_MOD,
        S_MAX,
        S_MIN,
        S_LOGAND,
        S_LOGIOR,
        S_LOGXOR,
        S_LOGCOUNT,
        S_ASH,
        S_ADD1,
        S_SUB1,
        S_LOGNOT,
        S_BYTEORDER,
        S_SUBR_ARITY,
        S_SUBR_NAME,
        S_NATIVE_COMP_FUNCTION_P,
        S_SUBR_NATIVE_LAMBDA_LIST,
        S_SUBR_TYPE,
    ]);

    // most-positive-fixnum / most-negative-fixnum: constants.
    it.defvar_lisp(
        Qmost_positive_fixnum,
        LispObject::from_fixnum(MOST_POSITIVE_FIXNUM),
    );
    it.heap.symbol_mut(Qmost_positive_fixnum).trapped_write = TrappedWrite::NoWrite;
    it.defvar_lisp(
        Qmost_negative_fixnum,
        LispObject::from_fixnum(MOST_NEGATIVE_FIXNUM),
    );
    it.heap.symbol_mut(Qmost_negative_fixnum).trapped_write = TrappedWrite::NoWrite;
    it.defvar_bool(Qsymbols_with_pos_enabled, false);
    // C: init_bignum — integer_width = 1 << 16 (DEFVAR_INT in alloc.c).
    it.defvar_int(Qinteger_width, 1 << 16);

    it.register_subrs(&[
        S_ADD_VARIABLE_WATCHER,
        S_REMOVE_VARIABLE_WATCHER,
        S_GET_VARIABLE_WATCHERS,
    ]);
}
