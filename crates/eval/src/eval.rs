//! C: src/eval.c — the evaluator: `eval_sub`, function calling, the
//! specpdl (dynamic bindings and unwind-protect), special forms, and the
//! catch/throw/condition-case machinery.

use lisp_core::*;

use crate::interp::{EvalResult, HandlerKind, Interp, LetKind, SpecBinding, SubrFn, Unwind};

/// C: `enum Lisp_Closure` slot indices, src/lisp.h.
pub const CLOSURE_ARGLIST: usize = 0;
pub const CLOSURE_CODE: usize = 1;
pub const CLOSURE_CONSTANTS: usize = 2;
pub const CLOSURE_STACK_DEPTH: usize = 3;
pub const CLOSURE_DOC_STRING: usize = 4;
pub const CLOSURE_INTERACTIVE: usize = 5;

impl Interp {
    // ----------------------------------------------------------------
    // The lexical environment. C: Vinternal_interpreter_environment.
    // ----------------------------------------------------------------

    /// C: `Vinternal_interpreter_environment`.
    pub fn lexenv(&self) -> LispObject {
        self.var(Qinternal_interpreter_environment)
    }

    fn set_lexenv(&mut self, env: LispObject) {
        self.set_var(Qinternal_interpreter_environment, env);
    }

    // ----------------------------------------------------------------
    // eval_sub and friends.
    // ----------------------------------------------------------------

    /// C: `eval_sub`, src/eval.c — evaluate FORM in the current lexical
    /// scope.
    pub fn eval_sub(&mut self, form: LispObject) -> EvalResult {
        if form.is_symbol() {
            // Look up its binding in the lexical environment. We do not
            // pay attention to the declared_special flag here, since we
            // already did that when let-binding the variable.
            let lex_binding = self.assq_no_quit(form, self.lexenv());
            return if !lex_binding.is_nil() {
                Ok(self.heap.cdr(lex_binding))
            } else {
                self.symbol_value(form)
            };
        }
        if !form.is_cons() {
            return Ok(form);
        }

        let original_fun = self.heap.car(form);
        let original_args = self.heap.cdr(form);

        // C records the frame after maybe_gc; we record first so the
        // form is rooted during the collection (C relies on the stack
        // scan for that). Observable behavior is identical.
        let frame = self.record_in_backtrace(original_fun, vec![original_args], true);
        self.maybe_gc();

        self.lisp_eval_depth += 1;
        let r = self.eval_sub_body(frame, original_fun, original_args);
        self.lisp_eval_depth -= 1;
        self.pop_backtrace_frame(frame);
        r
    }

    fn check_eval_depth(&mut self) -> Result<(), Unwind> {
        let max = self.var_int(Qmax_lisp_eval_depth);
        if self.lisp_eval_depth > max {
            if max < 100 {
                self.set_var(Qmax_lisp_eval_depth, LispObject::from_fixnum(100));
            }
            if self.lisp_eval_depth > self.var_int(Qmax_lisp_eval_depth) {
                let d = LispObject::from_fixnum(self.lisp_eval_depth);
                return Err(self.xsignal1(Qexcessive_lisp_nesting, d));
            }
        }
        Ok(())
    }

    fn eval_sub_body(
        &mut self,
        frame: usize,
        original_fun: LispObject,
        original_args: LispObject,
    ) -> EvalResult {
        self.check_eval_depth()?;
        self.check_list(original_args)?;

        loop {
            // C: `retry:` — optimize for no indirection.
            let mut fun = original_fun;
            if !fun.is_symbol() {
                let l = self.heap.list(&[fun]);
                fun = self.f_function_impl(l)?;
            } else if !fun.is_nil() {
                fun = self.heap.symbol(fun).function;
                if fun.is_symbol() {
                    fun = self.indirect_function(fun);
                }
            }

            if let Some(subr) = self.heap.subr(fun).copied() {
                let numargs = self.list_length(original_args)?;
                if (numargs as i64) < subr.min_args as i64
                    || (subr.max_args >= 0 && (subr.max_args as i64) < numargs as i64)
                {
                    let n = LispObject::from_fixnum(numargs as i64);
                    return Err(self.xsignal2(Qwrong_number_of_arguments, original_fun, n));
                }
                return match self.subr_fn(subr.index) {
                    SubrFn::Unevalled(f) => f(self, original_args),
                    SubrFn::Args(f) => {
                        // Evaluate the arguments into the frame (keeping
                        // them rooted), then pad to max_args with nil for
                        // fixed-arity subrs (C: argvals[] is nil-filled).
                        self.begin_backtrace_args(frame, numargs);
                        let mut args_left = original_args;
                        while args_left.is_cons() {
                            let arg = self.heap.car(args_left);
                            args_left = self.heap.cdr(args_left);
                            let v = self.eval_sub(arg)?;
                            self.backtrace_push_arg(frame, v);
                        }
                        let mut args = self.commit_backtrace_args(frame);
                        if subr.max_args >= 0 {
                            args.resize(subr.max_args as usize, Qnil);
                        }
                        f(self, &args)
                    }
                };
            } else if self.heap.is_closure(fun) {
                return self.apply_lambda(fun, original_args, frame);
            } else {
                if fun.is_nil() {
                    return Err(self.xsignal1(Qvoid_function, original_fun));
                }
                if !fun.is_cons() {
                    return Err(self.xsignal1(Qinvalid_function, original_fun));
                }
                let funcar = self.heap.car(fun);
                if !funcar.is_symbol() {
                    return Err(self.xsignal1(Qinvalid_function, original_fun));
                }
                if funcar == Qautoload {
                    self.autoload_do_load(fun, original_fun, Qnil)?;
                    continue; // retry
                }
                if funcar == Qmacro {
                    let exp = self.with_unwind(|it| {
                        // Bind lexical-binding during expansion of the
                        // macro, so the macro can know reliably if the
                        // code it outputs will be interpreted using
                        // lexical-binding.
                        let lb = if it.lexenv().is_nil() { Qnil } else { Qt };
                        it.specbind(Qlexical_binding, lb)?;

                        // Make the macro aware of any defvar declarations
                        // in scope.
                        let mut dynvars = it.var(Qmacroexp__dynvars);
                        let orig_dynvars = dynvars;
                        let mut p = it.lexenv();
                        while !p.is_nil() {
                            let e = it.heap.car(p);
                            if e.is_symbol() {
                                dynvars = it.heap.cons(e, dynvars);
                            }
                            p = it.heap.cdr(p);
                        }
                        if dynvars != orig_dynvars {
                            it.specbind(Qmacroexp__dynvars, dynvars)?;
                        }

                        let expander = it.heap.cdr(fun);
                        it.apply1(expander, original_args)
                    })?;
                    return self.eval_sub(exp);
                }
                if funcar == Qlambda {
                    return self.apply_lambda(fun, original_args, frame);
                }
                return Err(self.xsignal1(Qinvalid_function, original_fun));
            }
        }
    }

    /// C: `apply_lambda`, src/eval.c — evaluate ARGS (an unevaluated
    /// list) into FRAME and apply FUN.
    fn apply_lambda(&mut self, fun: LispObject, args: LispObject, frame: usize) -> EvalResult {
        let numargs = self.list_length(args)?;
        self.begin_backtrace_args(frame, numargs);
        let mut args_left = args;
        while args_left.is_cons() {
            let arg = self.heap.car(args_left);
            args_left = self.heap.cdr(args_left);
            let v = self.eval_sub(arg)?;
            self.backtrace_push_arg(frame, v);
        }
        let arg_vector = self.commit_backtrace_args(frame);
        self.funcall_lambda(fun, &arg_vector)
    }

    /// C: `Fprogn`, src/eval.c.
    pub fn progn(&mut self, body: LispObject) -> EvalResult {
        let mut val = Qnil;
        let mut body = body;
        while body.is_cons() {
            let form = self.heap.car(body);
            body = self.heap.cdr(body);
            val = self.eval_sub(form)?;
        }
        Ok(val)
    }

    /// C: `Feval`, src/eval.c.
    pub fn eval(&mut self, form: LispObject, lexical: LispObject) -> EvalResult {
        let env = if lexical.is_cons() || lexical.is_nil() {
            lexical
        } else {
            // C: list_of_t
            self.heap.list(&[Qt])
        };
        self.with_unwind(|it| {
            it.specbind(Qinternal_interpreter_environment, env)?;
            it.eval_sub(form)
        })
    }

    // ----------------------------------------------------------------
    // Function calling.
    // ----------------------------------------------------------------

    /// C: `Ffuncall`, src/eval.c. ARGS[0] is the function.
    pub fn funcall(&mut self, args: &[LispObject]) -> EvalResult {
        debug_assert!(!args.is_empty());
        self.lisp_eval_depth += 1;
        let frame = self.record_in_backtrace(args[0], args[1..].to_vec(), false);
        self.maybe_gc();
        let r = match self.check_eval_depth() {
            Err(u) => Err(u),
            Ok(()) => self.funcall_general(args[0], &args[1..]),
        };
        self.lisp_eval_depth -= 1;
        self.pop_backtrace_frame(frame);
        r
    }

    /// C: `funcall_general`, src/eval.c.
    pub fn funcall_general(&mut self, fun: LispObject, args: &[LispObject]) -> EvalResult {
        let original_fun = fun;
        let mut fun = fun;
        loop {
            if fun.is_symbol() && !fun.is_nil() {
                fun = self.heap.symbol(fun).function;
                if fun.is_symbol() {
                    fun = self.indirect_function(fun);
                }
            }
            if self.heap.subr(fun).is_some() {
                return self.funcall_subr(fun, args);
            } else if self.heap.is_closure(fun) {
                return self.funcall_lambda(fun, args);
            } else {
                if fun.is_nil() {
                    return Err(self.xsignal1(Qvoid_function, original_fun));
                }
                if !fun.is_cons() {
                    return Err(self.xsignal1(Qinvalid_function, original_fun));
                }
                let funcar = self.heap.car(fun);
                if !funcar.is_symbol() {
                    return Err(self.xsignal1(Qinvalid_function, original_fun));
                }
                if funcar == Qlambda {
                    return self.funcall_lambda(fun, args);
                } else if funcar == Qautoload {
                    self.autoload_do_load(fun, original_fun, Qnil)?;
                    fun = original_fun;
                    continue;
                } else {
                    return Err(self.xsignal1(Qinvalid_function, original_fun));
                }
            }
        }
    }

