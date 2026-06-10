//! C: `struct Lisp_Vector` and the pseudovector zoo, src/lisp.h.
//!
//! In C every `Lisp_Vectorlike` shares a size/tag header and is
//! discriminated by `PVEC_*` bits; we use a Rust enum in a single arena.
//! Variants are added as their phases arrive (records, bool-vectors,
//! char-tables, hash tables, subrs, buffers, ...).

use crate::object::LispObject;
use crate::obarray::Obarray;

/// C: the `pvec_type` dispatch of vectorlike objects, src/lisp.h.
#[derive(Debug)]
pub enum Vectorlike {
    /// C: `PVEC_NORMAL_VECTOR` — a plain Lisp vector.
    Normal(Vec<LispObject>),
    /// C: `PVEC_OBARRAY` (`struct Lisp_Obarray`, src/lisp.h).
    Obarray(Obarray),
}

impl Default for Vectorlike {
    fn default() -> Self {
        Vectorlike::Normal(Vec::new())
    }
}
