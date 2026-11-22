//! Signaling errors. C: `Fsignal`/`signal_or_quit`/`xsignal*`/`error`
//! (src/eval.c) and the error hierarchy of `syms_of_data` (src/data.c).

use lisp_core::*;

use crate::interp::{HandlerKind, Interp, Unwind};

impl Interp {
    /// C: `Fsignal` + `signal_or_quit`, src/eval.c — build the error
    /// object, run matching `handler-bind` handlers in place, and locate
    /// the `condition-case`/catch-all that will take the non-local exit.
    /// Returns the [`Unwind`] to propagate (`Err(...)` it).
    ///
    /// The debugger (`debug-on-error`, `debug-on-signal`) and
    /// `signal-hook-function` are not consulted: batch Emacs with their
    /// default nil values behaves identically.
    pub fn xsignal(&mut self, error_symbol: LispObject, data: LispObject) -> Unwind {
        // C: "If they call us with nonsensical arguments, produce
        // peculiar error."
        let error_symbol = if error_symbol.is_nil() && !data.is_cons() {
            Qerror
        } else {
            error_symbol
        };
        self.signal_or_quit(error_symbol, data)
    }

    fn signal_or_quit(&mut self, error_symbol: LispObject, data: LispObject) -> Unwind {
        // C: when memory is full, ERROR-SYMBOL is nil and DATA is the
        // whole (REAL-ERROR-SYMBOL . REAL-DATA).
        let oom = error_symbol.is_nil();
        let error = if oom {
            data
        } else if !error_symbol.is_symbol() && data.is_nil() {
            error_symbol
        } else {
            self.heap.cons(error_symbol, data)
        };
        let real_error_symbol = if error.is_cons() {
            self.heap.car(error)
        } else {
            error_symbol
        };

        // C: conditions = Fget (real_error_symbol, Qerror_conditions);
        // Fget type-checks, so (signal "str" nil) becomes a
        // wrong-type-argument — exactly as the oracle shows.
        let conditions = match self.fget(real_error_symbol, Qerror_conditions) {
            Ok(c) => c,
            Err(u) => return u,
        };

        // Search the handler stack from the top (C: the `for (skip = 0,
        // h = handlerlist; ...)` loop).
        let mut target: Option<usize> = None;
        let mut i = self.handler_depth();
        while i > 0 {
            i -= 1;
            let h = *self.handler(i);
            match h.kind {
                HandlerKind::CatcherAll => {
                    target = Some(i);
                    break;
                }
                HandlerKind::Catcher { .. } => {}
                HandlerKind::ConditionCase { conditions: hc } => {
                    if !self.find_handler_clause(hc, conditions).is_nil() {
                        target = Some(i);
                        break;
                    }
                }
                HandlerKind::HandlerBind {
                    conditions: hc,
                    handler,
                    skip: dest,
                } => {
                    if !self.find_handler_clause(hc, conditions).is_nil() {
                        // C: skip = distance from the top to this entry.
                        let skip = self.handler_depth() - 1 - i;
                        let count = self.specpdl_index();
                        let sk = self.push_handler(HandlerKind::SkipConditions(skip + dest));
                        self.push_root(error);
                        let r = self.call1(handler, error);
                        self.pop_root();
                        let ub = self.unbind_to(count, Qnil);
                        self.pop_handler(sk);
                        // A non-local exit from the handler supersedes
                        // this signal (C: the handler's own longjmp).
                        if let Err(u) = r {
                            return u;
                        }
                        if let Err(u) = ub {
                            return u;
                        }
                    }
                }
                HandlerKind::SkipConditions(n) => {
                    // C: `while (toskip-- >= 0) h = h->next; continue;`
                    // — mask this entry plus the N+1 below it.
                    i = i.saturating_sub(n + 1);
                }
            }
        }
        Unwind::Signal { error, target }
    }

    /// C: `find_handler_clause`, src/eval.c. HANDLERS is a list of
    /// condition names (or `t`/`error` installed by C); returns HANDLERS
    /// when one of them applies to CONDITIONS, else nil.
    pub(crate) fn find_handler_clause(
        &self,
        handlers: LispObject,
        conditions: LispObject,
    ) -> LispObject {
        // C: t is used by handlers for all conditions, set up by C code;
        // error is used similarly.
        if !handlers.is_cons() {
            return handlers;
        }
        let mut h = handlers;
        while h.is_cons() {
            let handler = self.heap.car(h);
            if handler == Qt || !self.memq_no_quit(handler, conditions).is_nil() {
                return handlers;
            }
            h = self.heap.cdr(h);
        }
        Qnil
    }