    /// C: `funcall_subr`, src/eval.c — apply a primitive to evaluated
    /// arguments, padding missing optionals with nil.
    pub fn funcall_subr(&mut self, subr_obj: LispObject, args: &[LispObject]) -> EvalResult {
        let subr = *self.heap.subr(subr_obj).expect("funcall_subr on non-subr");
        let numargs = args.len() as i64;
        if numargs >= subr.min_args as i64 {
            match self.subr_fn(subr.index) {
                SubrFn::Args(f) => {
                    if subr.max_args == MANY {
                        return f(self, args);
                    }
                    if numargs <= subr.max_args as i64 {
                        if numargs < subr.max_args as i64 {
                            let mut padded = args.to_vec();
                            padded.resize(subr.max_args as usize, Qnil);
                            return f(self, &padded);
                        }
                        return f(self, args);
                    }
                }
                SubrFn::Unevalled(_) => {}
            }
        }
        // Anything else is an error.
        if subr.max_args == UNEVALLED {
            Err(self.xsignal1(Qinvalid_function, subr_obj))
        } else {
            let n = LispObject::from_fixnum(numargs);
            Err(self.xsignal2(Qwrong_number_of_arguments, subr_obj, n))
        }
    }

    /// C: `funcall_lambda`, src/eval.c — FUN is a lambda list or a
    /// closure object; bind its formals to ARG_VECTOR and run the body.
    pub fn funcall_lambda(&mut self, fun: LispObject, arg_vector: &[LispObject]) -> EvalResult {
        let (mut syms_left, mut lexenv);
        if fun.is_cons() {
            lexenv = Qnil;
            syms_left = self.heap.cdr(fun);
            if syms_left.is_cons() {
                syms_left = self.heap.car(syms_left);
            } else {
                return Err(self.xsignal1(Qinvalid_function, fun));
            }
        } else if self.heap.is_closure(fun) {
            syms_left = self.heap.vector_ref(fun, CLOSURE_ARGLIST);
            // Bytecode objects using lexical binding have an integral
            // ARGLIST slot value: that would go to the byte-code engine.
            if syms_left.is_fixnum() {
                return Err(self.error("Byte-code execution is not supported"));
            }
            let code = self.heap.vector_ref(fun, CLOSURE_CODE);
            lexenv = if code.is_cons() {
                self.heap.vector_ref(fun, CLOSURE_CONSTANTS)
            } else {
                Qnil
            };
        } else {
            unreachable!("funcall_lambda on non-function");
        }

        // C: xsignal's longjmp unbinds whatever was bound so far; the
        // scope does the same on every early return.
        self.with_unwind(|it| {
            let nargs = arg_vector.len();
            let mut i = 0usize;
            let mut optional = false;
            let mut rest = false;
            let mut previous_rest = false;
            while syms_left.is_cons() {
                let next = it.heap.car(syms_left);
                if !next.is_symbol() {
                    return Err(it.xsignal1(Qinvalid_function, fun));
                }
                if next == Qand_rest {
                    if rest || previous_rest {
                        return Err(it.xsignal1(Qinvalid_function, fun));
                    }
                    rest = true;
                    previous_rest = true;
                } else if next == Qand_optional {
                    if optional || rest || previous_rest {
                        return Err(it.xsignal1(Qinvalid_function, fun));
                    }
                    optional = true;
                } else {
                    let arg;
                    if rest {
                        arg = it.heap.list(&arg_vector[i..]);
                        i = nargs;
                    } else if i < nargs {
                        arg = arg_vector[i];
                        i += 1;
                    } else if !optional {
                        let n = LispObject::from_fixnum(nargs as i64);
                        return Err(it.xsignal2(Qwrong_number_of_arguments, fun, n));
                    } else {
                        arg = Qnil;
                    }

                    // Bind the argument.
                    if !lexenv.is_nil() {
                        // Lexically bind NEXT by adding it to the lexenv alist.
                        let cell = it.heap.cons(next, arg);
                        lexenv = it.heap.cons(cell, lexenv);
                    } else {
                        // Dynamically bind NEXT.
                        it.specbind(next, arg)?;
                    }
                    previous_rest = false;
                }
                syms_left = it.heap.cdr(syms_left);
            }

            if !syms_left.is_nil() || previous_rest {
                return Err(it.xsignal1(Qinvalid_function, fun));
            } else if i < nargs {
                let n = LispObject::from_fixnum(nargs as i64);
                return Err(it.xsignal2(Qwrong_number_of_arguments, fun, n));
            }

            if lexenv != it.lexenv() {
                // Instantiate a new lexical environment.
                it.specbind(Qinternal_interpreter_environment, lexenv)?;
            }

            if fun.is_cons() {
                let body = it.heap.cdr(it.heap.cdr(fun));
                it.progn(body)
            } else {
                let code = it.heap.vector_ref(fun, CLOSURE_CODE);
                if code.is_cons() {
                    // Interpreted function.
                    it.progn(code)
                } else {
                    Err(it.error("Byte-code execution is not supported"))
                }
            }
        })
    }

    /// Unbind to COUNT while an Unwind is in flight; a failure while
    /// unwinding supersedes it (C: the newer longjmp wins).
    pub(crate) fn unwind_unwind(&mut self, count: usize, u: Unwind) -> Unwind {
        // Root the Lisp objects carried by the in-flight Unwind (C marks
        // `handler->val` during GC).
        let objs: Vec<LispObject> = match u {
            Unwind::Signal { error, .. } => vec![error],
            Unwind::Throw { tag, value, .. } => vec![tag, value],
        };
        let r = self.with_roots(&objs, |it| it.unbind_to(count, Qnil));
        match r {
            Ok(_) => u,
            Err(u2) => u2,
        }
    }

    /// Run `unbind_to (count, ...)` on either outcome of a body
    /// (C: `return unbind_to (count, val)` where a longjmp through the
    /// frame would have unbound as well).
    pub fn unwind_result(&mut self, count: usize, r: EvalResult) -> EvalResult {
        match r {
            Ok(v) => self.unbind_to(count, v),
            Err(u) => Err(self.unwind_unwind(count, u)),
        }
    }

    /// C: `call0`.
    pub fn call0(&mut self, fun: LispObject) -> EvalResult {
        self.funcall(&[fun])
    }

    /// C: `call1`.
    pub fn call1(&mut self, fun: LispObject, a1: LispObject) -> EvalResult {
        self.funcall(&[fun, a1])
    }

    /// C: `call2`.
    pub fn call2(&mut self, fun: LispObject, a1: LispObject, a2: LispObject) -> EvalResult {
        self.funcall(&[fun, a1, a2])
    }

    /// C: `call3`.
    pub fn call3(
        &mut self,
        fun: LispObject,
        a1: LispObject,
        a2: LispObject,
        a3: LispObject,
    ) -> EvalResult {
        self.funcall(&[fun, a1, a2, a3])
    }

    /// C: `apply1`, src/eval.c — apply FN to the list ARG.
    pub fn apply1(&mut self, fun: LispObject, arg: LispObject) -> EvalResult {
        if arg.is_nil() {
            self.funcall(&[fun])
        } else {
            self.fapply(&[fun, arg])
        }
    }

    /// C: `Fapply`, src/eval.c.
    pub fn fapply(&mut self, args: &[LispObject]) -> EvalResult {
        let nargs = args.len();
        let spread_arg = args[nargs - 1];
        let mut fun = args[0];

        let mut numargs = self.list_length(spread_arg)?;
        if numargs == 0 {
            return self.funcall(&args[..usize::max(1, nargs - 1)]);
        } else if numargs == 1 {
            let mut a = args.to_vec();
            a[nargs - 1] = self.heap.car(spread_arg);
            return self.funcall(&a);
        }
        numargs += nargs - 2;

        // Optimize for no indirection.
        if fun.is_symbol() && !fun.is_nil() {
            fun = self.heap.symbol(fun).function;
            if fun.is_symbol() {
                fun = self.indirect_function(fun);
                if fun.is_nil() {
                    // Let funcall get the error.
                    fun = args[0];
                }
            }
        }

        let mut funcall_args: Vec<LispObject> = Vec::with_capacity(1 + numargs);
        funcall_args.extend_from_slice(&args[..nargs - 1]);
        let mut spread = spread_arg;
        while !spread.is_nil() {
            funcall_args.push(self.heap.car(spread));
            spread = self.heap.cdr(spread);
        }
        // C: explicitly supply nils for optional values of a subr, to
        // avoid consing another vector (no observable difference here
        // since funcall_subr pads too).
        if let Some(subr) = self.heap.subr(fun).copied()
            && subr.max_args > numargs as i16
            && numargs >= subr.min_args as usize
        {
            funcall_args.resize(1 + subr.max_args as usize, Qnil);
        }
        self.funcall(&funcall_args)
    }

    /// C: `FUNCTIONP`, src/eval.c.
    pub fn functionp(&mut self, object: LispObject) -> bool {
        let mut object = object;
        if object.is_symbol() && !self.heap.symbol(object).function.is_nil() {
            object = self.indirect_function(object);
            if object.is_cons() && self.heap.car(object) == Qautoload {
                // Autoloaded symbols are functions, except if they load
                // macros or keymaps.
                for _ in 0..4 {
                    if !object.is_cons() {
                        break;
                    }
                    object = self.heap.cdr(object);
                }
                return !(object.is_cons() && !self.heap.car(object).is_nil());
            }
        }
        if let Some(subr) = self.heap.subr(object) {
            subr.max_args != UNEVALLED
        } else if self.heap.is_closure(object) {
            true
        } else if object.is_cons() {
            self.heap.car(object) == Qlambda
        } else {
            false
        }
    }

    // ----------------------------------------------------------------
    // specpdl: specbind / unbind_to. C: src/eval.c.
    // ----------------------------------------------------------------

