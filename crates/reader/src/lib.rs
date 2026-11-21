//! Phase 1 — Elisp reader and printer.
//!
//! Rust translation of GNU Emacs `src/lread.c` (reading) and
//! `src/print.c` (printing), pinned to the emacs-30.2 tree in `./emacs/`.
//!
//! GC note: the reader allocates freely while holding intermediate
//! handles in Rust data structures. That is safe under lisp-core's
//! safepoint invariant (allocation never collects); `read`/`print` never
//! call `maybe_gc`.

#![forbid(unsafe_code)]

mod float;
mod print;
mod read;

pub use float::float_to_string;
pub use print::{PrintFlags, prin1_to_bytes, prin1_to_string, princ_to_bytes};
pub use read::{
    ReadError, Reader, read_all_forms, read_from_string, read_next_form, string_to_number,
};