    /// C: `xsignal0`.
    pub fn xsignal0(&mut self, error_symbol: LispObject) -> Unwind {
        self.xsignal(error_symbol, Qnil)
    }

    /// C: `xsignal1`.
    pub fn xsignal1(&mut self, error_symbol: LispObject, arg: LispObject) -> Unwind {
        let data = self.heap.list(&[arg]);
        self.xsignal(error_symbol, data)
    }

    /// C: `xsignal2`.
    pub fn xsignal2(&mut self, error_symbol: LispObject, a1: LispObject, a2: LispObject) -> Unwind {
        let data = self.heap.list(&[a1, a2]);
        self.xsignal(error_symbol, data)
    }

    /// C: `xsignal3`.
    pub fn xsignal3(
        &mut self,
        error_symbol: LispObject,
        a1: LispObject,
        a2: LispObject,
        a3: LispObject,
    ) -> Unwind {
        let data = self.heap.list(&[a1, a2, a3]);
        self.xsignal(error_symbol, data)
    }

    /// C: `wrong_type_argument`, src/data.c.
    pub fn wrong_type_argument(&mut self, predicate: LispObject, value: LispObject) -> Unwind {
        self.xsignal2(Qwrong_type_argument, predicate, value)
    }

    /// C: `args_out_of_range`, src/data.c.
    pub fn args_out_of_range(&mut self, a1: LispObject, a2: LispObject) -> Unwind {
        self.xsignal2(Qargs_out_of_range, a1, a2)
    }

    /// C: `args_out_of_range_3`, src/data.c.
    pub fn args_out_of_range_3(
        &mut self,
        a1: LispObject,
        a2: LispObject,
        a3: LispObject,
    ) -> Unwind {
        self.xsignal3(Qargs_out_of_range, a1, a2, a3)
    }

    /// C: `error (fmt, ...)`, src/eval.c, with the message already
    /// formatted: `(error MESSAGE)`. The C path runs the format through
    /// `doprnt` (src/doprnt.c), which converts `` ` `` and `'` in the
    /// format string according to `text-quoting-style`; callers' `%s`
    /// arguments are not converted, so pass only the literal format text
    /// through [`Interp::curve_quotes`] when it matters.
    pub fn error(&mut self, message: &str) -> Unwind {
        let msg = self.curve_quotes(message);
        let s = self.heap.make_string(&msg);
        self.xsignal1(Qerror, s)
    }

    /// C: `error (fmt, ...)` with `%s` arguments: only the format text is
    /// quote-converted (as `doprnt` does), the arguments are inserted
    /// verbatim.
    pub fn error_fmt(&mut self, fmt: &str, args: &[&str]) -> Unwind {
        let mut msg = self.curve_quotes(fmt);
        for a in args {
            msg = msg.replacen("%s", a, 1);
        }
        let s = self.heap.make_string(&msg);
        self.xsignal1(Qerror, s)
    }

    /// C: the quote handling of `doprnt` for a format string: under the
    /// curve quoting style (the batch default, as the 30.2 oracle shows)
    /// `` ` `` becomes U+2018 and `'` becomes U+2019; `grave` leaves them;
    /// `straight` turns `` ` `` into `'`.
    pub fn curve_quotes(&self, s: &str) -> String {
        let style = self.heap.intern_soft("text-quoting-style");
        let v = if style.is_nil() {
            Qnil
        } else {
            self.heap.symbol(style).value
        };
        let grave = self.heap.intern_soft("grave");
        let straight = self.heap.intern_soft("straight");
        if !v.is_nil() && !grave.is_nil() && v == grave {
            return s.to_string();
        }
        if !v.is_nil() && !straight.is_nil() && v == straight {
            return s.replace('`', "'");
        }
        s.replace('`', "\u{2018}").replace('\'', "\u{2019}")
    }

