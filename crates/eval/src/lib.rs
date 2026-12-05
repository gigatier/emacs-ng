//! Phase 2 — the evaluator.
//!
//! Rust translation of GNU Emacs `src/eval.c` (special forms, function
//! calling, the specpdl, catch/throw and the condition system),
//! `src/data.c` (type predicates, symbol cells, arithmetic), `src/fns.c`
//! (sequences, plists, equality, mapping), `src/floatfns.c`, and the
//! Lisp-visible constructors/printers/readers of `src/alloc.c`,
//! `src/print.c` and `src/lread.c` that a REPL needs. Pinned to the
//! emacs-30.2 tree in `./emacs/`.
//!
//! ## Non-local exits
//!
//! C unwinds with `longjmp` to a `struct handler`. Here every evaluator
//! function returns [`EvalResult`] = `Result<LispObject, Unwind>`, and
//! `?` propagates. The *search* for the handler still happens at signal
//! time exactly as in `signal_or_quit` (so `handler-bind` handlers run
//! before any unwinding, with the stack intact); the propagating
//! [`Unwind`] names the handler-stack entry that will catch it, and each
//! `catch`/`condition-case` frame compares against its own entry.
//! Unwind-protect forms and dynamic bindings are undone as the frames
//! unwind (`unbind_to`), innermost first — the same order as C's
//! `unwind_to_catch`.
//!
//! ## GC discipline (load-bearing)
//!
//! Collection happens only at the C safepoints — `eval_sub` and `funcall`
//! entry (`maybe_gc`) and the `garbage-collect` primitive. There is no
//! conservative stack scan, so every live `LispObject` held in a Rust
//! local across a call that may evaluate Lisp must be reachable from a
//! root: the specpdl (bindings, unwind forms, backtrace frames with their
//! evaluated arguments), the handler stack, symbol cells, or the explicit
//! root stack ([`Interp::push_root`] / [`Interp::pop_root`]). Primitives
//! that call back into Lisp while accumulating a result (`mapcar`,
//! `run-hooks`, `sort`, ...) root their accumulators. Setting
//! `REMACS_GC_STRESS=1` makes every safepoint collect and disables slot
//! reuse, so a missed root fails fast in tests instead of corrupting.

#![forbid(unsafe_code)]

pub mod alloc;
pub use lisp_core;

pub mod backtrace;
pub mod boolvec;
pub mod chartab;
pub mod data;
pub mod digest;
pub mod editfns;
pub mod errors;
pub mod eval;
pub mod filevercmp;
pub mod floatfns;
pub mod fns;
pub mod hash;
pub mod interp;
pub mod lread;
pub mod printf;
pub mod printfns;
pub mod strfns;

pub use interp::{EvalResult, Interp, Output, Unwind};
