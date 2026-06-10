//! C: `struct Lisp_Cons`, src/lisp.h.

use crate::object::LispObject;

/// C: `struct Lisp_Cons`, src/lisp.h. The C union overlays the cdr with a
/// free-list chain pointer; our free list is external (see `arena.rs`), so
/// this is just the two cells.
#[derive(Clone, Copy, Default, Debug)]
pub struct Cons {
    pub car: LispObject,
    pub cdr: LispObject,
}
