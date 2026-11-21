//! C: src/data.c — type predicates, cons and symbol cells, getting and
//! setting symbol values (with aliases, constants, forwarding and
//! watchers), arrays, and arithmetic.
//!
//! Integer arithmetic is fixnum-only in this slice: where C promotes to
//! a bignum (`bignum_arith_driver`), this signals `overflow-error` for
//! now. Bignums are the next arithmetic slice (see PROGRESS.md).
//! Bool-vectors, char-tables, markers and buffers are later phases'
//! types; the predicates for them return nil and the operations on them
//! are not defined.

use lisp_core::character::{MAX_CHAR, char_string, string_char_and_length};
use lisp_core::*;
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

    /// C: `NUMBERP` (fixnum, bignum, float) — bignums pending.
    pub fn numberp(&self, x: LispObject) -> bool {
        x.is_fixnum() || x.is_float()
    }

    /// C: `INTEGERP` — fixnum or bignum (bignums pending).
    pub fn integerp(&self, x: LispObject) -> bool {
        x.is_fixnum()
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
                // Forwarded variables keep their value in the cell too
                // (do_symval_forwarding reads the C global, which we
                // store there directly).
                Redirect::PlainVal | Redirect::Forwarded(_) | Redirect::Localized => {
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
                // In set_internal, we un-forward vars when their value is
                // set to Qunbound.
                Redirect::Localized | Redirect::Forwarded(_) => return Ok(Qt),
            }
        }
    }

    /// C: `Fset`.
    pub fn set(&mut self, symbol: LispObject, newval: LispObject) -> EvalResult {
        self.set_internal(symbol, newval, Qnil, Bind::Set)?;
        Ok(newval)
    }

    /// C: `store_symval_forwarding` for the forwarding kinds we model.
    fn store_symval_forwarding(
        &mut self,
        sym: LispObject,
        fwd: Fwd,
        newval: LispObject,
    ) -> Result<(), Unwind> {
        let stored = match fwd {
            Fwd::Int => {
                if !self.integerp(newval) {
                    return Err(self.wrong_type_argument(Qintegerp, newval));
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
                Redirect::Localized => {
                    unreachable!("buffer-local variables arrive with Phase 3")
                }
                Redirect::Forwarded(fwd) => {
                    if voide {
                        // If storing void (making the symbol void),
                        // forward only through buffer-local indicator,
                        // not through Lisp_Objfwd, etc.
                        let s = self.heap.symbol_mut(sym);
                        s.redirect = Redirect::PlainVal;
                        s.value = newval;
                        return Ok(());
                    }
                    return self.store_symval_forwarding(sym, fwd, newval);
                }
            }
        }
    }

    /// C: `default_value` — Qunbound if void.
    pub fn default_value_raw(&mut self, symbol: LispObject) -> EvalResult {
        // Without buffer-locals the default value is the value.
        self.find_symbol_value(symbol)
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
                Redirect::PlainVal | Redirect::Forwarded(_) => {
                    return self.set_internal(symbol, value, Qnil, bindflag);
                }
                Redirect::Localized => unreachable!("buffer-local variables arrive with Phase 3"),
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
        let count = self.specpdl_index();
        self.record_unwind_protect(restore_symbol_trapped_write, symbol);
        // Avoid recursion.
        self.heap.symbol_mut(symbol).trapped_write = TrappedWrite::Untrapped;
        let operation = if operation == Qset_default {
            Qset
        } else {
            operation
        };
        let r = (|| -> Result<(), Unwind> {
            let mut watchers = self.fget(symbol, Qwatchers)?;
            self.push_root(watchers);
            while watchers.is_cons() {
                let watcher = self.heap.car(watchers);
                let r = self.funcall(&[watcher, symbol, newval, operation, where_]);
                if let Err(u) = r {
                    self.pop_root();
                    return Err(u);
                }
                watchers = self.heap.cdr(watchers);
            }
            self.pop_root();
            Ok(())
        })();
        match r {
            Ok(()) => {
                self.unbind_to(count, Qnil)?;
                Ok(())
            }
            Err(u) => Err(self.unwind_unwind(count, u)),
        }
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
        match self.heap.pvsize(array) {
            Some(size) if self.heap.subr(array).is_none() && !self.heap.is_obarray(array) => {
                if idxval < 0 || idxval as usize >= size {
                    return Err(self.args_out_of_range(array, idx));
                }
                Ok(self.heap.vector_ref(array, idxval as usize))
            }
            _ => Err(self.wrong_type_argument(Qarrayp, array)),
        }
    }

    /// C: `ARRAYP` — vector, string, char-table or bool-vector.
    pub fn arrayp(&self, x: LispObject) -> bool {
        x.is_string() || self.heap.is_plain_vector(x)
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
    // Arithmetic. C: arith_driver and friends.
    // ----------------------------------------------------------------

    /// C: `check_number_coerce_marker` (markers arrive with Phase 3).
    pub fn check_number_coerce_marker(&mut self, x: LispObject) -> EvalResult {
        if self.numberp(x) {
            Ok(x)
        } else {
            Err(self.wrong_type_argument(Qnumber_or_marker_p, x))
        }
    }

    /// C: `check_integer_coerce_marker`.
    pub fn check_integer_coerce_marker(&mut self, x: LispObject) -> EvalResult {
        if self.integerp(x) {
            Ok(x)
        } else {
            Err(self.wrong_type_argument(Qinteger_or_marker_p, x))
        }
    }

    /// C: `XFLOATINT` — a number as f64.
    pub fn xfloatint(&self, x: LispObject) -> f64 {
        if x.is_float() {
            self.heap.float_value(x)
        } else {
            x.xfixnum() as f64
        }
    }

    /// C: `make_int` — a fixnum, or (pending bignums) `overflow-error`.
    pub fn make_int(&mut self, n: i128) -> EvalResult {
        if n >= MOST_NEGATIVE_FIXNUM as i128 && n <= MOST_POSITIVE_FIXNUM as i128 {
            Ok(LispObject::from_fixnum(n as i64))
        } else {
            // TODO(bignum slice): promote to a bignum like make_integer_mpz.
            Err(self.error_bignum_pending())
        }
    }

    fn error_bignum_pending(&mut self) -> Unwind {
        self.xsignal0(Qoverflow_error)
    }

    /// C: `arith_driver`, src/data.c (fixnum and float paths).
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
        if val.is_fixnum() {
            let mut accum: i128 = val.xfixnum() as i128;
            loop {
                argnum += 1;
                if argnum == nargs {
                    return self.make_int(accum);
                }
                val = self.check_number_coerce_marker(args[argnum])?;
                let Some(next) = val.as_fixnum() else { break };
                let next = next as i128;
                accum = match code {
                    ArithOp::Add => accum + next,
                    ArithOp::Sub => accum - next,
                    ArithOp::Mult => accum * next,
                    ArithOp::Div => {
                        if next == 0 {
                            return Err(self.xsignal0(Qarith_error));
                        }
                        accum / next
                    }
                    ArithOp::Logand => accum & next,
                    ArithOp::Logior => accum | next,
                    ArithOp::Logxor => accum ^ next,
                };
                // C exits the fixnum loop on intmax overflow and continues
                // with bignums; i128 cannot overflow from two fixnums, and
                // make_int reports the out-of-fixnum result.
                if accum < MOST_NEGATIVE_FIXNUM as i128 || accum > MOST_POSITIVE_FIXNUM as i128 {
                    // TODO(bignum slice): continue in bignum_arith_driver.
                    if val.is_float() {
                        break;
                    }
                    return Err(self.error_bignum_pending());
                }
            }
            // val is a float here.
            if !code.is_floating_point_op() {
                return Err(self.wrong_type_argument(Qinteger_or_marker_p, val));
            }
            let accum_f = accum as f64;
            return self.floatop_arith_driver(
                code,
                args,
                argnum,
                accum_f,
                self.heap.float_value(val),
            );
        }
        // val is a float: float_arith_driver.
        if !code.is_floating_point_op() {
            return Err(self.wrong_type_argument(Qinteger_or_marker_p, val));
        }
        let next = self.heap.float_value(val);
        self.floatop_arith_driver(code, args, 0, 0.0, next)
    }

    /// C: `floatop_arith_driver`.
    fn floatop_arith_driver(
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
            } else {
                // Compare a float to an integer by converting the integer
                // to a double, and breaking a tie with the integers.
                let f2 = num2.xfixnum() as f64;
                lt = f1 < f2;
                eq = f1 == f2;
                gt = f1 > f2;
                i1 = f2 as i64;
                i2 = num2.xfixnum();
            }
        } else if num2.is_float() {
            let f1 = num1.xfixnum() as f64;
            let f2 = self.heap.float_value(num2);
            lt = f1 < f2;
            eq = f1 == f2;
            gt = f1 > f2;
            i1 = num1.xfixnum();
            i2 = f1 as i64;
        } else {
            i1 = num1.xfixnum();
            i2 = num2.xfixnum();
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

    /// C: `integer_remainder` (fixnums).
    fn integer_remainder(&mut self, num: LispObject, den: LispObject, modulo: bool) -> EvalResult {
        let d = den.xfixnum();
        if d == 0 {
            return Err(self.xsignal0(Qarith_error));
        }
        let mut r = num.xfixnum().wrapping_rem(d);
        // If MODULO and the remainder has the wrong sign, fix it.
        if modulo && (if d < 0 { r > 0 } else { r < 0 }) {
            r += d;
        }
        Ok(LispObject::from_fixnum(r))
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
        if number.is_float() {
            let s = float_to_string(self.heap.float_value(number));
            return Ok(self.heap.make_unibyte_string(s.as_bytes()));
        }
        Err(self.wrong_type_argument(Qnumberp, number))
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

fn f_eq(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0] == a[1]))
}
fn f_null(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].is_nil()))
}
fn f_type_of(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.type_of(a[0]))
}
fn f_cl_type_of(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.cl_type_of(a[0]))
}
fn f_consp(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].is_cons()))
}
fn f_atom(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(!a[0].is_cons()))
}
fn f_listp(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].is_cons() || a[0].is_nil()))
}
fn f_nlistp(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(!(a[0].is_cons() || a[0].is_nil())))
}
fn f_symbolp(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].is_symbol()))
}
/// C: `Fbare_symbol_p` (symbols with position are not modeled: every
/// symbol is bare).
fn f_bare_symbol_p(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].is_symbol()))
}
fn f_symbol_with_pos_p(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_keywordp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.keywordp(a[0])))
}
fn f_vectorp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.heap.is_plain_vector(a[0])))
}
fn f_recordp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.heap.is_record(a[0])))
}
fn f_stringp(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].is_string()))
}
fn f_multibyte_string_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(
        a[0].is_string() && it.heap.string(a[0]).is_multibyte(),
    ))
}
fn f_char_table_p(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_vector_or_char_table_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.heap.is_plain_vector(a[0])))
}
fn f_bool_vector_p(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_arrayp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.arrayp(a[0])))
}
fn f_sequencep(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(
        a[0].is_cons() || a[0].is_nil() || it.arrayp(a[0]),
    ))
}
fn f_bufferp(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_markerp(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_subrp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.heap.subr(a[0]).is_some()))
}
fn f_closurep(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.heap.is_closure(a[0])))
}
fn f_byte_code_function_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(
        it.heap.is_closure(a[0])
            && it
                .heap
                .vector_ref(a[0], crate::eval::CLOSURE_CODE)
                .is_string(),
    ))
}
fn f_interpreted_function_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(
        it.heap.is_closure(a[0])
            && it
                .heap
                .vector_ref(a[0], crate::eval::CLOSURE_CODE)
                .is_cons(),
    ))
}
fn f_module_function_p(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_char_or_string_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.characterp(a[0]) || a[0].is_string()))
}
fn f_characterp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.characterp(a[0])))
}
fn f_integerp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.integerp(a[0])))
}
fn f_integer_or_marker_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.integerp(a[0])))
}
fn f_natnump(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].as_fixnum().is_some_and(|n| n >= 0)))
}
fn f_numberp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.numberp(a[0])))
}
fn f_number_or_marker_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.numberp(a[0])))
}
fn f_floatp(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(a[0].is_float()))
}
fn f_threadp(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_mutexp(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_condition_variable_p(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}

fn f_car(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fcar(a[0])
}
fn f_car_safe(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(if a[0].is_cons() {
        it.heap.car(a[0])
    } else {
        Qnil
    })
}
fn f_cdr(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fcdr(a[0])
}
fn f_cdr_safe(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(if a[0].is_cons() {
        it.heap.cdr(a[0])
    } else {
        Qnil
    })
}
fn f_setcar(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_cons(a[0])?;
    it.heap.set_car(a[0], a[1]);
    Ok(a[1])
}
fn f_setcdr(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_cons(a[0])?;
    it.heap.set_cdr(a[0], a[1]);
    Ok(a[1])
}

fn f_boundp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.boundp(a[0])
}
fn f_fboundp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    Ok(bool_to_lisp(!it.heap.symbol(a[0]).function.is_nil()))
}
fn f_makunbound(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    if it.symbol_constant_p(a[0]) {
        return Err(it.xsignal1(Qsetting_constant, a[0]));
    }
    it.set(a[0], Qunbound)?;
    Ok(a[0])
}
fn f_fmakunbound(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    if a[0].is_nil() || a[0] == Qt {
        return Err(it.xsignal1(Qsetting_constant, a[0]));
    }
    it.heap.symbol_mut(a[0]).function = Qnil;
    Ok(a[0])
}
fn f_symbol_function(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    Ok(it.heap.symbol(a[0]).function)
}
fn f_symbol_plist(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    Ok(it.heap.symbol(a[0]).plist)
}
fn f_symbol_name(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    Ok(it.heap.symbol(a[0]).name)
}
fn f_bare_symbol(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if a[0].is_symbol() {
        return Ok(a[0]);
    }
    let preds = it.heap.list(&[Qsymbolp, Qsymbol_with_pos_p]);
    Err(it.xsignal2(Qwrong_type_argument, preds, a[0]))
}
fn f_remove_pos_from_symbol(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(a[0])
}
fn f_fset(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fset(a[0], a[1])
}
fn f_defalias(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.defalias(a[0], a[1], a[2])
}
fn f_setplist(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    it.heap.symbol_mut(a[0]).plist = a[1];
    Ok(a[1])
}
fn f_subr_arity(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let Some(subr) = it.heap.subr(a[0]).copied() else {
        return Err(it.wrong_type_argument(Qsubrp, a[0]));
    };
    Ok(it.subr_arity_of(subr))
}
fn f_subr_name(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let Some(subr) = it.heap.subr(a[0]).copied() else {
        return Err(it.wrong_type_argument(Qsubrp, a[0]));
    };
    Ok(it.heap.make_string(subr.name))
}
fn f_native_comp_function_p(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(Qnil)
}
fn f_subr_native_lambda_list(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if it.heap.subr(a[0]).is_none() {
        return Err(it.wrong_type_argument(Qsubrp, a[0]));
    }
    Ok(Qt)
}
fn f_subr_type(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if it.heap.subr(a[0]).is_none() {
        return Err(it.wrong_type_argument(Qsubrp, a[0]));
    }
    Ok(Qnil)
}

