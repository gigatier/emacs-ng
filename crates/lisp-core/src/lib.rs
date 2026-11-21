//! Phase 0 — Lisp object model and memory.
//!
//! Rust translation of the GNU Emacs object representation (`src/lisp.h`)
//! and allocator/GC (`src/alloc.c`), plus obarray interning
//! (`src/lread.c`), pinned to the emacs-30.2 source tree in `./emacs/`.
//!
//! Key departure from C (per project safety policy): `LispObject` is a
//! tagged *arena handle* (u64 with index + tag bits), never a pointer.
//! The GC owns typed object pools; mark-sweep runs over arena indices.
//!
//! Invariant inherited from C and load-bearing for safety here:
//! **allocation never triggers GC**. In Emacs, `garbage_collect` runs only
//! from `maybe_gc` at evaluator safepoints, never inside allocation
//! primitives. We keep that contract: holding raw handles across
//! allocations is always fine; handles held across an explicit
//! `garbage_collect`/`maybe_gc` call must be reachable from its roots
//! (see `Heap::push_root`).

#![forbid(unsafe_code)]

mod arena;
pub mod character;
mod cons;
mod heap;
mod obarray;
mod object;
mod string;
mod symbol;
mod vector;

pub use cons::Cons;
pub use heap::{GC_DEFAULT_THRESHOLD, GcStats, Heap, ObLookup};
pub use obarray::{OBARRAY_DEFAULT_BITS, OBARRAY_MAX_BITS, Obarray};
pub use object::{
    FIXNUM_BITS, GCTYPEBITS, INTTYPEBITS, LispObject, LispType, MOST_NEGATIVE_FIXNUM,
    MOST_POSITIVE_FIXNUM,
};
pub use string::LispString;
pub use symbol::*;
pub use vector::{MANY, Subr, UNEVALLED, Vectorlike};

/// The arbitrary-precision integer type behind bignums (pure Rust; C
/// uses GMP). Re-exported so every crate shares one version.
pub use num_bigint::BigInt;