    /// C: `specbind`, src/eval.c — dynamically bind SYMBOL to VALUE,
    /// recording the old value for `unbind_to`.
    pub fn specbind(&mut self, symbol: LispObject, value: LispObject) -> Result<(), Unwind> {
        debug_assert!(symbol.is_symbol());
        let mut symbol = symbol;
        loop {
            match self.heap.symbol(symbol).redirect {
                Redirect::VarAlias(alias) => {
                    symbol = alias;
                    continue;
                }
                Redirect::PlainVal => {
                    // The most common case: a non-constant symbol with a
                    // trivial value.
                    let old_value = self.heap.symbol(symbol).value;
                    self.specpdl.push(SpecBinding::Let {
                        symbol,
                        old_value,
                        kind: LetKind::Plain,
                    });
                    break;
                }
                Redirect::Localized(_) | Redirect::Forwarded(_) => {
                    let old_value = self.find_symbol_value(symbol)?;
                    let where_ = self.current_buffer;
                    let kind = match self.heap.symbol(symbol).redirect {
                        // If SYMBOL is a per-buffer variable which doesn't
                        // have a buffer-local value here, make the `let'
                        // change the global value by changing the value of
                        // SYMBOL in all buffers not having their own
                        // value. This is consistent with what happens with
                        // other buffer-local variables.
                        Redirect::Forwarded(Fwd::BufferObj { .. }) => {
                            if self.local_variable_p(symbol, where_)? {
                                LetKind::Local(where_)
                            } else {
                                LetKind::Default(where_)
                            }
                        }
                        // C: SYMBOL_LOCALIZED → LET_LOCAL, or LET_DEFAULT
                        // when the current buffer has no binding
                        // (find_symbol_value just loaded it).
                        Redirect::Localized(idx) => {
                            if self.heap.blv(idx).found {
                                LetKind::Local(where_)
                            } else {
                                LetKind::Default(where_)
                            }
                        }
                        // Other forwarded variables get a plain SPECPDL_LET.
                        _ => LetKind::Plain,
                    };
                    self.specpdl.push(SpecBinding::Let {
                        symbol,
                        old_value,
                        kind,
                    });
                    break;
                }
            }
        }
        // C: do_specbind.
        let kind = match self.specpdl.last() {
            Some(SpecBinding::Let { kind, .. }) => *kind,
            _ => unreachable!(),
        };
        match self.heap.symbol(symbol).redirect {
            Redirect::PlainVal => {
                if self.heap.symbol(symbol).trapped_write == TrappedWrite::Untrapped {
                    self.heap.symbol_mut(symbol).value = value;
                    Ok(())
                } else {
                    self.set_internal(symbol, value, Qnil, crate::data::Bind::Bind)
                }
            }
            Redirect::Forwarded(Fwd::BufferObj { .. }) if matches!(kind, LetKind::Default(_)) => {
                self.set_default_internal(symbol, value, crate::data::Bind::Bind)
            }
            _ => self.set_internal(symbol, value, Qnil, crate::data::Bind::Bind),
        }
    }

    /// C: `let_shadows_buffer_binding_p`, src/eval.c — is SYMBOL
    /// let-bound (binding the default) in the current buffer?
    pub fn let_shadows_buffer_binding_p(&self, symbol: LispObject) -> bool {
        let buf = self.current_buffer;
        self.specpdl.iter().rev().any(|b| {
            matches!(b, SpecBinding::Let { symbol: s, kind: LetKind::Default(w), .. }
                if *s == symbol && *w == buf)
        })
    }

    /// C: `do_one_unbind` + `unbind_to`, src/eval.c — pop and undo
    /// specpdl entries down to COUNT, returning VALUE (kept rooted while
    /// unwind forms run).
    pub fn unbind_to(&mut self, count: usize, value: LispObject) -> EvalResult {
        let quitf = self.var(Qquit_flag);
        self.set_var(Qquit_flag, Qnil);

        self.with_root(value, |it| it.unbind_loop(count))?;

        if self.var(Qquit_flag).is_nil() && !quitf.is_nil() {
            self.set_var(Qquit_flag, quitf);
        }
        Ok(value)
    }