/// C: `Finteractive_form`.
fn f_interactive_form(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let cmd = a[0];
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

/// C: `Fcommand_modes`.
fn f_command_modes(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let command = a[0];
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

fn f_indirect_variable(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.indirect_variable(a[0]))
}
fn f_symbol_value(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.symbol_value(a[0])
}
fn f_set(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.set(a[0], a[1])
}
fn f_add_variable_watcher(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let symbol = it.indirect_variable(a[0]);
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
    if it.fmember(a[1], watchers)?.is_nil() {
        let new = it.heap.cons(a[1], watchers);
        it.fput(symbol, Qwatchers, new)?;
    }
    Ok(Qnil)
}
fn f_remove_variable_watcher(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let symbol = it.indirect_variable(a[0]);
    let watchers = it.fget(symbol, Qwatchers)?;
    let watchers = it.fdelete(a[1], watchers)?;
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
fn f_get_variable_watchers(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if a[0].is_symbol() && it.heap.symbol(a[0]).trapped_write == TrappedWrite::Trapped {
        let s = it.indirect_variable(a[0]);
        it.fget(s, Qwatchers)
    } else {
        Ok(Qnil)
    }
}
fn f_default_boundp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.default_boundp(a[0])
}
fn f_default_value(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.default_value(a[0])
}
fn f_set_default(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.set_default(a[0], a[1])
}
/// C: `Flocal_variable_p` — no buffer-locals exist yet.
fn f_local_variable_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    Ok(Qnil)
}
fn f_local_variable_if_set_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    Ok(Qnil)
}
fn f_variable_binding_locus(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_symbol(a[0])?;
    Ok(Qnil)
}
fn f_indirect_function(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.indirect_function(a[0]))
}
fn f_aref(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.faref(a[0], a[1])
}
fn f_aset(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.faset(a[0], a[1], a[2])
}

