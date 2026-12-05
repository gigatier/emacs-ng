//! Interpreter state: the specpdl, the handler stack, the subr table,
//! GC roots, and output. C: the globals of src/eval.c (`specpdl`,
//! `handlerlist`, `lisp_eval_depth`) and `struct Lisp_Subr` dispatch.

use std::io::Write;

use lisp_core::{Heap, LispObject, MANY, Qnil, Qt, Subr, UNEVALLED};

/// What every evaluator function returns. C: a `Lisp_Object` return plus
/// the possibility of a `longjmp`.
pub type EvalResult = Result<LispObject, Unwind>;

/// A non-local exit in flight. C: `enum nonlocal_exit` + the `val`
/// stored in the target `struct handler` by `unwind_to_catch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unwind {
    /// C: `NONLOCAL_EXIT_SIGNAL`. `error` is the error object
    /// (`(ERROR-SYMBOL . DATA)`, or the raw data in the memory-full
    /// special case); `target` is the index into `Interp::handlers` of
    /// the `condition-case`/catch-all entry that handles it, or `None`
    /// when no handler matched (the top level reports it).
    Signal {
        error: LispObject,
        target: Option<usize>,
    },
    /// C: `NONLOCAL_EXIT_THROW` to the `catch` at handler index `target`.
    Throw {
        tag: LispObject,
        value: LispObject,
        target: usize,
    },
}

/// A built-in function's Rust entry point.
///
/// Fixed-arity and `MANY` subrs receive their evaluated arguments; for
/// fixed arity the slice is padded with `nil` up to `max_args`, exactly
/// as `funcall_subr` zero-fills missing optional arguments, so a
/// primitive may index `args[i]` for every declared parameter.
pub type SubrArgs = fn(&mut Interp, &[LispObject]) -> EvalResult;

/// A special form's entry point: receives the unevaluated argument list.
/// C: `function.aUNEVALLED`.
pub type SubrUnevalled = fn(&mut Interp, LispObject) -> EvalResult;

#[derive(Clone, Copy)]
pub enum SubrFn {
    Args(SubrArgs),
    Unevalled(SubrUnevalled),
}

/// A primitive's registration record (C: `struct Lisp_Subr` as filled in
/// by `DEFUN`): produced by [`defsubr!`] / [`defspecial!`], consumed by
/// [`Interp::register_subrs`].
#[derive(Clone, Copy)]
pub struct SubrDef {
    pub name: &'static str,
    pub min_args: i16,
    pub max_args: i16,
    pub f: SubrFn,
}