    /// C: `signal_error (s, arg)`, src/eval.c: `(error S . ARG)`, with a
    /// non-list ARG wrapped in a list.
    pub fn signal_error(&mut self, message: &str, arg: LispObject) -> Unwind {
        let arg = if self.proper_list_p(arg).is_nil() {
            self.heap.list(&[arg])
        } else {
            arg
        };
        let s = self.heap.make_string(message);
        let data = self.heap.cons(s, arg);
        self.xsignal(Qerror, data)
    }

    /// C: `circular_list`, src/data.c.
    pub fn circular_list(&mut self, list: LispObject) -> Unwind {
        self.xsignal1(Qcircular_list, list)
    }

    /// C: `overflow_error`, src/eval.c.
    pub fn overflow_error(&mut self) -> Unwind {
        self.xsignal0(Qoverflow_error)
    }

    /// C: `CHECK_SYMBOL`.
    pub fn check_symbol(&mut self, x: LispObject) -> Result<(), Unwind> {
        if x.is_symbol() {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qsymbolp, x))
        }
    }

    /// C: `CHECK_LIST` — nil or a cons.
    pub fn check_list(&mut self, x: LispObject) -> Result<(), Unwind> {
        if x.is_cons() || x.is_nil() {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qlistp, x))
        }
    }

    /// C: `CHECK_LIST_END (x, y)` — X must be nil (the end of list Y).
    pub fn check_list_end(&mut self, x: LispObject, y: LispObject) -> Result<(), Unwind> {
        if x.is_nil() {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qlistp, y))
        }
    }

    /// C: `CHECK_CONS`.
    pub fn check_cons(&mut self, x: LispObject) -> Result<(), Unwind> {
        if x.is_cons() {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qconsp, x))
        }
    }

    /// C: `CHECK_STRING`.
    pub fn check_string(&mut self, x: LispObject) -> Result<(), Unwind> {
        if x.is_string() {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qstringp, x))
        }
    }

    /// C: `CHECK_FIXNUM`.
    pub fn check_fixnum(&mut self, x: LispObject) -> Result<i64, Unwind> {
        match x.as_fixnum() {
            Some(n) => Ok(n),
            None => Err(self.wrong_type_argument(Qfixnump, x)),
        }
    }

    /// C: `CHECK_FIXNAT`.
    pub fn check_fixnat(&mut self, x: LispObject) -> Result<i64, Unwind> {
        match x.as_fixnum() {
            Some(n) if n >= 0 => Ok(n),
            _ => Err(self.wrong_type_argument(Qwholenump, x)),
        }
    }

    /// C: `define_error`, src/eval.c.
    pub fn define_error(&mut self, name: LispObject, message: &str, parent: LispObject) {
        let parent_conditions = self.heap.symbol(parent).plist;
        let parent_conditions = self.plist_get(parent_conditions, Qerror_conditions);
        debug_assert!(parent_conditions.is_cons());
        let conds = self.heap.cons(name, parent_conditions);
        self.put_no_quit(name, Qerror_conditions, conds);
        let msg = self.heap.make_string(message);
        self.put_no_quit(name, Qerror_message, msg);
    }

    /// Fput without the overriding-plist / signaling machinery, for
    /// startup tables.
    fn put_no_quit(&mut self, symbol: LispObject, prop: LispObject, value: LispObject) {
        let plist = self.heap.symbol(symbol).plist;
        let new = self.plist_put_no_quit(plist, prop, value);
        self.heap.symbol_mut(symbol).plist = new;
    }
}

