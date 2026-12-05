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
mod boolvector;
pub mod buffer;
pub mod character;
mod chartab;
mod cons;
mod equal;
mod hashtable;
mod heap;
mod marker;
mod obarray;
mod object;
mod string;
mod sxhash;
mod symbol;
mod tail;
mod textprop;
mod vector;

pub use boolvector::{BOOL_VECTOR_BITS_PER_CHAR, BoolVector, BoolVectorOp, bool_vector_bytes};
pub use buffer::{
    BEG, BEG_BYTE, BUF_BYTES_MAX, Buffer, BufferOverflow, BufferSlot, BufferText, BytePos, CharPos,
    GAP_BYTES_DFL, GAP_BYTES_MIN, LAST_PER_BUFFER_IDX, MAX_PER_BUFFER_VARS, N_BUFFER_SLOTS,
    NONEXISTENT_MODTIME_NSECS, UNKNOWN_MODTIME_NSECS, modiff_incr,
};
pub use chartab::{
    CHAR_TABLE_STANDARD_SLOTS, CHARTAB_BITS, CHARTAB_CHARS, CHARTAB_SIZE, CHARTAB_SIZE_BITS,
    CharTable, SUB_CHAR_TABLE_OFFSET, SubCharTable, chartab_idx,
};
pub use cons::Cons;
pub use equal::{EqualError, EqualKind, EqualTable};
pub use hashtable::{
    HashHash, HashIdx, HashTable, HashTableArgError, HashTableArgParser, HashTableError,
    HashTableTest, StdTest, Weakness,
};
pub use heap::{ConsedCounts, GC_DEFAULT_THRESHOLD, GcStats, Heap, ObLookup};
pub use marker::Marker;
pub use obarray::{
    OBARRAY_DEFAULT_BITS, OBARRAY_MAX_BITS, Obarray, reduce_emacs_uint_to_hash_hash, sxhash_combine,
};
pub use object::{
    FIXNUM_BITS, GCTYPEBITS, INTTYPEBITS, LispObject, LispType, MOST_NEGATIVE_FIXNUM,
    MOST_POSITIVE_FIXNUM,
};
pub use string::LispString;
pub use sxhash::{reduce_emacs_uint_to_fixnum, sxhash_reduce};
pub use symbol::*;
pub use tail::TailIter;
pub use textprop::TextPropError;
pub use vector::{MANY, Subr, UNEVALLED, Vectorlike};

/// The arbitrary-precision integer type behind bignums (pure Rust; C
/// uses GMP). Re-exported so every crate shares one version.
pub use num_bigint::BigInt;