fn f_eqlsign(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.arithcompare_driver(a, ArithComparison::Equal)
}
fn f_lss(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.arithcompare_driver(a, ArithComparison::Less)
}
fn f_gtr(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.arithcompare_driver(a, ArithComparison::Grtr)
}
fn f_leq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.arithcompare_driver(a, ArithComparison::LessOrEqual)
}
fn f_geq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.arithcompare_driver(a, ArithComparison::GrtrOrEqual)
}
fn f_neq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.arithcompare(a[0], a[1], ArithComparison::NotEqual)
}
fn f_number_to_string(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.number_to_string(a[0])
}
/// C: `Fstring_to_number`.
fn f_string_to_number(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (string, base) = (a[0], a[1]);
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
        // TODO(bignum slice): out-of-fixnum integer literals.
        Err(_) => Err(it.error_bignum_pending()),
    }
}

fn f_plus(it: &mut Interp, a: &[LispObject]) -> EvalResult {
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
fn f_minus(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if a.is_empty() {
        return Ok(LispObject::from_fixnum(0));
    }
    let x = it.check_number_coerce_marker(a[0])?;
    if a.len() == 1 {
        if let Some(n) = x.as_fixnum() {
            return it.make_int(-(n as i128));
        }
        let f = it.heap.float_value(x);
        return Ok(it.heap.make_float(-f));
    }
    it.arith_driver(ArithOp::Sub, a, x)
}
fn f_times(it: &mut Interp, a: &[LispObject]) -> EvalResult {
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
fn f_quo(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let x = it.check_number_coerce_marker(a[0])?;
    if a.len() == 1 {
        if let Some(n) = x.as_fixnum() {
            if n == 0 {
                return Err(it.xsignal0(Qarith_error));
            }
            return Ok(LispObject::from_fixnum(1 / n));
        }
        let f = it.heap.float_value(x);
        return Ok(it.heap.make_float(1.0 / f));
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
fn f_rem(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let x = it.check_integer_coerce_marker(a[0])?;
    let y = it.check_integer_coerce_marker(a[1])?;
    it.integer_remainder(x, y, false)
}
fn f_mod(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let x = it.check_number_coerce_marker(a[0])?;
    let y = it.check_number_coerce_marker(a[1])?;
    if x.is_float() || y.is_float() {
        return it.fmod_float(x, y);
    }
    it.integer_remainder(x, y, true)
}
fn f_max(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.minmax_driver(a, ArithComparison::Grtr)
}
fn f_min(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.minmax_driver(a, ArithComparison::Less)
}
fn f_logand(it: &mut Interp, a: &[LispObject]) -> EvalResult {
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
fn f_logior(it: &mut Interp, a: &[LispObject]) -> EvalResult {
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
fn f_logxor(it: &mut Interp, a: &[LispObject]) -> EvalResult {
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
/// C: `Flogcount`.
fn f_logcount(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if !it.integerp(a[0]) {
        return Err(it.wrong_type_argument(Qintegerp, a[0]));
    }
    let n = a[0].xfixnum();
    let v: u64 = if n < 0 { (-1 - n) as u64 } else { n as u64 };
    Ok(LispObject::from_fixnum(v.count_ones() as i64))
}
/// C: `Fash`.
fn f_ash(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (value, count) = (a[0], a[1]);
    if !it.integerp(value) {
        return Err(it.wrong_type_argument(Qintegerp, value));
    }
    if !it.integerp(count) {
        return Err(it.wrong_type_argument(Qintegerp, count));
    }
    let c = count.xfixnum();
    let v = value.xfixnum();
    if c <= 0 {
        if c == 0 {
            return Ok(value);
        }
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
    // Left shift: compute in i128 when it fits a fixnum.
    if v == 0 {
        return Ok(value);
    }
    if c < 127 {
        let r = (v as i128).checked_shl(c as u32);
        if let Some(r) = r
            && (r >> c) == v as i128
        {
            return it.make_int(r);
        }
    }
    // TODO(bignum slice).
    Err(it.error_bignum_pending())
}
fn f_add1(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let n = it.check_number_coerce_marker(a[0])?;
    if let Some(i) = n.as_fixnum() {
        return it.make_int(i as i128 + 1);
    }
    let f = it.heap.float_value(n);
    Ok(it.heap.make_float(1.0 + f))
}
fn f_sub1(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let n = it.check_number_coerce_marker(a[0])?;
    if let Some(i) = n.as_fixnum() {
        return it.make_int(i as i128 - 1);
    }
    let f = it.heap.float_value(n);
    Ok(it.heap.make_float(-1.0 + f))
}
fn f_lognot(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if !it.integerp(a[0]) {
        return Err(it.wrong_type_argument(Qintegerp, a[0]));
    }
    Ok(LispObject::from_fixnum(!a[0].xfixnum()))
}
/// C: `Fbyteorder` — 108 (`l`) on every supported target.
fn f_byteorder(_it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    Ok(LispObject::from_fixnum(108))
}

/// C: `Fstring`, src/character.c — a string of the argument characters;
/// unibyte when all are ASCII (`make_string_from_bytes` semantics).
fn f_string(it: &mut Interp, a: &[LispObject]) -> EvalResult {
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

/// C: `Funibyte_string`, src/character.c.
fn f_unibyte_string(it: &mut Interp, a: &[LispObject]) -> EvalResult {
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

/// C: `Fmax_char`, src/character.c.
fn f_max_char(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(LispObject::from_fixnum(if a[0].is_nil() {
        MAX_CHAR as i64
    } else {
        lisp_core::character::MAX_UNICODE_CHAR as i64
    }))
}

/// C: `syms_of_data` (minus the error hierarchy, see `errors.rs`).
pub fn syms_of_data(it: &mut Interp) {
    it.defsubr("indirect-variable", 1, 1, f_indirect_variable);
    it.defsubr("interactive-form", 1, 1, f_interactive_form);
    it.defsubr("command-modes", 1, 1, f_command_modes);
    it.defsubr("eq", 2, 2, f_eq);
    it.defsubr("null", 1, 1, f_null);
    it.defsubr("type-of", 1, 1, f_type_of);
    it.defsubr("cl-type-of", 1, 1, f_cl_type_of);
    it.defsubr("listp", 1, 1, f_listp);
    it.defsubr("nlistp", 1, 1, f_nlistp);
    it.defsubr("consp", 1, 1, f_consp);
    it.defsubr("atom", 1, 1, f_atom);
    it.defsubr("integerp", 1, 1, f_integerp);
    it.defsubr("integer-or-marker-p", 1, 1, f_integer_or_marker_p);
    it.defsubr("numberp", 1, 1, f_numberp);
    it.defsubr("number-or-marker-p", 1, 1, f_number_or_marker_p);
    it.defsubr("floatp", 1, 1, f_floatp);
    it.defsubr("natnump", 1, 1, f_natnump);
    it.defsubr("bare-symbol-p", 1, 1, f_bare_symbol_p);
    it.defsubr("symbol-with-pos-p", 1, 1, f_symbol_with_pos_p);
    it.defsubr("symbolp", 1, 1, f_symbolp);
    it.defsubr("keywordp", 1, 1, f_keywordp);
    it.defsubr("stringp", 1, 1, f_stringp);
    it.defsubr("multibyte-string-p", 1, 1, f_multibyte_string_p);
    it.defsubr("vectorp", 1, 1, f_vectorp);
    it.defsubr("recordp", 1, 1, f_recordp);
    it.defsubr("char-table-p", 1, 1, f_char_table_p);
    it.defsubr("vector-or-char-table-p", 1, 1, f_vector_or_char_table_p);
    it.defsubr("bool-vector-p", 1, 1, f_bool_vector_p);
    it.defsubr("arrayp", 1, 1, f_arrayp);
    it.defsubr("sequencep", 1, 1, f_sequencep);
    it.defsubr("bufferp", 1, 1, f_bufferp);
    it.defsubr("markerp", 1, 1, f_markerp);
    it.defsubr("subrp", 1, 1, f_subrp);
    it.defsubr("byte-code-function-p", 1, 1, f_byte_code_function_p);
    it.defsubr("interpreted-function-p", 1, 1, f_interpreted_function_p);
    it.defsubr("closurep", 1, 1, f_closurep);
    it.defsubr("module-function-p", 1, 1, f_module_function_p);
    it.defsubr("char-or-string-p", 1, 1, f_char_or_string_p);
    // C: src/character.c, needed by CHECK_CHARACTER users here.
    it.defsubr("characterp", 1, 2, f_characterp);
    it.defsubr("max-char", 0, 1, f_max_char);
    it.defsubr("string", 0, MANY, f_string);
    it.defsubr("unibyte-string", 0, MANY, f_unibyte_string);
    it.defsubr("threadp", 1, 1, f_threadp);
    it.defsubr("mutexp", 1, 1, f_mutexp);
    it.defsubr("condition-variable-p", 1, 1, f_condition_variable_p);
    it.defsubr("car", 1, 1, f_car);
    it.defsubr("cdr", 1, 1, f_cdr);
    it.defsubr("car-safe", 1, 1, f_car_safe);
    it.defsubr("cdr-safe", 1, 1, f_cdr_safe);
    it.defsubr("setcar", 2, 2, f_setcar);
    it.defsubr("setcdr", 2, 2, f_setcdr);
    it.defsubr("symbol-function", 1, 1, f_symbol_function);
    it.defsubr("indirect-function", 1, 2, f_indirect_function);
    it.defsubr("symbol-plist", 1, 1, f_symbol_plist);
    it.defsubr("symbol-name", 1, 1, f_symbol_name);
    it.defsubr("bare-symbol", 1, 1, f_bare_symbol);
    it.defsubr("remove-pos-from-symbol", 1, 1, f_remove_pos_from_symbol);
    it.defsubr("makunbound", 1, 1, f_makunbound);
    it.defsubr("fmakunbound", 1, 1, f_fmakunbound);
    it.defsubr("boundp", 1, 1, f_boundp);
    it.defsubr("fboundp", 1, 1, f_fboundp);
    it.defsubr("fset", 2, 2, f_fset);
    it.defsubr("defalias", 2, 3, f_defalias);
    it.defsubr("setplist", 2, 2, f_setplist);
    it.defsubr("symbol-value", 1, 1, f_symbol_value);
    it.defsubr("set", 2, 2, f_set);
    it.defsubr("default-boundp", 1, 1, f_default_boundp);
    it.defsubr("default-value", 1, 1, f_default_value);
    it.defsubr("set-default", 2, 2, f_set_default);
    it.defsubr("local-variable-p", 1, 2, f_local_variable_p);
    it.defsubr("local-variable-if-set-p", 1, 2, f_local_variable_if_set_p);
    it.defsubr("variable-binding-locus", 1, 1, f_variable_binding_locus);
    it.defsubr("aref", 2, 2, f_aref);
    it.defsubr("aset", 3, 3, f_aset);
    it.defsubr("number-to-string", 1, 1, f_number_to_string);
    it.defsubr("string-to-number", 1, 2, f_string_to_number);
    it.defsubr("=", 1, MANY, f_eqlsign);
    it.defsubr("<", 1, MANY, f_lss);
    it.defsubr(">", 1, MANY, f_gtr);
    it.defsubr("<=", 1, MANY, f_leq);
    it.defsubr(">=", 1, MANY, f_geq);
    it.defsubr("/=", 2, 2, f_neq);
    it.defsubr("+", 0, MANY, f_plus);
    it.defsubr("-", 0, MANY, f_minus);
    it.defsubr("*", 0, MANY, f_times);
    it.defsubr("/", 1, MANY, f_quo);
    it.defsubr("%", 2, 2, f_rem);
    it.defsubr("mod", 2, 2, f_mod);
    it.defsubr("max", 1, MANY, f_max);
    it.defsubr("min", 1, MANY, f_min);
    it.defsubr("logand", 0, MANY, f_logand);
    it.defsubr("logior", 0, MANY, f_logior);
    it.defsubr("logxor", 0, MANY, f_logxor);
    it.defsubr("logcount", 1, 1, f_logcount);
    it.defsubr("ash", 2, 2, f_ash);
    it.defsubr("1+", 1, 1, f_add1);
    it.defsubr("1-", 1, 1, f_sub1);
    it.defsubr("lognot", 1, 1, f_lognot);
    it.defsubr("byteorder", 0, 0, f_byteorder);
    it.defsubr("subr-arity", 1, 1, f_subr_arity);
    it.defsubr("subr-name", 1, 1, f_subr_name);
    it.defsubr("native-comp-function-p", 1, 1, f_native_comp_function_p);
    it.defsubr("subr-native-lambda-list", 1, 1, f_subr_native_lambda_list);
    it.defsubr("subr-type", 1, 1, f_subr_type);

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

    it.defsubr("add-variable-watcher", 2, 2, f_add_variable_watcher);
    it.defsubr("remove-variable-watcher", 2, 2, f_remove_variable_watcher);
    it.defsubr("get-variable-watchers", 1, 1, f_get_variable_watchers);
}
