//! C: `struct Lisp_Vector` and the pseudovector zoo, src/lisp.h.
//!
//! In C every `Lisp_Vectorlike` shares a size/tag header and is
//! discriminated by `PVEC_*` bits; we use a Rust enum in a single arena.
//! Variants are added as their phases arrive (bool-vectors, char-tables,
//! hash tables, buffers, ...).

use crate::boolvector::BoolVector;
use crate::buffer::Buffer;
use crate::chartab::{CharTable, SubCharTable};
use crate::hashtable::HashTable;
use crate::marker::Marker;
use crate::obarray::Obarray;
use crate::object::LispObject;

/// C: `MANY`, `enum maxargs`, src/lisp.h — a subr taking `&rest` args.
pub const MANY: i16 = -2;

/// C: `UNEVALLED`, `enum maxargs`, src/lisp.h — a special form receiving
/// its argument list unevaluated.
pub const UNEVALLED: i16 = -1;

/// C: `struct Lisp_Subr`, src/lisp.h — a built-in function descriptor.
///
/// The C struct carries the function pointer itself. Here the pointer
/// lives in the evaluator crate's dispatch table (lisp-core knows nothing
/// about evaluation); `index` names the table entry. `name`, `min_args`,
/// `max_args` are what the printer (`#<subr car>`), `subr-arity`,
/// `func-arity` and `eval_sub`'s arity check need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subr {
    /// C: `symbol_name`.
    pub name: &'static str,
    /// C: `min_args`.
    pub min_args: i16,
    /// C: `max_args`; [`MANY`] or [`UNEVALLED`] for the special cases.
    pub max_args: i16,
    /// Index into the evaluator's function table.
    pub index: u32,
}

/// C: the `pvec_type` dispatch of vectorlike objects, src/lisp.h.
#[derive(Debug)]
pub enum Vectorlike {
    /// C: `PVEC_NORMAL_VECTOR` — a plain Lisp vector.
    Normal(Vec<LispObject>),
    /// C: `PVEC_OBARRAY` (`struct Lisp_Obarray`, src/lisp.h).
    Obarray(Obarray),
    /// C: `PVEC_SUBR`.
    Subr(Subr),
    /// C: `PVEC_CLOSURE` — an interpreted or byte-compiled function.
    /// Slots per `enum Lisp_Closure`: ARGLIST, CODE, CONSTANTS,
    /// STACK_DEPTH, DOC_STRING, INTERACTIVE. An interpreted function has a
    /// cons in CODE (its body) and the lexical environment in CONSTANTS.
    Closure(Vec<LispObject>),
    /// C: `PVEC_RECORD` — slot 0 is the type.
    Record(Vec<LispObject>),
    /// C: `PVEC_BIGNUM` (`struct Lisp_Bignum`, src/bignum.h) — an integer
    /// outside fixnum range. Invariant (C: `make_integer_mpz`): a bignum's
    /// value never fits a fixnum.
    Bignum(num_bigint::BigInt),
    /// C: `PVEC_HASH_TABLE` (`struct Lisp_Hash_Table`, src/lisp.h).
    HashTable(Box<HashTable>),
    /// C: `PVEC_BOOL_VECTOR` (`struct Lisp_Bool_Vector`, src/lisp.h).
    BoolVector(BoolVector),
    /// C: `PVEC_BUFFER` (`struct buffer`, src/buffer.h).
    Buffer(Box<Buffer>),
    /// C: `PVEC_MARKER` (`struct Lisp_Marker`, src/lisp.h).
    Marker(Marker),
    /// C: `PVEC_CHAR_TABLE` (`struct Lisp_Char_Table`, src/lisp.h).
    CharTable(Box<CharTable>),
    /// C: `PVEC_SUB_CHAR_TABLE` (`struct Lisp_Sub_Char_Table`, src/lisp.h).
    SubCharTable(SubCharTable),
}

impl Default for Vectorlike {
    fn default() -> Self {
        Vectorlike::Normal(Vec::new())
    }
}

impl Vectorlike {
    /// The Lisp-visible slots of a vector, closure or record (C: `AREF`
    /// works on all three; `PVSIZE` is their size). `None` for the
    /// pseudovectors whose contents are not Lisp-indexable — including
    /// char-tables, which `aref` indexes by character (see
    /// `Heap::vector_view_len` for the raw slot view).
    pub fn slots(&self) -> Option<&[LispObject]> {
        match self {
            Vectorlike::Normal(v) | Vectorlike::Closure(v) | Vectorlike::Record(v) => Some(v),
            Vectorlike::Obarray(_)
            | Vectorlike::Subr(_)
            | Vectorlike::Bignum(_)
            | Vectorlike::HashTable(_)
            | Vectorlike::BoolVector(_)
            | Vectorlike::Buffer(_)
            | Vectorlike::Marker(_)
            | Vectorlike::CharTable(_)
            | Vectorlike::SubCharTable(_) => None,
        }
    }

    pub fn slots_mut(&mut self) -> Option<&mut [LispObject]> {
        match self {
            Vectorlike::Normal(v) | Vectorlike::Closure(v) | Vectorlike::Record(v) => Some(v),
            Vectorlike::Obarray(_)
            | Vectorlike::Subr(_)
            | Vectorlike::Bignum(_)
            | Vectorlike::HashTable(_)
            | Vectorlike::BoolVector(_)
            | Vectorlike::Buffer(_)
            | Vectorlike::Marker(_)
            | Vectorlike::CharTable(_)
            | Vectorlike::SubCharTable(_) => None,
        }
    }
}