    fn unbind_loop(&mut self, count: usize) -> Result<(), Unwind> {
        while self.specpdl.len() > count {
            // Pop before doing the work, so an error while unbinding
            // won't try to unbind the same entry again.
            let binding = self.specpdl.pop().expect("specpdl underflow");
            match binding {
                SpecBinding::UnwindForms { forms, eval_depth } => {
                    self.lisp_eval_depth = eval_depth;
                    self.progn(forms)?;
                }
                SpecBinding::UnwindFn {
                    func,
                    arg,
                    eval_depth,
                } => {
                    self.lisp_eval_depth = eval_depth;
                    func(self, arg);
                }
                SpecBinding::Backtrace { .. } => {}
                SpecBinding::Let {
                    symbol,
                    old_value,
                    kind: LetKind::Plain,
                } => {
                    // If the variable has a trivial value (no forwarding)
                    // and isn't trapped, just set it.
                    let sym = self.heap.symbol(symbol);
                    if sym.redirect == Redirect::PlainVal {
                        if sym.trapped_write == TrappedWrite::Untrapped {
                            self.heap.symbol_mut(symbol).value = old_value;
                        } else {
                            self.set_internal(symbol, old_value, Qnil, crate::data::Bind::Unbind)?;
                        }
                    } else {
                        // Come here only if make_local_foo was used for the
                        // first time on this var within this let.
                        self.set_default_internal(symbol, old_value, crate::data::Bind::Unbind)?;
                    }
                }
                SpecBinding::Let {
                    symbol,
                    old_value,
                    kind: LetKind::Default(_),
                } => {
                    self.set_default_internal(symbol, old_value, crate::data::Bind::Unbind)?;
                }
                SpecBinding::Let {
                    symbol,
                    old_value,
                    kind: LetKind::Local(where_),
                } => {
                    // If this was a local binding, reset the value in the
                    // appropriate buffer, but only if that buffer's
                    // binding still exists.
                    if self.local_variable_p(symbol, where_)? {
                        self.set_internal(symbol, old_value, where_, crate::data::Bind::Unbind)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// C: `default_toplevel_binding`, src/eval.c — the outermost
    /// let-binding of SYMBOL on the specpdl, if any.
    fn default_toplevel_binding(&self, symbol: LispObject) -> Option<usize> {
        let mut binding = None;
        for (i, b) in self.specpdl.iter().enumerate().rev() {
            // C: SPECPDL_LET and SPECPDL_LET_DEFAULT only.
            if let SpecBinding::Let {
                symbol: s, kind, ..
            } = b
                && *s == symbol
                && !matches!(kind, LetKind::Local(_))
            {
                binding = Some(i);
            }
        }
        binding
    }

    /// C: `lexbound_p`, src/eval.c — is SYMBOL lexically bound somewhere
    /// up the stack?
    fn lexbound_p(&self, symbol: LispObject) -> bool {
        for b in self.specpdl.iter().rev() {
            if let SpecBinding::Let {
                symbol: s,
                old_value,
                ..
            } = b
                && *s == Qinternal_interpreter_environment
                && old_value.is_cons()
                && !self.assq_no_quit(symbol, *old_value).is_nil()
            {
                return true;
            }
        }
        false
    }

    // ----------------------------------------------------------------
    // Special forms and eval.c primitives (bodies). C: the DEFUNs.
    // ----------------------------------------------------------------

    /// C: `Ffunction` body (also used by `eval_sub` for a non-symbol
    /// function position).
    fn f_function_impl(&mut self, args: LispObject) -> EvalResult {
        let quoted = self.heap.car(args);
        if !self.heap.cdr(args).is_nil() {
            let n = self.flength(args)?;
            return Err(self.xsignal2(Qwrong_number_of_arguments, Qfunction, n));
        }
        if quoted.is_cons() && self.heap.car(quoted) == Qlambda {
            // This is a lambda expression within a lexical environment;
            // return an interpreted closure instead of a simple lambda.
            let mut cdr = self.heap.cdr(quoted);
            let args = self.fcar(cdr)?;
            cdr = self.fcdr(cdr)?;
            let mut docstring = Qnil;
            let mut iform = Qnil;
            if cdr.is_cons() {
                docstring = self.heap.car(cdr);
                if docstring.is_string() {
                    let tmp = self.heap.cdr(cdr);
                    if !tmp.is_nil() {
                        cdr = tmp;
                    } else {
                        // It's not a docstring, it's a return value.
                        docstring = Qnil;
                    }
                } else if docstring.is_cons() && self.heap.car(docstring) == QCdocumentation {
                    // Handle the special (:documentation <form>) to build
                    // the docstring dynamically.
                    let form = self.fcar(self.heap.cdr(docstring))?;
                    docstring = self.eval_sub(form)?;
                    cdr = self.heap.cdr(cdr);
                } else {
                    docstring = Qnil; // Not a docstring after all.
                }
            }
            if cdr.is_cons() {
                iform = self.heap.car(cdr);
                if iform.is_cons() && self.heap.car(iform) == Qinteractive {
                    cdr = self.heap.cdr(cdr);
                } else {
                    iform = Qnil; // Not an interactive-form after all.
                }
            }
            if cdr.is_nil() {
                cdr = self.heap.cons(Qnil, Qnil); // Make sure the body is never empty!
            }
            let env = self.lexenv();
            let make_fn = self.var(Qinternal_make_interpreted_closure_function);
            if env.is_nil() || make_fn.is_nil() {
                self.make_interpreted_closure(args, cdr, env, docstring, iform)
            } else {
                self.funcall(&[make_fn, args, cdr, env, docstring, iform])
            }
        } else {
            // Simply quote the argument.
            Ok(quoted)
        }
    }

    /// C: `Fmake_interpreted_closure`, src/eval.c.
    pub fn make_interpreted_closure(
        &mut self,
        args: LispObject,
        body: LispObject,
        env: LispObject,
        docstring: LispObject,
        iform: LispObject,
    ) -> EvalResult {
        self.check_cons(body)?; // Make sure it's not confused with byte-code!
        self.check_list(args)?;
        self.check_list(iform)?;
        let ifcdr = self.cdr_or_nil(iform);
        let value = if self.cdr_or_nil(ifcdr).is_nil() {
            self.car_or_nil(ifcdr)
        } else {
            let a = self.heap.car(ifcdr);
            let b = self.heap.cdr(ifcdr);
            let v = self.heap.make_vector(2, Qnil);
            self.heap.vector_set(v, 0, a);
            self.heap.vector_set(v, 1, b);
            v
        };
        let mut slots = vec![args, body, env, Qnil, docstring, value];
        // Adjusting the size is indispensable since, as for byte-code
        // objects, we distinguish interactive functions by the presence
        // or absence of the iform slot.
        let size = if !iform.is_nil() {
            6
        } else if !docstring.is_nil() {
            5
        } else {
            3
        };
        slots.truncate(size);
        Ok(self.heap.make_closure(slots))
    }

    /// C: `CAR` — car of a list, nil for nil (C `CAR` signals on
    /// non-lists; these helpers are used only where the argument has
    /// already been checked as a list).
    fn car_or_nil(&self, x: LispObject) -> LispObject {
        if x.is_cons() { self.heap.car(x) } else { Qnil }
    }

    fn cdr_or_nil(&self, x: LispObject) -> LispObject {
        if x.is_cons() { self.heap.cdr(x) } else { Qnil }
    }

    /// C: `defvar` (static helper), src/eval.c.
    fn defvar_impl(
        &mut self,
        sym: LispObject,
        initvalue: LispObject,
        docstring: LispObject,
        eval: bool,
    ) -> EvalResult {
        self.check_symbol(sym)?;
        let tem = self.default_boundp(sym)?;
        // Do it before evaluating the initial value, for self-references.
        self.define_uninitialized_variable(sym, docstring)?;
        if tem.is_nil() {
            let v = if eval {
                self.eval_sub(initvalue)?
            } else {
                initvalue
            };
            self.set_default(sym, v)?;
        } else if let Some(b) = self.default_toplevel_binding(sym) {
            // Check if there is really a global binding rather than just
            // a let binding that shadows the global unboundness of the var.
            let old = match &self.specpdl[b] {
                SpecBinding::Let { old_value, .. } => *old_value,
                _ => unreachable!(),
            };
            if old == Qunbound {
                let v = if eval {
                    self.eval_sub(initvalue)?
                } else {
                    initvalue
                };
                if let SpecBinding::Let { old_value, .. } = &mut self.specpdl[b] {
                    *old_value = v;
                }
            }
        }
        Ok(sym)
    }

    /// C: `Finternal__define_uninitialized_variable`.
    fn define_uninitialized_variable(&mut self, symbol: LispObject, doc: LispObject) -> EvalResult {
        if !self.heap.symbol(symbol).declared_special && self.lexbound_p(symbol) {
            let s = self
                .heap
                .make_string("Defining as dynamic an already lexical var");
            return Err(self.xsignal2(Qerror, s, symbol));
        }
        self.heap.symbol_mut(symbol).declared_special = true;
        if !doc.is_nil() {
            self.fput(symbol, Qvariable_documentation, doc)?;
        }
        // LOADHIST_ATTACH: load history arrives with `load` (Phase 7).
        Ok(Qnil)
    }

    /// C: `Fdefconst_1`.
    fn defconst_1(
        &mut self,
        sym: LispObject,
        initvalue: LispObject,
        docstring: LispObject,
    ) -> EvalResult {
        self.check_symbol(sym)?;
        self.define_uninitialized_variable(sym, docstring)?;
        self.set_default(sym, initvalue)?;
        self.fput(sym, Qrisky_local_variable, Qt)?;
        Ok(sym)
    }

    /// C: `Fdefvaralias`.
    fn defvaralias(
        &mut self,
        new_alias: LispObject,
        base_variable: LispObject,
        docstring: LispObject,
    ) -> EvalResult {
        self.check_symbol(new_alias)?;
        self.check_symbol(base_variable)?;
        if self.symbol_constant_p(new_alias) {
            let name = self.heap.symbol_name(new_alias).to_string();
            return Err(self.error_fmt("Cannot make a constant an alias: %s", &[&name]));
        }
        // Ensure non-circularity.
        let mut s = base_variable;
        loop {
            if s == new_alias {
                return Err(self.xsignal1(Qcyclic_variable_indirection, base_variable));
            }
            match self.heap.symbol(s).redirect {
                Redirect::VarAlias(a) => s = a,
                _ => break,
            }
        }
        match self.heap.symbol(new_alias).redirect {
            Redirect::Forwarded(_) => {
                let name = self.heap.symbol_name(new_alias).to_string();
                return Err(
                    self.error_fmt("Cannot make a built-in variable an alias: %s", &[&name])
                );
            }
            Redirect::Localized(_) => {
                let name = self.heap.symbol_name(new_alias).to_string();
                return Err(self.error_fmt(
                    "Don't know how to make a buffer-local variable an alias: %s",
                    &[&name],
                ));
            }
            Redirect::PlainVal | Redirect::VarAlias(_) => {}
        }
        // If n_a is bound, but b_v is not, set the value of b_v to n_a,
        // so that old-code that affects n_a before the aliasing is setup
        // still works.
        if self.boundp(base_variable)?.is_nil() {
            let v = self.find_symbol_value(new_alias)?;
            self.set_internal(base_variable, v, Qnil, crate::data::Bind::Bind)?;
        } else if !self.boundp(new_alias)?.is_nil() {
            let a = self.find_symbol_value(new_alias)?;
            let b = self.find_symbol_value(base_variable)?;
            if a != b {
                // C: display-warning via format-message. Both are Lisp
                // functions (subr.el, warnings.el) that may not exist;
                // call them only when they do.
                let dw = self.heap.symbol(Qdisplay_warning).function;
                let fm = self.heap.intern("format-message");
                if !dw.is_nil() && !self.heap.symbol(fm).function.is_nil() {
                    let msg = self
                        .heap
                        .make_string("Overwriting value of `%s' by aliasing to `%s'");
                    let formatted = self.funcall(&[fm, msg, new_alias, base_variable])?;
                    let typ = self.heap.list(&[Qdefvaralias, Qlosing_value, new_alias]);
                    self.call2(Qdisplay_warning, typ, formatted)?;
                }
            }
        }
        for b in &self.specpdl {
            if let SpecBinding::Let { symbol, .. } = b
                && *symbol == new_alias
            {
                let name = self.heap.symbol_name(new_alias).to_string();
                return Err(self.error_fmt(
                    "Don't know how to make a let-bound variable an alias: %s",
                    &[&name],
                ));
            }
        }
        if self.heap.symbol(new_alias).trapped_write == TrappedWrite::Trapped {
            self.notify_variable_watchers(new_alias, base_variable, Qdefvaralias, Qnil)?;
        }
        self.heap.symbol_mut(new_alias).declared_special = true;
        self.heap.symbol_mut(base_variable).declared_special = true;
        let tw = self.heap.symbol(base_variable).trapped_write;
        let s = self.heap.symbol_mut(new_alias);
        s.redirect = Redirect::VarAlias(base_variable);
        s.trapped_write = tw;
        // Even if docstring is nil: remove old docstring.
        self.fput(new_alias, Qvariable_documentation, docstring)?;
        Ok(base_variable)
    }

    /// C: `internal_lisp_condition_case`, src/eval.c.
    pub fn condition_case(
        &mut self,
        var: LispObject,
        bodyform: LispObject,
        handlers: LispObject,
    ) -> EvalResult {
        self.check_symbol(var)?;

        let mut success_handler = Qnil;
        let mut clauses: Vec<LispObject> = Vec::new();
        let mut tail = handlers;
        while tail.is_cons() {
            let tem = self.heap.car(tail);
            let valid = tem.is_nil()
                || (tem.is_cons() && {
                    let c = self.heap.car(tem);
                    c.is_symbol() || c.is_cons()
                });
            if !valid {
                // C: Fprin1_to_string (tem, Qt, Qnil) — NOESCAPE = t, so
                // this is princ-style.
                let printed = self.princ_to_string_lossy(tem);
                return Err(self.error_fmt("Invalid condition handler: %s", &[&printed]));
            }
            if tem.is_cons() && self.heap.car(tem) == QCsuccess {
                success_handler = tem;
            } else {
                clauses.push(tem);
            }
            tail = self.heap.cdr(tail);
        }

        // The first clause is the one that should be checked first, so it
        // should be added to the handler stack last.
        let base = self.handler_depth();
        for &clause in clauses.iter().rev() {
            let mut condition = if clause.is_cons() {
                self.heap.car(clause)
            } else {
                Qnil
            };
            if !condition.is_cons() {
                condition = self.heap.list(&[condition]);
            }
            self.push_handler(HandlerKind::ConditionCase {
                conditions: condition,
            });
        }
        let top = self.handler_depth();
        // All our entries were pushed together: they share pdlcount and
        // eval depth (C: what unwind_to_catch restores).
        let (pdlcount, depth) = if top > base {
            let h = self.handler(base);
            (h.pdlcount, h.lisp_eval_depth)
        } else {
            (self.specpdl_index(), self.lisp_eval_depth)
        };

        let result = self.eval_sub(bodyform);
        // Pop our handlers (C: handlerlist = oldhandlerlist).
        self.handlers.truncate(base);

        match result {
            Err(Unwind::Signal {
                error,
                target: Some(t),
            }) if t >= base && t < top => {
                // Handler index t corresponds to clause (top - 1 - t).
                let chosen = clauses[top - 1 - t];
                self.lisp_eval_depth = depth;
                self.with_root(error, |it| it.unbind_to(pdlcount, Qnil))?;
                let handler_body = self.heap.cdr(chosen);
                if var.is_nil() {
                    return self.progn(handler_body);
                }
                self.run_handler_body(var, error, handler_body)
            }
            Err(u) => Err(u),
            Ok(result) => {
                if success_handler.is_nil() {
                    return Ok(result);
                }
                let body = self.heap.cdr(success_handler);
                if var.is_nil() {
                    return self.progn(body);
                }
                self.run_handler_body(var, result, body)
            }
        }
    }

    /// Bind VAR to VAL (lexically when a lexical environment is active)
    /// while evaluating BODY. C: the tail of
    /// `internal_lisp_condition_case` after the setjmp returns.
    fn run_handler_body(
        &mut self,
        var: LispObject,
        val: LispObject,
        body: LispObject,
    ) -> EvalResult {
        let mut handler_var = var;
        let mut val = val;
        let env = self.lexenv();
        if !env.is_nil() {
            let cell = self.heap.cons(var, val);
            val = self.heap.cons(cell, env);
            handler_var = Qinternal_interpreter_environment;
        }
        self.with_unwind(|it| {
            it.specbind(handler_var, val)?;
            it.progn(body)
        })
    }

    /// C: `Fthrow`, src/eval.c — returns the Unwind to propagate.
    pub fn throw(&mut self, tag: LispObject, value: LispObject) -> Unwind {
        if !tag.is_nil() {
            let mut i = self.handler_depth();
            while i > 0 {
                i -= 1;
                match self.handler(i).kind {
                    HandlerKind::CatcherAll => {
                        let v = self.heap.cons(tag, value);
                        return Unwind::Throw {
                            tag,
                            value: v,
                            target: i,
                        };
                    }
                    HandlerKind::Catcher { tag: t } if t == tag => {
                        return Unwind::Throw {
                            tag,
                            value,
                            target: i,
                        };
                    }
                    _ => {}
                }
            }
        }
        self.xsignal2(Qno_catch, tag, value)
    }

    /// C: `internal_catch`, src/eval.c — run BODY (a progn body) inside a
    /// catch for TAG.
    pub fn internal_catch(&mut self, tag: LispObject, body: LispObject) -> EvalResult {
        let idx = self.push_handler(HandlerKind::Catcher { tag });
        let pdlcount = self.handler(idx).pdlcount;
        let depth = self.handler(idx).lisp_eval_depth;
        let r = self.progn(body);
        self.pop_handler(idx);
        match r {
            Err(Unwind::Throw { value, target, .. }) if target == idx => {
                self.lisp_eval_depth = depth;
                self.unbind_to(pdlcount, value)
            }
            other => other,
        }
    }

    /// C: `Fmacroexpand`, src/eval.c.
    pub fn macroexpand(&mut self, form: LispObject, environment: LispObject) -> EvalResult {
        let mut form = form;
        // Every expansion is rooted until the outermost call returns.
        self.with_root_scope(|it| {
            it.push_root(form);
            it.macroexpand_loop(&mut form, environment)
        })
    }

    fn macroexpand_loop(&mut self, form: &mut LispObject, environment: LispObject) -> EvalResult {
        loop {
            // Come back here each time we expand a macro call, in case it
            // expands into another macro call.
            if !form.is_cons() {
                break;
            }
            let mut def = self.heap.car(*form);
            let mut sym = def;
            let mut tem = Qnil;
            // Trace symbols aliases to other symbols until we get a
            // symbol that is not an alias.
            while def.is_symbol() {
                sym = def;
                tem = self.fassq(sym, environment)?;
                if tem.is_nil() {
                    def = self.heap.symbol(sym).function;
                    if !def.is_nil() {
                        continue;
                    }
                }
                break;
            }
            // Right now TEM is the result from SYM in ENVIRONMENT, and if
            // TEM is nil then DEF is SYM's function definition.
            let expander;
            if tem.is_nil() {
                // SYM is not mentioned in ENVIRONMENT. Look at its
                // function definition.
                def = self.autoload_do_load(def, sym, Qmacro)?;
                if !def.is_cons() {
                    break; // Not defined or definition not suitable.
                }
                if self.heap.car(def) != Qmacro {
                    break;
                }
                expander = self.heap.cdr(def);
            } else {
                expander = self.heap.cdr(tem);
                if expander.is_nil() {
                    break;
                }
            }
            let args = self.heap.cdr(*form);
            let newform = self.apply1(expander, args)?;
            if newform == *form {
                break;
            }
            *form = newform;
            // Root the new form too (the scope opened by `macroexpand`
            // drops all of them at once).
            self.push_root(newform);
        }
        Ok(*form)
    }

    /// C: `Fautoload_do_load`, src/eval.c.
    pub fn autoload_do_load(
        &mut self,
        fundef: LispObject,
        funname: LispObject,
        macro_only: LispObject,
    ) -> EvalResult {
        if !fundef.is_cons() || self.heap.car(fundef) != Qautoload {
            return Ok(fundef);
        }
        let kind = self.fnth(4, fundef)?;
        if macro_only == Qmacro && !(kind == Qt || kind == Qmacro) {
            return Ok(fundef);
        }
        self.check_symbol(funname)?;
        // If `macro_only' is set and fundef isn't a macro, assume this
        // autoload to be a "best-effort" (e.g. to try and find a
        // compiler macro), so don't signal an error if autoloading fails.
        let ignore_errors = if kind == Qt || kind == Qmacro {
            Qnil
        } else {
            macro_only
        };
        let file = self.fcar(self.heap.cdr(fundef))?;
        self.load_with_autoload_queue(file, ignore_errors, Qt, Qnil, Qt)?;

        if funname.is_nil() || !ignore_errors.is_nil() {
            return Ok(Qnil);
        }
        let fun = self.indirect_function(funname);
        if !self.fequal(fun, fundef)?.is_nil() {
            let name = self.heap.symbol_name(funname).to_string();
            // C names the file from Vload_history; we use the autoload's.
            let fname = if file.is_string() {
                String::from_utf8_lossy(self.heap.string(file).bytes()).into_owned()
            } else {
                String::new()
            };
            return Err(self.error_fmt(
                "Autoloading file %s failed to define function %s",
                &[&fname, &name],
            ));
        }
        Ok(fun)
    }

    /// C: `load_with_autoload_queue`, src/eval.c (the autoload-queue
    /// undo machinery is not yet ported; a failed autoload leaves any
    /// partial definitions in place).
    fn load_with_autoload_queue(
        &mut self,
        file: LispObject,
        noerror: LispObject,
        nomessage: LispObject,
        nosuffix: LispObject,
        must_suffix: LispObject,
    ) -> EvalResult {
        self.load(file, noerror, nomessage, nosuffix, must_suffix)
    }

    /// C: `run_hook_with_args`, src/eval.c. ARGS[0] is the hook symbol.
    pub fn run_hook_with_args(
        &mut self,
        args: &[LispObject],
        funcall: fn(&mut Interp, &[LispObject]) -> EvalResult,
    ) -> EvalResult {
        // C: if Vrun_hooks is nil we are dying or initializing; it is
        // always the symbol `run-hooks` here.
        let sym = args[0];
        let val = self.find_symbol_value(sym)?;
        if val == Qunbound || val.is_nil() {
            return Ok(Qnil);
        }
        let mut call_args = args.to_vec();
        if !val.is_cons() || self.functionp(val) {
            call_args[0] = val;
            return funcall(self, &call_args);
        }
        let mut ret = Qnil;
        let mut val = val;
        self.with_root(val, |it| {
            while val.is_cons() && ret.is_nil() {
                let f = it.heap.car(val);
                if f == Qt {
                    // t indicates this hook has a local binding; it means
                    // to run the global binding too.
                    let global_vals = it.default_value(sym)?;
                    if global_vals.is_nil() {
                        val = it.heap.cdr(val);
                        continue;
                    }
                    if !global_vals.is_cons() || it.heap.car(global_vals) == Qlambda {
                        call_args[0] = global_vals;
                        ret = funcall(it, &call_args)?;
                    } else {
                        ret = it.with_root(global_vals, |it| {
                            let mut g = global_vals;
                            let mut ret = ret;
                            while g.is_cons() && ret.is_nil() {
                                let f = it.heap.car(g);
                                // In a global value, t should not occur. If
                                // it does, we must ignore it to avoid an
                                // endless loop.
                                if f != Qt {
                                    call_args[0] = f;
                                    ret = funcall(it, &call_args)?;
                                }
                                g = it.heap.cdr(g);
                            }
                            Ok::<LispObject, Unwind>(ret)
                        })?;
                    }
                } else {
                    call_args[0] = f;
                    ret = funcall(it, &call_args)?;
                }
                val = it.heap.cdr(val);
            }
            Ok(ret)
        })
    }

    /// C: `Ffunc_arity` + `lambda_arity`, src/eval.c.
    pub fn func_arity(&mut self, function: LispObject) -> EvalResult {
        let original = function;
        loop {
            let mut function = original;
            if function.is_symbol() && !function.is_nil() {
                function = self.heap.symbol(function).function;
                if function.is_symbol() {
                    function = self.indirect_function(function);
                }
            }
            if function.is_cons() && self.heap.car(function) == Qmacro {
                function = self.heap.cdr(function);
            }
            if let Some(subr) = self.heap.subr(function).copied() {
                return Ok(self.subr_arity_of(subr));
            } else if self.heap.is_closure(function) {
                return self.lambda_arity(function);
            } else {
                if function.is_nil() {
                    return Err(self.xsignal1(Qvoid_function, original));
                }
                if !function.is_cons() {
                    return Err(self.xsignal1(Qinvalid_function, original));
                }
                let funcar = self.heap.car(function);
                if !funcar.is_symbol() {
                    return Err(self.xsignal1(Qinvalid_function, original));
                }
                if funcar == Qlambda {
                    return self.lambda_arity(function);
                } else if funcar == Qautoload {
                    self.autoload_do_load(function, original, Qnil)?;
                    continue;
                } else {
                    return Err(self.xsignal1(Qinvalid_function, original));
                }
            }
        }
    }

    /// C: `Fsubr_arity`'s value for SUBR.
    pub fn subr_arity_of(&mut self, subr: Subr) -> LispObject {
        let max = if subr.max_args == MANY {
            Qmany
        } else if subr.max_args == UNEVALLED {
            Qunevalled
        } else {
            LispObject::from_fixnum(subr.max_args as i64)
        };
        let min = LispObject::from_fixnum(subr.min_args as i64);
        self.heap.cons(min, max)
    }

    fn lambda_arity(&mut self, fun: LispObject) -> EvalResult {
        let mut syms_left;
        if fun.is_cons() {
            syms_left = self.heap.cdr(fun);
            if syms_left.is_cons() {
                syms_left = self.heap.car(syms_left);
            } else {
                return Err(self.xsignal1(Qinvalid_function, fun));
            }
        } else {
            syms_left = self.heap.vector_ref(fun, CLOSURE_ARGLIST);
            if let Some(at) = syms_left.as_fixnum() {
                // C: get_byte_code_arity — the packed NNNNNNNRMMMMMMM
                // argument descriptor of a byte-code function.
                let rest = at & 128 != 0;
                let mandatory = at & 127;
                let nonrest = at >> 8;
                let max = if rest {
                    Qmany
                } else {
                    LispObject::from_fixnum(nonrest)
                };
                return Ok(self.heap.cons(LispObject::from_fixnum(mandatory), max));
            }
        }
        let mut minargs = 0i64;
        let mut maxargs = 0i64;
        let mut optional = false;
        while syms_left.is_cons() {
            let next = self.heap.car(syms_left);
            if !next.is_symbol() {
                return Err(self.xsignal1(Qinvalid_function, fun));
            }
            if next == Qand_rest {
                let min = LispObject::from_fixnum(minargs);
                return Ok(self.heap.cons(min, Qmany));
            } else if next == Qand_optional {
                optional = true;
            } else {
                if !optional {
                    minargs += 1;
                }
                maxargs += 1;
            }
            syms_left = self.heap.cdr(syms_left);
        }
        if !syms_left.is_nil() {
            return Err(self.xsignal1(Qinvalid_function, fun));
        }
        let min = LispObject::from_fixnum(minargs);
        let max = LispObject::from_fixnum(maxargs);
        Ok(self.heap.cons(min, max))
    }

    /// C: `Fcommandp`, src/eval.c.
    pub fn commandp(
        &mut self,
        function: LispObject,
        for_call_interactively: LispObject,
    ) -> EvalResult {
        let mut fun = self.indirect_function(function);
        if fun.is_nil() {
            return Ok(Qnil);
        }
        let mut genfun = false;
        if self.heap.subr(fun).is_some() {
            // Emacs primitives are interactive if their DEFUN specifies an
            // interactive spec; none of the ported primitives do.
        } else if self.heap.is_closure(fun) {
            let size = self.heap.pvsize(fun).unwrap_or(0);
            if size > CLOSURE_INTERACTIVE {
                return Ok(Qt);
            } else if size > CLOSURE_DOC_STRING {
                let doc = self.heap.vector_ref(fun, CLOSURE_DOC_STRING);
                // An invalid "docstring" is a sign that we have an OClosure.
                genfun = !(doc.is_nil() || self.valid_docstring_p(doc));
            }
        } else if fun.is_string() || self.heap.is_plain_vector(fun) {
            // Strings and vectors are keyboard macros.
            return Ok(if for_call_interactively.is_nil() {
                Qt
            } else {
                Qnil
            });
        } else if !fun.is_cons() {
            return Ok(Qnil);
        } else {
            let funcar = self.heap.car(fun);
            if funcar == Qautoload {
                let tail = self.heap.cdr(fun);
                let t1 = self.fcdr(tail)?;
                let t2 = self.fcdr(t1)?;
                let c3 = self.fcar(t2)?;
                if !c3.is_nil() {
                    return Ok(Qt);
                }
            } else {
                let body = self.cdr_or_nil(self.heap.cdr(fun));
                if funcar != Qlambda {
                    return Ok(Qnil);
                }
                return Ok(if self.fassq(Qinteractive, body)?.is_nil() {
                    Qnil
                } else {
                    Qt
                });
            }
        }
        // Check an `interactive-form' property if present.
        fun = function;
        while fun.is_symbol() {
            let tmp = self.fget(fun, Qinteractive_form)?;
            if !tmp.is_nil() {
                return Err(self.error("Found an 'interactive-form' property!"));
            }
            fun = self.heap.symbol(fun).function;
        }
        if genfun {
            let iform = self.call1(Qinteractive_form, fun)?;
            Ok(if iform.is_nil() { Qnil } else { Qt })
        } else {
            Ok(Qnil)
        }
    }

    /// C: `VALID_DOCSTRING_P`, src/lisp.h.
    pub fn valid_docstring_p(&self, doc: LispObject) -> bool {
        doc.is_string()
            || doc.is_fixnum()
            || (doc.is_cons() && self.heap.car(doc).is_fixnum() && self.heap.cdr(doc).is_fixnum())
    }
}

// --------------------------------------------------------------------
// DEFUN wrappers.
// --------------------------------------------------------------------

crate::defspecial! {
    /// C: `For`.
    S_OR = "or", min 0;
    fn f_or(it, args) -> EvalResult {
        let mut args = args;
        let mut val = Qnil;
        while args.is_cons() {
            let arg = it.heap.car(args);
            args = it.heap.cdr(args);
            val = it.eval_sub(arg)?;
            if !val.is_nil() {
                break;
            }
        }
        Ok(val)
    }
}

crate::defspecial! {
    /// C: `Fand`.
    S_AND = "and", min 0;
    fn f_and(it, args) -> EvalResult {
        let mut args = args;
        let mut val = Qt;
        while args.is_cons() {
            let arg = it.heap.car(args);
            args = it.heap.cdr(args);
            val = it.eval_sub(arg)?;
            if val.is_nil() {
                break;
            }
        }
        Ok(val)
    }
}

crate::defspecial! {
    /// C: `Fif`.
    S_IF = "if", min 2;
    fn f_if(it, args) -> EvalResult {
        let cond = it.eval_sub(it.heap.car(args))?;
        let rest = it.heap.cdr(args);
        if !cond.is_nil() {
            let then = it.fcar(rest)?;
            return it.eval_sub(then);
        }
        let elses = it.fcdr(rest)?;
        it.progn(elses)
    }
}

crate::defspecial! {
    /// C: `Fcond`.
    S_COND = "cond", min 0;
    fn f_cond(it, args) -> EvalResult {
        let mut args = args;
        let mut val = args;
        while args.is_cons() {
            let clause = it.heap.car(args);
            let test = it.fcar(clause)?;
            val = it.eval_sub(test)?;
            if !val.is_nil() {
                let body = it.heap.cdr(clause);
                if !body.is_nil() {
                    val = it.progn(body)?;
                }
                break;
            }
            args = it.heap.cdr(args);
        }
        Ok(val)
    }
}

crate::defspecial! {
    /// C: `Fprogn`.
    S_PROGN = "progn", min 0;
    fn f_progn(it, body) -> EvalResult {
        it.progn(body)
    }
}

crate::defspecial! {
    /// C: `Fprog1`.
    S_PROG1 = "prog1", min 1;
    fn f_prog1(it, args) -> EvalResult {
        let val = it.eval_sub(it.heap.car(args))?;
        it.with_root(val, |it| it.progn(it.heap.cdr(args)))?;
        Ok(val)
    }
}

crate::defspecial! {
    /// C: `Fsetq`.
    S_SETQ = "setq", min 0;
    fn f_setq(it, args) -> EvalResult {
        let mut val = args;
        let mut tail = args;
        let mut nargs: i64 = 0;
        while tail.is_cons() {
            let sym = it.heap.car(tail);
            tail = it.heap.cdr(tail);
            if !tail.is_cons() {
                let n = LispObject::from_fixnum(nargs + 1);
                return Err(it.xsignal2(Qwrong_number_of_arguments, Qsetq, n));
            }
            let arg = it.heap.car(tail);
            tail = it.heap.cdr(tail);
            val = it.eval_sub(arg)?;
            // Like for eval_sub, we do not check declared_special here since
            // it's been done when let-binding.
            let lex_binding = if sym.is_symbol() {
                it.assq_no_quit(sym, it.lexenv())
            } else {
                Qnil
            };
            if !lex_binding.is_nil() {
                it.heap.set_cdr(lex_binding, val); // SYM is lexically bound.
            } else {
                it.set(sym, val)?; // SYM is dynamically bound.
            }
            nargs += 2;
        }
        Ok(val)
    }
}

crate::defspecial! {
    /// C: `Fquote`.
    S_QUOTE = "quote", min 1;
    fn f_quote(it, args) -> EvalResult {
        if !it.heap.cdr(args).is_nil() {
            let n = it.flength(args)?;
            return Err(it.xsignal2(Qwrong_number_of_arguments, Qquote, n));
        }
        Ok(it.heap.car(args))
    }
}

crate::defspecial! {
    /// C: `Ffunction`.
    S_FUNCTION = "function", min 1;
    fn f_function(it, args) -> EvalResult {
        it.f_function_impl(args)
    }
}

crate::defsubr! {
    /// C: `Fmake_interpreted_closure`.
    S_MAKE_INTERPRETED_CLOSURE = "make-interpreted-closure", min 3;
    fn f_make_interpreted_closure(it, args, body, env, docstring, iform) -> EvalResult {
        it.make_interpreted_closure(args, body, env, docstring, iform)
    }
}

crate::defsubr! {
    /// C: `Fdefvaralias`.
    S_DEFVARALIAS = "defvaralias", min 2;
    fn f_defvaralias(it, new_alias, base_variable, docstring) -> EvalResult {
        it.defvaralias(new_alias, base_variable, docstring)
    }
}

crate::defsubr! {
    /// C: `Fdefault_toplevel_value`.
    S_DEFAULT_TOPLEVEL_VALUE = "default-toplevel-value", min 1;
    fn f_default_toplevel_value(it, symbol) -> EvalResult {
        let value = match it.default_toplevel_binding(symbol) {
            Some(b) => match &it.specpdl[b] {
                SpecBinding::Let { old_value, .. } => *old_value,
                _ => unreachable!(),
            },
            None => it.default_value_raw(symbol)?,
        };
        if value != Qunbound {
            Ok(value)
        } else {
            Err(it.xsignal1(Qvoid_variable, symbol))
        }
    }
}

crate::defsubr! {
    /// C: `Fset_default_toplevel_value`.
    S_SET_DEFAULT_TOPLEVEL_VALUE = "set-default-toplevel-value", min 2;
    fn f_set_default_toplevel_value(it, symbol, value) -> EvalResult {
        match it.default_toplevel_binding(symbol) {
            Some(b) => {
                if let SpecBinding::Let { old_value, .. } = &mut it.specpdl[b] {
                    *old_value = value;
                }
            }
            None => {
                it.set_default(symbol, value)?;
            }
        }
        Ok(Qnil)
    }
}

crate::defsubr! {
    /// C: `Finternal__define_uninitialized_variable`.
    S_INTERNAL_DEFINE_UNINITIALIZED_VARIABLE = "internal--define-uninitialized-variable", min 1;
    fn f_internal_define_uninitialized_variable(it, symbol, doc) -> EvalResult {
        it.define_uninitialized_variable(symbol, doc)
    }
}

crate::defspecial! {
    /// C: `Fdefvar`.
    S_DEFVAR = "defvar", min 1;
    fn f_defvar(it, args) -> EvalResult {
        let sym = it.heap.car(args);
        let tail = it.heap.cdr(args);
        it.check_symbol(sym)?;
        if !tail.is_nil() {
            let t1 = it.heap.cdr(tail);
            if !t1.is_nil() && !it.heap.cdr(t1).is_nil() {
                return Err(it.error("Too many arguments"));
            }
            let exp = it.heap.car(tail);
            let doc = it.car_or_nil(t1);
            it.defvar_impl(sym, exp, doc, true)
        } else if !it.lexenv().is_nil() && !it.heap.symbol(sym).declared_special {
            // A simple (defvar foo) with lexical scoping does "nothing"
            // except declare that var to be dynamically scoped *locally*
            // (i.e. within the current file or let-block).
            let env = it.lexenv();
            let new = it.heap.cons(sym, env);
            it.set_lexenv(new);
            Ok(sym)
        } else {
            // Simple (defvar <var>) should not count as a definition at all.
            Ok(sym)
        }
    }
}

crate::defsubr! {
    /// C: `Fdefvar_1`.
    S_DEFVAR_1 = "defvar-1", min 2;
    fn f_defvar_1(it, sym, initvalue, docstring) -> EvalResult {
        it.defvar_impl(sym, initvalue, docstring, false)
    }
}

crate::defspecial! {
    /// C: `Fdefconst`.
    S_DEFCONST = "defconst", min 2;
    fn f_defconst(it, args) -> EvalResult {
        let sym = it.heap.car(args);
        it.check_symbol(sym)?;
        let rest = it.heap.cdr(args);
        let mut docstring = Qnil;
        let dd = it.heap.cdr(rest);
        if !dd.is_nil() {
            if !it.heap.cdr(dd).is_nil() {
                return Err(it.error("Too many arguments"));
            }
            docstring = it.heap.car(dd);
        }
        let tem = it.eval_sub(it.heap.car(rest))?;
        it.defconst_1(sym, tem, docstring)
    }
}

crate::defsubr! {
    /// C: `Fdefconst_1`.
    S_DEFCONST_1 = "defconst-1", min 2;
    fn f_defconst_1(it, sym, initvalue, docstring) -> EvalResult {
        it.defconst_1(sym, initvalue, docstring)
    }
}

crate::defsubr! {
    /// C: `Fmake_var_non_special` ("internal-make-var-non-special").
    S_INTERNAL_MAKE_VAR_NON_SPECIAL = "internal-make-var-non-special", min 1;
    fn f_internal_make_var_non_special(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        it.heap.symbol_mut(symbol).declared_special = false;
        Ok(Qnil)
    }
}

crate::defspecial! {
    /// C: `FletX` (`let*`).
    S_LETX = "let*", min 1;
    fn f_letx(it, args) -> EvalResult {
        let lexenv = it.lexenv();
        let varlist = it.heap.car(args);
        it.with_unwind(|it| {
            let mut tail = varlist;
            let mut iter = lisp_core::TailIter::new(varlist);
            while let Some(t) = iter.step(&it.heap) {
                tail = t;
                let elt = it.heap.car(tail);
                let (var, val);
                if elt.is_symbol() {
                    var = elt;
                    val = Qnil;
                } else {
                    var = it.fcar(elt)?;
                    let c = it.heap.cdr(elt);
                    if !it.fcdr(c)?.is_nil() {
                        return Err(it.signal_error("`let' bindings can have only one value-form", elt));
                    }
                    let vf = it.fcar(c)?;
                    val = it.eval_sub(vf)?;
                }
                if !var.is_symbol() {
                    return Err(it.wrong_type_argument(Qsymbolp, var));
                }
                let cur_env = it.lexenv();
                if !lexenv.is_nil()
                    && !it.heap.symbol(var).declared_special
                    && it.memq_no_quit(var, cur_env).is_nil()
                {
                    // Lexically bind VAR by adding it to the interpreter's
                    // binding alist.
                    let cell = it.heap.cons(var, val);
                    let newenv = it.heap.cons(cell, cur_env);
                    if cur_env == lexenv {
                        // Save the old lexical environment on the specpdl
                        // stack, but only for the first lexical binding.
                        it.specbind(Qinternal_interpreter_environment, newenv)?;
                    } else {
                        it.set_lexenv(newenv);
                    }
                } else {
                    it.specbind(var, val)?;
                }
            }
            if iter.cycle {
                return Err(it.circular_list(iter.tail));
            }
            let _ = tail;
            it.check_list_end(iter.tail, varlist)?;
            it.progn(it.heap.cdr(args))
        })
    }
}

crate::defspecial! {
    /// C: `Flet`.
    S_LET = "let", min 1;
    fn f_let(it, args) -> EvalResult {
        // The temporaries' roots and the bindings are both dropped on every
        // exit.
        it.with_unwind(|it| it.with_root_scope(|it| f_let_body(it, args)))
    }
}

fn f_let_body(it: &mut Interp, args: LispObject) -> EvalResult {
    let varlist = it.heap.car(args);
    let varlist_len = it.list_length(varlist)?;

    // Compute the values and store them in `temps' (rooted).
    let mut temps: Vec<LispObject> = Vec::with_capacity(varlist_len);
    let mut vl = varlist;
    while temps.len() < varlist_len && vl.is_cons() {
        let elt = it.heap.car(vl);
        vl = it.heap.cdr(vl);
        let v = if elt.is_symbol() {
            Qnil
        } else {
            let c = it.fcdr(elt)?;
            if !it.fcdr(c)?.is_nil() {
                return Err(it.signal_error("`let' bindings can have only one value-form", elt));
            }
            let vf = it.fcar(c)?;
            it.eval_sub(vf)?
        };
        it.push_root(v);
        temps.push(v);
    }

    let mut lexenv = it.lexenv();
    let mut vl = varlist;
    for &tem in &temps {
        if !vl.is_cons() {
            break;
        }
        let elt = it.heap.car(vl);
        vl = it.heap.cdr(vl);
        let var = if elt.is_symbol() { elt } else { it.fcar(elt)? };
        if !var.is_symbol() {
            return Err(it.wrong_type_argument(Qsymbolp, var));
        }
        let cur_env = it.lexenv();
        if !lexenv.is_nil()
            && !it.heap.symbol(var).declared_special
            && it.memq_no_quit(var, cur_env).is_nil()
        {
            // Lexically bind VAR by adding it to the lexenv alist.
            let cell = it.heap.cons(var, tem);
            lexenv = it.heap.cons(cell, lexenv);
        } else {
            // Dynamically bind VAR.
            it.specbind(var, tem)?;
        }
    }
    if lexenv != it.lexenv() {
        // Instantiate a new lexical environment.
        it.specbind(Qinternal_interpreter_environment, lexenv)?;
    }
    it.progn(it.heap.cdr(args))
}

crate::defspecial! {
    /// C: `Fwhile`.
    S_WHILE = "while", min 1;
    fn f_while(it, args) -> EvalResult {
        let test = it.heap.car(args);
        let body = it.heap.cdr(args);
        while !it.eval_sub(test)?.is_nil() {
            it.progn(body)?;
        }
        Ok(Qnil)
    }
}

crate::defsubr! {
    /// C: `Fmacroexpand`.
    S_MACROEXPAND = "macroexpand", min 1;
    fn f_macroexpand(it, form, environment) -> EvalResult {
        it.macroexpand(form, environment)
    }
}

crate::defspecial! {
    /// C: `Fcatch`.
    S_CATCH = "catch", min 1;
    fn f_catch(it, args) -> EvalResult {
        let tag = it.eval_sub(it.heap.car(args))?;
        it.internal_catch(tag, it.heap.cdr(args))
    }
}

crate::defsubr! {
    /// C: `Fthrow`.
    S_THROW = "throw", min 2;
    fn f_throw(it, tag, value) -> EvalResult {
        Err(it.throw(tag, value))
    }
}

crate::defspecial! {
    /// C: `Funwind_protect`.
    S_UNWIND_PROTECT = "unwind-protect", min 1;
    fn f_unwind_protect(it, args) -> EvalResult {
        it.with_unwind(|it| {
            it.record_unwind_forms(it.heap.cdr(args));
            it.eval_sub(it.heap.car(args))
        })
    }
}

crate::defspecial! {
    /// C: `Fcondition_case`.
    S_CONDITION_CASE = "condition-case", min 2;
    fn f_condition_case(it, args) -> EvalResult {
        let var = it.heap.car(args);
        let rest = it.heap.cdr(args);
        let bodyform = it.heap.car(rest);
        let handlers = it.heap.cdr(rest);
        it.condition_case(var, bodyform, handlers)
    }
}

crate::defsubr! {
    /// C: `Fhandler_bind_1`.
    S_HANDLER_BIND_1 = "handler-bind-1", min 1;
    fn f_handler_bind_1(it, &rest args) -> EvalResult {
        let nargs = args.len();
        let bodyfun = args[0];
        if nargs.is_multiple_of(2) {
            return Err(it.error("Trailing CONDITIONS without HANDLER in `handler-bind`"));
        }
        let base = it.handler_depth();
        let mut count = 0usize;
        // C: for (ptrdiff_t i = nargs - 2; i > 0; i -= 2) — signed.
        let mut i = nargs as i64 - 2;
        while i > 0 {
            let conditions = args[i as usize];
            let handler = args[i as usize + 1];
            if !conditions.is_nil() {
                let conditions = if conditions.is_cons() {
                    conditions
                } else {
                    it.heap.list(&[conditions])
                };
                it.push_handler(HandlerKind::HandlerBind {
                    conditions,
                    handler,
                    skip: count,
                });
                count += 1;
            }
            i -= 2;
        }
        let ret = it.call0(bodyfun);
        it.handlers.truncate(base);
        ret
    }
}

crate::defsubr! {
    /// C: `Fsignal`.
    S_SIGNAL = "signal", min 2;
    fn f_signal(it, error_symbol, data) -> EvalResult {
        Err(it.xsignal(error_symbol, data))
    }
}

crate::defsubr! {
    /// C: `Fcommandp`.
    S_COMMANDP = "commandp", min 1;
    fn f_commandp(it, function, for_call_interactively) -> EvalResult {
        it.commandp(function, for_call_interactively)
    }
}

crate::defsubr! {
    /// C: `Fautoload`.
    S_AUTOLOAD = "autoload", min 2;
    fn f_autoload(it, function, file, docstring, interactive, typ) -> EvalResult {
        it.check_symbol(function)?;
        it.check_string(file)?;
        // If function is defined and not as an autoload, don't override.
        let cur = it.heap.symbol(function).function;
        if !cur.is_nil() && !(cur.is_cons() && it.heap.car(cur) == Qautoload) {
            return Ok(Qnil);
        }
        let def = it
            .heap
            .list(&[Qautoload, file, docstring, interactive, typ]);
        it.defalias(function, def, Qnil)
    }
}

crate::defsubr! {
    /// C: `Fautoload_do_load`.
    S_AUTOLOAD_DO_LOAD = "autoload-do-load", min 1;
    fn f_autoload_do_load(it, fundef, funname, macro_only) -> EvalResult {
        it.autoload_do_load(fundef, funname, macro_only)
    }
}

crate::defsubr! {
    /// C: `Feval`.
    S_EVAL = "eval", min 1;
    fn f_eval(it, form, lexical) -> EvalResult {
        it.eval(form, lexical)
    }
}

crate::defsubr! {
    /// C: `Fapply`.
    S_APPLY = "apply", min 1;
    fn f_apply(it, &rest a) -> EvalResult {
        it.fapply(a)
    }
}

crate::defsubr! {
    /// C: `Ffuncall`.
    S_FUNCALL = "funcall", min 1;
    fn f_funcall(it, &rest a) -> EvalResult {
        it.funcall(a)
    }
}

fn funcall_nil(it: &mut Interp, args: &[LispObject]) -> EvalResult {
    it.funcall(args)?;
    Ok(Qnil)
}

fn funcall_not(it: &mut Interp, args: &[LispObject]) -> EvalResult {
    Ok(if it.funcall(args)?.is_nil() { Qt } else { Qnil })
}

fn run_hook_wrapped_funcall(it: &mut Interp, args: &[LispObject]) -> EvalResult {
    let mut a = args.to_vec();
    a.swap(0, 1);
    it.funcall(&a)
}

crate::defsubr! {
    /// C: `Frun_hooks`.
    S_RUN_HOOKS = "run-hooks", min 0;
    fn f_run_hooks(it, &rest a) -> EvalResult {
        for &hook in a {
            it.run_hook_with_args(&[hook], funcall_nil)?;
        }
        Ok(Qnil)
    }
}

impl Interp {
    /// C: `run_hook`, src/eval.c — `(run-hooks HOOK)`.
    pub fn run_hook(&mut self, hook: LispObject) -> EvalResult {
        self.run_hook_with_args(&[hook], funcall_nil)
    }

    /// C: `CALLN (Frun_hook_with_args, HOOK, ARGS...)`.
    pub fn run_hook_with_args_list(&mut self, hook: LispObject, args: &[LispObject]) -> EvalResult {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push(hook);
        v.extend_from_slice(args);
        self.run_hook_with_args(&v, funcall_nil)
    }

    /// C: `CALLN (Frun_hook_with_args_until_failure, HOOK, ARGS...)`.
    pub fn run_hook_with_args_until_failure_list(
        &mut self,
        hook: LispObject,
        args: &[LispObject],
    ) -> EvalResult {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push(hook);
        v.extend_from_slice(args);
        f_run_hook_with_args_until_failure(self, &v)
    }
}

crate::defsubr! {
    /// C: `Frun_hook_with_args`.
    S_RUN_HOOK_WITH_ARGS = "run-hook-with-args", min 1;
    fn f_run_hook_with_args(it, &rest a) -> EvalResult {
        it.run_hook_with_args(a, funcall_nil)
    }
}

crate::defsubr! {
    /// C: `Frun_hook_with_args_until_success`.
    S_RUN_HOOK_WITH_ARGS_UNTIL_SUCCESS = "run-hook-with-args-until-success", min 1;
    fn f_run_hook_with_args_until_success(it, &rest a) -> EvalResult {
        it.run_hook_with_args(a, |it, args| it.funcall(args))
    }
}

crate::defsubr! {
    /// C: `Frun_hook_with_args_until_failure`.
    S_RUN_HOOK_WITH_ARGS_UNTIL_FAILURE = "run-hook-with-args-until-failure", min 1;
    fn f_run_hook_with_args_until_failure(it, &rest a) -> EvalResult {
        Ok(if it.run_hook_with_args(a, funcall_not)?.is_nil() {
            Qt
        } else {
            Qnil
        })
    }
}

crate::defsubr! {
    /// C: `Frun_hook_wrapped`.
    S_RUN_HOOK_WRAPPED = "run-hook-wrapped", min 2;
    fn f_run_hook_wrapped(it, &rest a) -> EvalResult {
        it.run_hook_with_args(a, run_hook_wrapped_funcall)
    }
}

crate::defsubr! {
    /// C: `Ffunctionp`.
    S_FUNCTIONP = "functionp", min 1;
    fn f_functionp(it, object) -> EvalResult {
        Ok(if it.functionp(object) { Qt } else { Qnil })
    }
}

crate::defsubr! {
    /// C: `Ffunc_arity`.
    S_FUNC_ARITY = "func-arity", min 1;
    fn f_func_arity(it, function) -> EvalResult {
        it.func_arity(function)
    }
}

crate::defsubr! {
    /// C: `Fspecial_variable_p`.
    S_SPECIAL_VARIABLE_P = "special-variable-p", min 1;
    fn f_special_variable_p(it, symbol) -> EvalResult {
        it.check_symbol(symbol)?;
        Ok(if it.heap.symbol(symbol).declared_special {
            Qt
        } else {
            Qnil
        })
    }
}

crate::defsubr! {
    /// C: `Ffuncall_with_delayed_message` — the timer is display machinery;
    /// in batch the message would never show, so this is `funcall`.
    S_FUNCALL_WITH_DELAYED_MESSAGE = "funcall-with-delayed-message", min 3;
    fn f_funcall_with_delayed_message(it, timeout, message, function) -> EvalResult {
        if !it.numberp(timeout) {
            return Err(it.wrong_type_argument(Qnumberp, timeout));
        }
        it.check_string(message)?;
        it.funcall(&[function])
    }
}

/// C: `syms_of_eval`.
pub fn syms_of_eval(it: &mut Interp) {
    it.defvar_int(Qmax_lisp_eval_depth, 1600);
    it.defvar_int(Qlisp_eval_depth_reserve, 200);
    it.defvar_lisp(Qquit_flag, Qnil);
    it.defvar_lisp(Qinhibit_quit, Qnil);
    it.defvar_lisp(Qinhibit_debugger, Qnil);
    it.defvar_lisp(Qdebug_on_error, Qnil);
    it.defvar_lisp(Qdebug_ignored_errors, Qnil);
    it.defvar_bool(Qdebug_on_quit, false);
    it.defvar_bool(Qdebug_on_next_call, false);
    let v = it.heap.intern("backtrace-on-redisplay-error");
    it.defvar_bool(v, false);
    let v = it.heap.intern("debugger-may-continue");
    it.defvar_bool(v, true);
    let v = it.heap.intern("debugger-stack-frame-as-list");
    it.defvar_bool(v, false);
    it.defvar_lisp(Qdebugger, Qdebug_early);
    it.defvar_lisp(Qsignal_hook_function, Qnil);
    it.defvar_lisp(Qdebug_on_signal, Qnil);
    let v = it.heap.intern("backtrace-on-error-noninteractive");
    it.defvar_bool(v, true);
    it.defvar_int(Qinternal_when_entered_debugger, -1);
    it.defvar_lisp(Qinternal_interpreter_environment, Qnil);
    // Don't export this variable to Elisp, so no one can mess with it.
    let oa = it.heap.initial_obarray();
    it.heap.unintern(Qinternal_interpreter_environment, oa);
    it.defvar_lisp(Qinternal_make_interpreted_closure_function, Qnil);
    // Vmacroexp__dynvars is a DEFVAR_LISP in macroexp.el's C counterpart
    // (syms_of_eval reads it; it is defined in lisp/emacs-lisp/macroexp.el
    // as a defvar). Give it a value so the macro path can read it.
    it.defvar_lisp(Qmacroexp__dynvars, Qnil);
    // lexical-binding (DEFVAR_LISP in lread.c).
    it.defvar_lisp(Qlexical_binding, Qnil);
    // C: Fmake_variable_buffer_local (Qlexical_binding) in syms_of_lread.
    it.make_variable_buffer_local(Qlexical_binding)
        .expect("make lexical-binding buffer-local");

    it.register_subrs(&[
        S_OR,
        S_AND,
        S_IF,
        S_COND,
        S_PROGN,
        S_PROG1,
        S_SETQ,
        S_QUOTE,
        S_FUNCTION,
        S_MAKE_INTERPRETED_CLOSURE,
        S_DEFAULT_TOPLEVEL_VALUE,
        S_SET_DEFAULT_TOPLEVEL_VALUE,
        S_DEFVAR,
        S_DEFVAR_1,
        S_DEFVARALIAS,
        S_DEFCONST,
        S_DEFCONST_1,
        S_INTERNAL_DEFINE_UNINITIALIZED_VARIABLE,
        S_INTERNAL_MAKE_VAR_NON_SPECIAL,
        S_LET,
        S_LETX,
        S_WHILE,
        S_FUNCALL_WITH_DELAYED_MESSAGE,
        S_MACROEXPAND,
        S_CATCH,
        S_THROW,
        S_UNWIND_PROTECT,
        S_CONDITION_CASE,
        S_HANDLER_BIND_1,
        S_SIGNAL,
        S_COMMANDP,
        S_AUTOLOAD,
        S_AUTOLOAD_DO_LOAD,
        S_EVAL,
        S_APPLY,
        S_FUNCALL,
        S_FUNC_ARITY,
    ]);
    // C: DEFVAR_LISP ("run-hooks", Vrun_hooks) — "the function to call to
    // run hooks", `Vrun_hooks = Qrun_hooks`; nil while dying.
    it.defvar_lisp(Qrun_hooks, Qrun_hooks);
    it.register_subrs(&[
        S_RUN_HOOKS,
        S_RUN_HOOK_WITH_ARGS,
        S_RUN_HOOK_WITH_ARGS_UNTIL_SUCCESS,
        S_RUN_HOOK_WITH_ARGS_UNTIL_FAILURE,
        S_RUN_HOOK_WRAPPED,
        S_SPECIAL_VARIABLE_P,
        S_FUNCTIONP,
    ]);
}