/// C: the error-hierarchy part of `syms_of_data`, src/data.c
/// (`PUT_ERROR` block), run before any primitive can signal.
pub fn syms_of_errors(it: &mut Interp) {
    // C: error_tail = pure_cons (Qerror, Qnil);
    let error_tail = it.heap.list(&[Qerror]);
    let msg = it.heap.make_string("error");
    it.put_no_quit(Qerror, Qerror_conditions, error_tail);
    it.put_no_quit(Qerror, Qerror_message, msg);
    // C: syms_of_coding, src/coding.c.
    it.define_error(Qcoding_system_error, "Invalid coding system", Qerror);

    // PUT_ERROR (sym, tail, msg): conditions = (sym . tail).
    let put_error = |it: &mut Interp, sym: LispObject, tail: LispObject, msg: &str| {
        let conds = it.heap.cons(sym, tail);
        it.put_no_quit(sym, Qerror_conditions, conds);
        let m = it.heap.make_string(msg);
        it.put_no_quit(sym, Qerror_message, m);
    };

    put_error(it, Qquit, Qnil, "Quit");
    let quit_tail = it.heap.list(&[Qquit]);
    put_error(it, Qminibuffer_quit, quit_tail, "Quit");

    put_error(it, Quser_error, error_tail, "");
    put_error(
        it,
        Qwrong_length_argument,
        error_tail,
        "Wrong length argument",
    );
    put_error(it, Qwrong_type_argument, error_tail, "Wrong type argument");
    put_error(it, Qtype_mismatch, error_tail, "Types do not match");
    put_error(it, Qargs_out_of_range, error_tail, "Args out of range");
    put_error(
        it,
        Qvoid_function,
        error_tail,
        "Symbol's function definition is void",
    );
    put_error(
        it,
        Qcyclic_function_indirection,
        error_tail,
        "Symbol's chain of function indirections contains a loop",
    );
    put_error(
        it,
        Qcyclic_variable_indirection,
        error_tail,
        "Symbol's chain of variable indirections contains a loop",
    );
    put_error(it, Qcircular_list, error_tail, "List contains a loop");
    put_error(
        it,
        Qvoid_variable,
        error_tail,
        "Symbol's value as variable is void",
    );
    put_error(
        it,
        Qsetting_constant,
        error_tail,
        "Attempt to set a constant symbol",
    );
    put_error(
        it,
        Qtrapping_constant,
        error_tail,
        "Attempt to trap writes to a constant symbol",
    );
    put_error(it, Qinvalid_read_syntax, error_tail, "Invalid read syntax");
    put_error(it, Qinvalid_function, error_tail, "Invalid function");
    put_error(
        it,
        Qwrong_number_of_arguments,
        error_tail,
        "Wrong number of arguments",
    );
    put_error(it, Qno_catch, error_tail, "No catch for tag");
    put_error(it, Qend_of_file, error_tail, "End of file during parsing");

    // arith_tail = (arith-error error)
    let arith_tail = it.heap.cons(Qarith_error, error_tail);
    it.put_no_quit(Qarith_error, Qerror_conditions, arith_tail);
    let m = it.heap.make_string("Arithmetic error");
    it.put_no_quit(Qarith_error, Qerror_message, m);

    put_error(it, Qbeginning_of_buffer, error_tail, "Beginning of buffer");
    put_error(it, Qend_of_buffer, error_tail, "End of buffer");
    put_error(it, Qbuffer_read_only, error_tail, "Buffer is read-only");
    let bro_tail = it.heap.cons(Qbuffer_read_only, error_tail);
    put_error(it, Qtext_read_only, bro_tail, "Text is read-only");
    put_error(
        it,
        Qinhibited_interaction,
        error_tail,
        "User interaction while inhibited",
    );

    put_error(it, Qdomain_error, arith_tail, "Arithmetic domain error");
    put_error(it, Qrange_error, arith_tail, "Arithmetic range error");
    let dom_tail = it.heap.cons(Qdomain_error, arith_tail);
    put_error(
        it,
        Qsingularity_error,
        dom_tail,
        "Arithmetic singularity error",
    );
    let range_tail = it.heap.cons(Qrange_error, arith_tail);
    put_error(it, Qoverflow_error, range_tail, "Arithmetic overflow error");
    let range_tail = it.heap.cons(Qrange_error, arith_tail);
    put_error(
        it,
        Qunderflow_error,
        range_tail,
        "Arithmetic underflow error",
    );

    // recursion_tail = (recursion-error error)
    let recursion_tail = it.heap.cons(Qrecursion_error, error_tail);
    it.put_no_quit(Qrecursion_error, Qerror_conditions, recursion_tail);
    let m = it.heap.make_string("Excessive recursive calling error");
    it.put_no_quit(Qrecursion_error, Qerror_message, m);
    put_error(
        it,
        Qexcessive_lisp_nesting,
        recursion_tail,
        "Lisp nesting exceeds `max-lisp-eval-depth'",
    );
    // C: "Error obsolete (from 29.1), kept for compatibility."
    put_error(
        it,
        Qexcessive_variable_binding,
        recursion_tail,
        "Variable binding depth exceeds max-specpdl-size",
    );

    // C: syms_of_fileio defines file-error; print_error_message treats
    // it specially, and user code signals it, so define it here.
    put_error(it, Qfile_error, error_tail, "File error");
}
