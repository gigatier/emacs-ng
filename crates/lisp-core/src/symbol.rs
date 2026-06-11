//! C: `struct Lisp_Symbol`, src/lisp.h; builtin symbols (`lispsym`).

use crate::object::{LispObject, SymbolIdx};

/// C: `enum symbol_interned`, src/lisp.h.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Interned {
    /// C: `SYMBOL_UNINTERNED`.
    #[default]
    Uninterned,
    /// C: `SYMBOL_INTERNED`.
    Interned,
    /// C: `SYMBOL_INTERNED_IN_INITIAL_OBARRAY`.
    InternedInInitialObarray,
}

/// C: `enum symbol_trapped_write`, src/lisp.h. The `SYMBOL_TRAPPED_WRITE`
/// state (variable watchers) arrives with Phase 2.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TrappedWrite {
    /// C: `SYMBOL_UNTRAPPED_WRITE`.
    #[default]
    Untrapped,
    /// C: `SYMBOL_NOWRITE` — constants like `nil`, `t`, keywords.
    NoWrite,
}

/// C: `struct Lisp_Symbol`, src/lisp.h.
///
/// `redirect` deviation note: C's value cell is a union switched by a
/// `redirect` field (`PLAINVAL` / `VARALIAS` / `LOCALIZED` / `FORWARDED`).
/// Phase 0 only ever uses `PLAINVAL`, so `value` is a plain field holding
/// the value or `Qunbound`; the redirect machinery lands with Phase 2
/// (dynamic binding) and Phase 3 (buffer-locals), where its real clients
/// live. The GC already marks `value` the way C marks `SYMBOL_PLAINVAL`.
///
/// The C `gcmarkbit` lives in the side bitset of the symbol arena, and
/// `pinned` (purespace) is not modeled — purespace is not ported.
#[derive(Clone, Debug, Default)]
pub struct Symbol {
    /// C: `u.s.name` — always a Lisp string.
    pub name: LispObject,
    /// C: `u.s.val.value` with `redirect == SYMBOL_PLAINVAL`;
    /// `Qunbound` when void.
    pub value: LispObject,
    /// C: `u.s.function` — `Qnil` when not fboundp.
    pub function: LispObject,
    /// C: `u.s.plist`.
    pub plist: LispObject,
    /// C: `u.s.next` — next symbol in the obarray bucket chain.
    /// `unintern` deliberately leaves this stale, exactly like C (the GC
    /// marks straight through it, so a live uninterned symbol keeps its
    /// former chain successors alive — observable C behavior we preserve).
    pub(crate) next: Option<SymbolIdx>,
    /// C: `u.s.interned` (2-bit field).
    pub interned: Interned,
    /// C: `u.s.trapped_write` (2-bit field).
    pub trapped_write: TrappedWrite,
    /// C: `u.s.declared_special` — set by `defvar` etc. (Phase 2); already
    /// set here for keywords, `nil`, and `t`, matching `intern_sym` and
    /// `init_obarray_once`.
    pub declared_special: bool,
}

/// Builtin symbols. C: the static `lispsym` array, whose entries are
/// created by `define_symbol` calls in `init_obarray_once` (src/lread.c)
/// from `DEFSYM` declarations collected into globals.h.
///
/// Index 0 **must** be `nil` so that `Qnil` is the all-zero word, as in C.
/// New builtins are appended here as later phases need them; C's exact
/// `lispsym` ordering (which is observable only through `mapatoms`
/// iteration order against a full Emacs) is not reproducible until far
/// more of the core exists, and is documented as a known divergence in
/// PROGRESS.md.
macro_rules! builtin_symbols {
    ($(($rust_name:ident, $index:expr, $name:literal)),* $(,)?) => {
        $(
            /// C: src/lisp.h DEFSYM.
            #[allow(non_upper_case_globals, reason = "match C's Qname spelling for greppability against the reference tree")]
            pub const $rust_name: LispObject =
                LispObject::from_symbol_index(SymbolIdx($index));
        )*

        /// Names in arena order; `Heap::new` interns these via the
        /// `define_symbol` path.
        pub(crate) const BUILTIN_SYMBOL_NAMES: &[&str] = &[$($name),*];
    };
}

builtin_symbols! {
    (Qnil, 0, "nil"),
    (Qt, 1, "t"),
    (Qunbound, 2, "unbound"),
    // Reader/printer symbols (C: DEFSYMs in syms_of_lread / syms_of_print).
    (Qquote, 3, "quote"),
    (Qfunction, 4, "function"),
    (Qbackquote, 5, "`"),
    (Qcomma, 6, ","),
    (Qcomma_at, 7, ",@"),
}

/// Number of builtin symbols; the first `N_BUILTIN_SYMBOLS` arena slots
/// are roots of every collection (C: `visit_static_gc_roots` marks all of
/// `lispsym`) and are never swept.
pub(crate) const N_BUILTIN_SYMBOLS: usize = BUILTIN_SYMBOL_NAMES.len();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qnil_is_zero_word() {
        assert_eq!(Qnil, LispObject::NIL);
        assert!(Qnil.is_symbol());
    }

    #[test]
    fn builtins_have_fixed_indices() {
        assert_eq!(Qnil.symbol_idx(), SymbolIdx(0));
        assert_eq!(Qt.symbol_idx(), SymbolIdx(1));
        assert_eq!(Qunbound.symbol_idx(), SymbolIdx(2));
        assert_eq!(Qcomma_at.symbol_idx(), SymbolIdx(7));
        assert_eq!(N_BUILTIN_SYMBOLS, 8);
    }
}