/// Define a primitive with named arguments (C: `DEFUN`).
///
/// ```ignore
/// defsubr! {
///     /// C: `Fset_marker`.
///     S_SET_MARKER = "set-marker", min 2;
///     fn f_set_marker(it, marker, position, buffer) -> EvalResult {
///         set_marker_internal(it, marker, position, buffer, false)
///     }
/// }
/// ```
///
/// The parameter list fixes `max_args` (the dispatcher pads missing
/// optional arguments with nil, exactly as `funcall_subr` does), `min`
/// must not exceed it (checked at compile time), and the record
/// `S_SET_MARKER` goes into a `register_subrs` table. `&rest ARGS` takes
/// the whole argument slice (C: `MANY`). Argument *type* checks stay in
/// the body, in C's order, so error precedence is unchanged.
#[macro_export]
macro_rules! defsubr {
    // &rest: the body receives the argument slice.
    ($(#[$m:meta])* $def:ident = $name:literal, min $min:literal;
     $vis:vis fn $f:ident($it:ident, &rest $rest:ident) -> $ret:ty $body:block) => {
        $(#[$m])*
        #[allow(unused_variables)]
        $vis fn $f($it: &mut $crate::Interp, $rest: &[$crate::lisp_core::LispObject]) -> $ret $body
        #[allow(dead_code)]
        $vis const $def: $crate::interp::SubrDef = $crate::interp::SubrDef {
            name: $name,
            min_args: $min,
            max_args: $crate::lisp_core::MANY,
            f: $crate::interp::SubrFn::Args($f),
        };
    };
    // Fixed arity: one named parameter per declared argument.
    ($(#[$m:meta])* $def:ident = $name:literal, min $min:literal;
     $vis:vis fn $f:ident($it:ident $(, $arg:ident)*) -> $ret:ty $body:block) => {
        $(#[$m])*
        #[allow(unused_variables)]
        $vis fn $f($it: &mut $crate::Interp, __args: &[$crate::lisp_core::LispObject]) -> $ret {
            const __N: usize = $crate::defsubr!(@count $($arg)*);
            let [$($arg),*]: [$crate::lisp_core::LispObject; __N] = match __args.try_into() {
                Ok(a) => a,
                Err(_) => unreachable!(concat!("funcall_subr pads ", $name, "'s arguments to max_args")),
            };
            $body
        }
        #[allow(dead_code)]
        $vis const $def: $crate::interp::SubrDef = {
            const MAX: i16 = $crate::defsubr!(@count $($arg)*) as i16;
            assert!($min <= MAX, "min_args exceeds the parameter count");
            $crate::interp::SubrDef {
                name: $name,
                min_args: $min,
                max_args: MAX,
                f: $crate::interp::SubrFn::Args($f),
            }
        };
    };
    (@count) => { 0usize };
    (@count $head:ident $($tail:ident)*) => { 1usize + $crate::defsubr!(@count $($tail)*) };
}

/// Define a special form (C: `DEFUN (..., UNEVALLED, ...)`): the body
/// receives the unevaluated argument list.
#[macro_export]
macro_rules! defspecial {
    ($(#[$m:meta])* $def:ident = $name:literal, min $min:literal;
     $vis:vis fn $f:ident($it:ident, $args:ident) -> $ret:ty $body:block) => {
        $(#[$m])*
        #[allow(unused_variables)]
        $vis fn $f($it: &mut $crate::Interp, $args: $crate::lisp_core::LispObject) -> $ret $body
        #[allow(dead_code)]
        $vis const $def: $crate::interp::SubrDef = $crate::interp::SubrDef {
            name: $name,
            min_args: $min,
            max_args: $crate::lisp_core::UNEVALLED,
            f: $crate::interp::SubrFn::Unevalled($f),
        };
    };
}

/// C: `union specbinding`, src/lisp.h — one specpdl entry.
#[derive(Clone, Debug)]
pub enum SpecBinding {
    /// C: `SPECPDL_LET`, `SPECPDL_LET_LOCAL`, `SPECPDL_LET_DEFAULT`.
    Let {
        symbol: LispObject,
        old_value: LispObject,
        kind: LetKind,
    },
    /// C: `SPECPDL_UNWIND` with `prog_ignore` — `unwind-protect` forms.
    UnwindForms { forms: LispObject, eval_depth: i64 },
    /// C: `SPECPDL_UNWIND` with an arbitrary C function; here a Rust fn
    /// taking the interpreter and one Lisp argument.
    UnwindFn {
        func: fn(&mut Interp, LispObject),
        arg: LispObject,
        eval_depth: i64,
    },
    /// C: `SPECPDL_BACKTRACE` — a call frame. `args` holds the evaluated
    /// arguments (or, for special forms and `eval_sub`'s entry, the one
    /// unevaluated argument list with `unevalled` set), which also roots
    /// them for GC.
    Backtrace {
        function: LispObject,
        args: Vec<LispObject>,
        unevalled: bool,
        debug_on_exit: bool,
        /// Evaluated arguments accumulated while the frame still shows
        /// the unevaluated forms (C keeps them in a stack array that the
        /// conservative GC scans); `commit_backtrace_args` moves them
        /// into `args`.
        pending: Vec<LispObject>,
    },
}

/// The three `let` flavors of the specpdl (C: `SPECPDL_LET`,
/// `SPECPDL_LET_LOCAL`, `SPECPDL_LET_DEFAULT`), the latter two carrying
/// the buffer that was current when the binding was made (C: `where`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LetKind {
    /// A plain dynamic binding.
    Plain,
    /// A binding of a variable that is buffer-local in `where`.
    Local(LispObject),
    /// A binding of the default value of a buffer-local variable.
    Default(LispObject),
}

/// C: `enum handlertype`, src/lisp.h.
#[derive(Clone, Copy, Debug)]
pub enum HandlerKind {
    /// C: `CATCHER`.
    Catcher { tag: LispObject },
    /// C: `CONDITION_CASE` — `conditions` is a list of condition names,
    /// or the symbol `t`/`error` for C-installed catch-alls.
    ConditionCase { conditions: LispObject },
    /// C: `CATCHER_ALL`.
    CatcherAll,
    /// C: `HANDLER_BIND`.
    HandlerBind {
        conditions: LispObject,
        handler: LispObject,
        /// C: `bytecode_dest` — preceding entries of the same
        /// `handler-bind` that must be muted together.
        skip: usize,
    },
    /// C: `SKIP_CONDITIONS` — mask out the N following entries while a
    /// `handler-bind` handler runs.
    SkipConditions(usize),
}

/// C: `struct handler`, src/lisp.h (the parts a Result-propagating
/// implementation still needs).
#[derive(Clone, Copy, Debug)]
pub struct Handler {
    pub kind: HandlerKind,
    /// C: `pdlcount` — specpdl depth when the handler was pushed.
    pub pdlcount: usize,
    /// C: `f_lisp_eval_depth`.
    pub lisp_eval_depth: i64,
}

/// Where `standard-output` = `t` goes.
pub enum Output {
    Stdout(std::io::BufWriter<std::io::Stdout>),
    Buffer(Vec<u8>),
}

impl Output {
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        match self {
            Output::Stdout(w) => {
                let _ = w.write_all(bytes);
            }
            Output::Buffer(b) => b.extend_from_slice(bytes),
        }
    }

    pub fn flush(&mut self) {
        if let Output::Stdout(w) = self {
            let _ = w.flush();
        }
    }
}

/// The interpreter.
pub struct Interp {
    pub heap: Heap,
    pub(crate) subrs: Vec<SubrFn>,
    /// C: `specpdl` .. `specpdl_ptr`.
    pub(crate) specpdl: Vec<SpecBinding>,
    /// C: `handlerlist` (top is the last element).
    pub(crate) handlers: Vec<Handler>,
    /// C: `lisp_eval_depth`.
    pub lisp_eval_depth: i64,
    /// Explicit GC roots for Rust-held temporaries (see crate docs).
    roots: Vec<LispObject>,
    /// `REMACS_GC_STRESS`: collect at every safepoint.
    gc_stress: bool,
    /// C: `garbage_collection_inhibited`, src/alloc.c — while positive,
    /// safepoints do not collect (`inhibit_garbage_collection`).
    pub(crate) gc_inhibited: u32,
    /// C: `noninteractive_need_newline`, src/xdisp.c — stdout output since
    /// the last message; batch `message` emits a newline first.
    pub(crate) noninteractive_need_newline: bool,
    /// C: `current_buffer`, src/buffer.c — nil until the buffer crate's
    /// `init_buffer` creates `*scratch*`.
    pub current_buffer: LispObject,
    /// C: `buffer_local_symbols` — the variable symbol of each `BVAR`
    /// slot that `DEFVAR_PER_BUFFER` declared (nil otherwise).
    pub per_buffer_symbols: Vec<LispObject>,
    /// C: `Vprin1_to_string_buffer`, src/print.c — the hidden `" prin1"`
    /// buffer that is current while `prin1-to-string` and friends print,
    /// so buffer-local print settings of the caller's buffer do not
    /// apply. Nil until the buffer crate creates it.
    pub prin1_to_string_buffer: LispObject,
    /// Rooted Lisp globals owned by later crates (C: the `staticpro`'d
    /// file-scope variables of buffer.c, insdel.c, undo.c, ...), see
    /// [`Interp::register_global`].
    pub globals: Vec<LispObject>,
    pub out: Output,
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

impl Interp {
    /// Create an interpreter with every Phase 2 primitive and variable
    /// defined. C: the `syms_of_*` and `init_*` functions run by
    /// `main` for the ported files.
    pub fn new() -> Self {
        let gc_stress = std::env::var_os("REMACS_GC_STRESS").is_some_and(|v| v == "1");
        let mut heap = Heap::new();
        if gc_stress {
            heap.set_debug_no_reuse(true);
        }
        let mut it = Interp {
            heap,
            subrs: Vec::new(),
            specpdl: Vec::new(),
            handlers: Vec::new(),
            lisp_eval_depth: 0,
            roots: Vec::new(),
            gc_stress,
            gc_inhibited: 0,
            noninteractive_need_newline: false,
            current_buffer: Qnil,
            per_buffer_symbols: vec![Qnil; lisp_core::N_BUFFER_SLOTS],
            prin1_to_string_buffer: Qnil,
            globals: Vec::new(),
            out: Output::Stdout(std::io::BufWriter::new(std::io::stdout())),
        };
        crate::errors::syms_of_errors(&mut it);
        crate::eval::syms_of_eval(&mut it);
        crate::backtrace::syms_of_backtrace(&mut it);
        crate::data::syms_of_data(&mut it);
        crate::boolvec::syms_of_boolvec(&mut it);
        crate::chartab::syms_of_chartab(&mut it);
        crate::fns::syms_of_fns(&mut it);
        crate::hash::syms_of_hash(&mut it);
        crate::strfns::syms_of_strfns(&mut it);
        crate::editfns::syms_of_editfns(&mut it);
        crate::floatfns::syms_of_floatfns(&mut it);
        crate::alloc::syms_of_alloc(&mut it);
        crate::printfns::syms_of_print(&mut it);
        crate::lread::syms_of_lread(&mut it);
        it
    }

    /// Redirect `standard-output` into an in-memory buffer (tests).
    pub fn capture_output(&mut self) {
        self.out = Output::Buffer(Vec::new());
    }

    /// Take the captured output (empty unless `capture_output` was called).
    pub fn take_output(&mut self) -> Vec<u8> {
        match &mut self.out {
            Output::Buffer(b) => std::mem::take(b),
            Output::Stdout(_) => Vec::new(),
        }
    }

    // ----------------------------------------------------------------
    // Subr registry. C: DEFUN + defsubr.
    // ----------------------------------------------------------------

    /// C: `defsubr`, src/lread.c — define NAME as a primitive with the
    /// given arity (`max_args` may be [`MANY`]).
    pub fn defsubr(
        &mut self,
        name: &'static str,
        min_args: i16,
        max_args: i16,
        f: SubrArgs,
    ) -> LispObject {
        debug_assert!(max_args == MANY || max_args >= min_args);
        self.defsubr_raw(name, min_args, max_args, SubrFn::Args(f))
    }

    /// C: `defsubr` for a `DEFUN (..., UNEVALLED, ...)` special form.
    pub fn defspecial(
        &mut self,
        name: &'static str,
        min_args: i16,
        f: SubrUnevalled,
    ) -> LispObject {
        self.defsubr_raw(name, min_args, UNEVALLED, SubrFn::Unevalled(f))
    }

    fn defsubr_raw(
        &mut self,
        name: &'static str,
        min_args: i16,
        max_args: i16,
        f: SubrFn,
    ) -> LispObject {
        let index = self.subrs.len() as u32;
        self.subrs.push(f);
        let subr = self.heap.make_subr(Subr {
            name,
            min_args,
            max_args,
            index,
        });
        let sym = self.heap.intern(name);
        self.heap.symbol_mut(sym).function = subr;
        subr
    }

    /// Register primitives defined with [`defsubr!`] / [`defspecial!`]
    /// (C: the `defsubr (&Sfoo)` calls of a `syms_of_*` function).
    pub fn register_subrs(&mut self, defs: &[SubrDef]) {
        for d in defs {
            debug_assert!(
                d.max_args == MANY || d.max_args == UNEVALLED || d.max_args >= d.min_args
            );
            self.defsubr_raw(d.name, d.min_args, d.max_args, d.f);
        }
    }

    pub(crate) fn subr_fn(&self, index: u32) -> SubrFn {
        self.subrs[index as usize]
    }

    // ----------------------------------------------------------------
    // Variables. C: DEFVAR_LISP / DEFVAR_INT / DEFVAR_BOOL.
    // ----------------------------------------------------------------

    /// C: `DEFVAR_LISP` — a built-in variable holding any Lisp value.
    pub fn defvar_lisp(&mut self, sym: LispObject, value: LispObject) {
        let s = self.heap.symbol_mut(sym);
        s.value = value;
        s.redirect = lisp_core::Redirect::Forwarded(lisp_core::Fwd::Lisp);
        s.declared_special = true;
    }

    /// C: `DEFVAR_INT`.
    pub fn defvar_int(&mut self, sym: LispObject, value: i64) {
        let s = self.heap.symbol_mut(sym);
        s.value = LispObject::from_fixnum(value);
        s.redirect = lisp_core::Redirect::Forwarded(lisp_core::Fwd::Int);
        s.declared_special = true;
    }

    /// C: `DEFVAR_BOOL`.
    pub fn defvar_bool(&mut self, sym: LispObject, value: bool) {
        let s = self.heap.symbol_mut(sym);
        s.value = if value { Qt } else { Qnil };
        s.redirect = lisp_core::Redirect::Forwarded(lisp_core::Fwd::Bool);
        s.declared_special = true;
    }

    /// C: `DEFVAR_PER_BUFFER` (`defvar_per_buffer`, src/buffer.c) — a
    /// built-in variable whose value lives in SLOT of the current buffer.
    pub fn defvar_per_buffer(
        &mut self,
        sym: LispObject,
        slot: lisp_core::BufferSlot,
        predicate: LispObject,
    ) {
        // C: a DEFVAR_PER_BUFFER on a slot without a buffer_local_flags
        // entry aborts.
        assert!(
            slot.local_flag() != 0,
            "DEFVAR_PER_BUFFER on a never-local slot"
        );
        let s = self.heap.symbol_mut(sym);
        s.redirect = lisp_core::Redirect::Forwarded(lisp_core::Fwd::BufferObj { slot, predicate });
        s.declared_special = true;
        self.per_buffer_symbols[slot as usize] = sym;
    }

    // ----------------------------------------------------------------
    // Scoped guards. C protects a frame's temporaries with its
    // conservative stack scan and unbinds on longjmp; here both are
    // explicit, and these scopes make them impossible to forget: the
    // roots and specpdl entries a body pushes are dropped on *every*
    // exit, including `?` returns.
    // ----------------------------------------------------------------

    /// Run F with OBJS rooted for its duration.
    pub fn with_roots<T>(&mut self, objs: &[LispObject], f: impl FnOnce(&mut Interp) -> T) -> T {
        let depth = self.roots.len();
        self.roots.extend_from_slice(objs);
        let r = f(self);
        self.roots.truncate(depth);
        r
    }

    /// Run F with OBJ rooted for its duration.
    pub fn with_root<T>(&mut self, obj: LispObject, f: impl FnOnce(&mut Interp) -> T) -> T {
        self.with_roots(&[obj], f)
    }

    /// Run F, dropping any roots it pushes with [`Interp::push_root`]
    /// (for bodies that root values as they produce them).
    pub fn with_root_scope<T>(&mut self, f: impl FnOnce(&mut Interp) -> T) -> T {
        let depth = self.roots.len();
        let r = f(self);
        self.roots.truncate(depth);
        r
    }

    /// C: `specpdl_ref count = SPECPDL_INDEX (); ... return unbind_to
    /// (count, val);` — run F, then unbind everything it bound or
    /// recorded (`specbind`, `record_unwind_protect`, ...). On an error
    /// the entries are unwound and the error propagates.
    pub fn with_unwind(&mut self, f: impl FnOnce(&mut Interp) -> EvalResult) -> EvalResult {
        let count = self.specpdl_index();
        let r = f(self);
        self.unwind_result(count, r)
    }

    /// C: `print_prepare` on `Vprin1_to_string_buffer` — run F with the
    /// `" prin1"` buffer current (and the caller's buffer restored after),
    /// so that buffer-local values of the print variables are the ones of
    /// that buffer, as in C.
    pub fn with_prin1_buffer<T>(&mut self, f: impl FnOnce(&mut Interp) -> T) -> T {
        let old = self.current_buffer;
        let p = self.prin1_to_string_buffer;
        if self.heap.is_live_buffer(p) && p != old && self.heap.is_live_buffer(old) {
            self.set_buffer_internal(p);
            let r = f(self);
            self.set_buffer_internal(old);
            r
        } else {
            f(self)
        }
    }

    /// Register a GC-rooted global slot holding VALUE and return its
    /// index (C: `staticpro (&Vfoo)`). Crates register their globals in
    /// a fixed order at init, so the indices are stable.
    pub fn register_global(&mut self, value: LispObject) -> usize {
        self.globals.push(value);
        self.globals.len() - 1
    }

    /// The value of a registered global.
    pub fn global(&self, idx: usize) -> LispObject {
        self.globals[idx]
    }

    pub fn set_global(&mut self, idx: usize, value: LispObject) {
        self.globals[idx] = value;
    }

    /// C: `set_buffer_internal_1` / `set_buffer_internal_2`, src/buffer.c —
    /// make BUFFER current. (Swapping in buffer-local bindings of
    /// `SYMBOL_LOCALIZED` variables arrives with the next slice.)
    pub fn set_buffer_internal(&mut self, buffer: LispObject) {
        debug_assert!(self.heap.is_buffer(buffer));
        if self.current_buffer == buffer {
            return;
        }
        let old_buf = self.current_buffer;
        self.current_buffer = buffer;
        // C: indirect buffers share the base buffer's undo list and keep
        // PT/BEGV/ZV in markers (record_buffer_markers /
        // fetch_buffer_markers) — later.
        // Look down buffer's list of local Lisp variables to find and
        // update any that forward into C variables; then do the same with
        // any others that were local to the previous buffer.
        for b in [buffer, old_buf] {
            if !self.heap.is_buffer(b) {
                continue;
            }
            let mut tail = self
                .heap
                .buffer(b)
                .map(|b| b.bvar(lisp_core::BufferSlot::LocalVarAlist))
                .unwrap_or(Qnil);
            while tail.is_cons() {
                let var = self.heap.car(self.heap.car(tail));
                if var.is_symbol()
                    && let lisp_core::Redirect::Localized(idx) = self.heap.symbol(var).redirect
                    && self.heap.blv(idx).fwd.is_some()
                {
                    // Just reference the variable to cause it to become set
                    // for this buffer.
                    self.swap_in_symval_forwarding(var, idx);
                }
                tail = self.heap.cdr(tail);
            }
            if buffer == old_buf {
                break;
            }
        }
    }

    /// Read a built-in variable's value cell directly (C: reading the
    /// forwarded C global). Panics if SYM is not a symbol.
    pub fn var(&self, sym: LispObject) -> LispObject {
        self.heap.symbol(sym).value
    }

    /// Store into a built-in variable's value cell directly (C: writing
    /// the forwarded C global, bypassing `set_internal`).
    pub fn set_var(&mut self, sym: LispObject, value: LispObject) {
        self.heap.symbol_mut(sym).value = value;
    }

    /// A built-in integer variable as `i64` (C: the `EMACS_INT` global).
    pub fn var_int(&self, sym: LispObject) -> i64 {
        self.var(sym).as_fixnum().unwrap_or(0)
    }

    // ----------------------------------------------------------------
    // GC roots and safepoints.
    // ----------------------------------------------------------------

    /// Protect OBJ across Lisp calls made before the matching
    /// [`Interp::pop_root`].
    pub fn push_root(&mut self, obj: LispObject) {
        self.roots.push(obj);
    }

    /// C: `maybe_gc`, src/lisp.h, at an evaluator safepoint.
    pub fn maybe_gc(&mut self) {
        if (self.gc_stress || self.heap.consing_until_gc < 0) && self.gc_inhibited == 0 {
            self.garbage_collect();
        }
    }

    /// C: `garbage_collect`, src/alloc.c, with the evaluator's roots:
    /// `mark_specpdl`, the handler stack, and the explicit root stack.
    pub fn garbage_collect(&mut self) -> lisp_core::GcStats {
        // C: garbage_collect returns at once while inhibited.
        if self.gc_inhibited > 0 {
            return lisp_core::GcStats::default();
        }
        let mut extra: Vec<LispObject> =
            Vec::with_capacity(self.roots.len() + self.specpdl.len() * 2 + self.handlers.len() * 2);
        extra.extend_from_slice(&self.roots);
        extra.push(self.current_buffer);
        extra.push(self.prin1_to_string_buffer);
        extra.extend_from_slice(&self.globals);
        for b in &self.specpdl {
            match b {
                SpecBinding::Let {
                    symbol,
                    old_value,
                    kind,
                } => {
                    extra.push(*symbol);
                    extra.push(*old_value);
                    if let LetKind::Local(w) | LetKind::Default(w) = kind {
                        extra.push(*w);
                    }
                }
                SpecBinding::UnwindForms { forms, .. } => extra.push(*forms),
                SpecBinding::UnwindFn { arg, .. } => extra.push(*arg),
                SpecBinding::Backtrace {
                    function,
                    args,
                    pending,
                    ..
                } => {
                    extra.push(*function);
                    extra.extend_from_slice(args);
                    extra.extend_from_slice(pending);
                }
            }
        }
        for h in &self.handlers {
            match h.kind {
                HandlerKind::Catcher { tag } => extra.push(tag),
                HandlerKind::ConditionCase { conditions } => extra.push(conditions),
                HandlerKind::CatcherAll | HandlerKind::SkipConditions(_) => {}
                HandlerKind::HandlerBind {
                    conditions,
                    handler,
                    ..
                } => {
                    extra.push(conditions);
                    extra.push(handler);
                }
            }
        }
        self.heap.garbage_collect_with_extra_roots(&extra)
    }

    // ----------------------------------------------------------------
    // Specpdl. C: specbind / record_unwind_protect / unbind_to.
    // ----------------------------------------------------------------

    /// C: `SPECPDL_INDEX`.
    pub fn specpdl_index(&self) -> usize {
        self.specpdl.len()
    }

    /// C: `record_unwind_protect (prog_ignore, forms)`.
    pub fn record_unwind_forms(&mut self, forms: LispObject) {
        self.specpdl.push(SpecBinding::UnwindForms {
            forms,
            eval_depth: self.lisp_eval_depth,
        });
    }

    /// C: `record_unwind_protect (func, arg)`.
    pub fn record_unwind_protect(&mut self, func: fn(&mut Interp, LispObject), arg: LispObject) {
        self.specpdl.push(SpecBinding::UnwindFn {
            func,
            arg,
            eval_depth: self.lisp_eval_depth,
        });
    }

    /// C: `record_in_backtrace`. Returns the frame's specpdl index.
    pub(crate) fn record_in_backtrace(
        &mut self,
        function: LispObject,
        args: Vec<LispObject>,
        unevalled: bool,
    ) -> usize {
        let idx = self.specpdl.len();
        self.specpdl.push(SpecBinding::Backtrace {
            function,
            args,
            unevalled,
            debug_on_exit: false,
            pending: Vec::new(),
        });
        idx
    }

    /// Start collecting evaluated arguments for FRAME; the frame keeps
    /// showing its unevaluated forms until `commit_backtrace_args`
    /// (C: argvals[] on the stack, then `set_backtrace_args`).
    pub(crate) fn begin_backtrace_args(&mut self, frame: usize, capacity: usize) {
        if let SpecBinding::Backtrace { pending, .. } = &mut self.specpdl[frame] {
            pending.clear();
            pending.reserve(capacity);
        }
    }

    /// Push one evaluated argument (rooted while the rest are evaluated).
    pub(crate) fn backtrace_push_arg(&mut self, frame: usize, arg: LispObject) {
        if let SpecBinding::Backtrace { pending, .. } = &mut self.specpdl[frame] {
            pending.push(arg);
        }
    }

    /// C: `set_backtrace_args` — the frame now shows the evaluated
    /// arguments; returns a copy of them for the call.
    pub(crate) fn commit_backtrace_args(&mut self, frame: usize) -> Vec<LispObject> {
        match &mut self.specpdl[frame] {
            SpecBinding::Backtrace {
                args,
                unevalled,
                pending,
                ..
            } => {
                *args = std::mem::take(pending);
                *unevalled = false;
                args.clone()
            }
            _ => Vec::new(),
        }
    }

    /// Pop the top backtrace frame. C: `specpdl_ptr--` at the end of
    /// `eval_sub` / `Ffuncall`.
    pub(crate) fn pop_backtrace_frame(&mut self, frame: usize) {
        debug_assert_eq!(self.specpdl.len(), frame + 1);
        debug_assert!(matches!(self.specpdl[frame], SpecBinding::Backtrace { .. }));
        self.specpdl.truncate(frame);
    }

    // ----------------------------------------------------------------
    // Handler stack. C: push_handler / pop_handler.
    // ----------------------------------------------------------------

    /// C: `push_handler`. Returns the new entry's index (its identity
    /// for `Unwind::target`).
    pub(crate) fn push_handler(&mut self, kind: HandlerKind) -> usize {
        self.handlers.push(Handler {
            kind,
            pdlcount: self.specpdl.len(),
            lisp_eval_depth: self.lisp_eval_depth,
        });
        self.handlers.len() - 1
    }

    /// C: `pop_handler` (`handlerlist = handlerlist->next`).
    pub(crate) fn pop_handler(&mut self, index: usize) {
        debug_assert_eq!(self.handlers.len(), index + 1, "handler stack out of sync");
        self.handlers.truncate(index);
    }

    pub(crate) fn handler(&self, index: usize) -> &Handler {
        &self.handlers[index]
    }

    /// Public `push_handler` for embedding drivers (the batch top level
    /// installs C's `command_loop_2` condition-case this way).
    pub fn push_handler_pub(&mut self, kind: HandlerKind) -> usize {
        self.push_handler(kind)
    }

    /// Public `pop_handler`.
    pub fn pop_handler_pub(&mut self, index: usize) {
        // The handler may already have been removed by a catching frame.
        if self.handlers.len() > index {
            self.handlers.truncate(index);
        }
    }

    pub(crate) fn handler_depth(&self) -> usize {
        self.handlers.len()
    }

    // ----------------------------------------------------------------
    // Output. C: printchar / strout to `standard-output` = t.
    // ----------------------------------------------------------------

    pub fn write_out(&mut self, bytes: &[u8]) {
        // C: printchar / strout to stdout in batch set the flag.
        self.noninteractive_need_newline = true;
        self.out.write_bytes(bytes);
    }

    pub fn flush_out(&mut self) {
        self.out.flush();
    }
}
