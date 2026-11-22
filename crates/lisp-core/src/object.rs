//! C: src/lisp.h — `Lisp_Object` representation and type tagging.
//!
//! GNU Emacs (with `USE_LSB_TAG`, the configuration on every 64-bit
//! platform) tags a 64-bit word with 3 low bits and keeps a pointer in the
//! upper bits. We keep the *identical* tag assignment and fixnum encoding,
//! but for heap types the upper bits hold a typed **arena index** into the
//! [`crate::heap::Heap`]'s object pools, never an address (project safety
//! policy).
//!
//! Properties deliberately preserved from C:
//! - `Qnil` is the all-zero bit pattern (symbol tag 0, symbol index 0).
//! - `eq` is bit equality of the word ([`PartialEq`] on [`LispObject`]).
//! - Fixnums occupy two of the eight tag values (`Lisp_Int0` = 2,
//!   `Lisp_Int1` = 6), so the low **two** bits `0b10` identify a fixnum and
//!   62 bits of integer payload survive.
//! - We implement only the 64-bit scheme; there is no 32-bit variant.

/// C: `GCTYPEBITS`, src/lisp.h.
pub const GCTYPEBITS: u32 = 3;

/// C: `INTTYPEBITS` (`GCTYPEBITS - 1`), src/lisp.h.
pub const INTTYPEBITS: u32 = GCTYPEBITS - 1;

/// C: `FIXNUM_BITS` with a 64-bit `EMACS_INT`, src/lisp.h.
pub const FIXNUM_BITS: u32 = 64 - INTTYPEBITS;

/// C: `MOST_POSITIVE_FIXNUM` (`EMACS_INT_MAX >> INTTYPEBITS`), src/lisp.h.
/// Matches 64-bit GNU Emacs: 2305843009213693951.
pub const MOST_POSITIVE_FIXNUM: i64 = i64::MAX >> INTTYPEBITS;

/// C: `MOST_NEGATIVE_FIXNUM`, src/lisp.h.
pub const MOST_NEGATIVE_FIXNUM: i64 = -1 - MOST_POSITIVE_FIXNUM;

// C: `enum Lisp_Type`, src/lisp.h (USE_LSB_TAG values). Tag 1 is
// `Lisp_Type_Unused0`; no constructor ever produces it.
const TAG_SYMBOL: u64 = 0;
const TAG_INT0: u64 = 2;
const TAG_CONS: u64 = 3;
const TAG_STRING: u64 = 4;
const TAG_VECTORLIKE: u64 = 5;
const TAG_INT1: u64 = 6;
const TAG_FLOAT: u64 = 7;

const TAG_MASK: u64 = (1 << GCTYPEBITS) - 1;

/// Public view of `enum Lisp_Type` with the two fixnum tags collapsed.
///
/// C: `XTYPE` distinguishes `Lisp_Int0`/`Lisp_Int1`, but every consumer
/// immediately treats them identically; we expose one `Fixnum`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LispType {
    Symbol,
    Fixnum,
    Cons,
    String,
    Vectorlike,
    Float,
}

macro_rules! define_index {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub struct $name(pub(crate) u32);
    };
}

define_index!(
    /// Index into the symbol arena. Builtin symbols occupy the first
    /// indices, mirroring C's static `lispsym` array.
    SymbolIdx
);
define_index!(
    /// Index into the cons arena.
    ConsIdx
);
define_index!(
    /// Index into the string arena.
    StringIdx
);
define_index!(
    /// Index into the vectorlike arena.
    VectorIdx
);
define_index!(
    /// Index into the float arena.
    FloatIdx
);

/// C: `Lisp_Object`, src/lisp.h.
///
/// A 64-bit tagged handle. Derived `PartialEq` is exactly C's `EQ`
/// (word comparison): fixnums compare by value, heap objects by identity
/// (same arena slot).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct LispObject(u64);

/// C convention preserved: zero-initialized storage reads as `Qnil`.
impl Default for LispObject {
    fn default() -> Self {
        Self::NIL
    }
}

impl LispObject {
    /// C: `Qnil`. The all-zero pattern: symbol tag (0) + symbol index 0.
    pub const NIL: LispObject = LispObject(0);

    /// C: `XLI` — the raw word. Only the hashing code looks at it;
    /// nothing else may depend on handle bit patterns.
    #[cfg(test)]
    pub(crate) const fn to_bits(self) -> u64 {
        self.0
    }

    /// C: `XHASH` (`XUFIXNUM_RAW`), src/lisp.h — the raw word shifted
    /// right by `INTTYPEBITS`, the identity hash of any object. For a
    /// fixnum this is its unsigned value; for heap objects C gets address
    /// bits where we get arena-handle bits (see `sxhash.rs`).
    pub(crate) const fn xhash(self) -> u64 {
        self.0 >> INTTYPEBITS
    }

    /// C: `XTYPE` as its numeric `enum Lisp_Type` value (`Lisp_Int0` and
    /// `Lisp_Int1` kept distinct), for `sxhash_eq`'s `XHASH (k) ^ XTYPE (k)`.
    pub(crate) const fn type_tag(self) -> u64 {
        self.0 & TAG_MASK
    }

    /// C: `HASH_UNUSED_ENTRY_KEY` (`INVALID_LISP_VALUE`, src/lisp.h) — the
    /// key marking an unused hash table slot. A float-tagged handle with
    /// an index no arena ever reaches; it is never a valid Lisp value and
    /// the GC skips it (C's `mark_object` must cope with it the same way).
    pub const HASH_UNUSED_ENTRY_KEY: LispObject =
        LispObject((u32::MAX as u64) << GCTYPEBITS | TAG_FLOAT);

    /// C: `make_ufixnum`, src/lisp.h — N is taken modulo 2**FIXNUM_BITS
    /// (values at or above 2**61 read back negative, exactly as in C; the
    /// `sxhash-*` primitives rely on this).
    pub const fn from_ufixnum(n: u64) -> Self {
        Self((n << INTTYPEBITS).wrapping_add(TAG_INT0))
    }

    /// C: `XUFIXNUM`, src/lisp.h — the fixnum's bits as an unsigned word
    /// (`-1` is 2**62 - 1).
    pub const fn xufixnum(self) -> u64 {
        self.0 >> INTTYPEBITS
    }

    /// C: `make_fixnum`, src/lisp.h: `((EMACS_UINT) n << INTTYPEBITS) + Lisp_Int0`.
    ///
    /// Like the C macro this truncates to [`FIXNUM_BITS`] bits in release
    /// builds; like C's `--enable-checking` builds it asserts the range in
    /// debug builds. (Bignum promotion on overflow is Lisp-level behavior
    /// and arrives with the Phase 2 arithmetic, not here.)
    pub const fn from_fixnum(n: i64) -> Self {
        debug_assert!(
            MOST_NEGATIVE_FIXNUM <= n && n <= MOST_POSITIVE_FIXNUM,
            "fixnum out of range"
        );
        Self(((n as u64) << INTTYPEBITS).wrapping_add(TAG_INT0))
    }

    /// C: `FIXNUMP`, src/lisp.h: low two bits are `0b10`.
    pub const fn is_fixnum(self) -> bool {
        self.0 & ((1 << INTTYPEBITS) - 1) == TAG_INT0
    }

    /// C: `XFIXNUM`, src/lisp.h: arithmetic right shift by `INTTYPEBITS`.
    /// Panics (debug) if not a fixnum, like C's `eassert`.
    pub const fn xfixnum(self) -> i64 {
        debug_assert!(self.is_fixnum(), "XFIXNUM on non-fixnum");
        (self.0 as i64) >> INTTYPEBITS
    }

    /// Checked fixnum extraction (no C equivalent; Rust convenience).
    pub const fn as_fixnum(self) -> Option<i64> {
        if self.is_fixnum() {
            Some((self.0 as i64) >> INTTYPEBITS)
        } else {
            None
        }
    }

    /// C: `XTYPE`, src/lisp.h.
    pub fn xtype(self) -> LispType {
        match self.0 & TAG_MASK {
            TAG_SYMBOL => LispType::Symbol,
            TAG_INT0 | TAG_INT1 => LispType::Fixnum,
            TAG_CONS => LispType::Cons,
            TAG_STRING => LispType::String,
            TAG_VECTORLIKE => LispType::Vectorlike,
            TAG_FLOAT => LispType::Float,
            // Lisp_Type_Unused0: the field is private and no constructor
            // produces tag 1, so this is genuinely unreachable.
            _ => unreachable!("Lisp_Type_Unused0 (tag 1) cannot be constructed"),
        }
    }

    /// C: `NILP`, src/lisp.h. A single word comparison against 0.
    pub const fn is_nil(self) -> bool {
        self.0 == 0
    }

    /// C: `SYMBOLP` (bare symbols only; symbols-with-position are a later
    /// phase), src/lisp.h.
    pub const fn is_symbol(self) -> bool {
        self.0 & TAG_MASK == TAG_SYMBOL
    }

    /// C: `CONSP`, src/lisp.h.
    pub const fn is_cons(self) -> bool {
        self.0 & TAG_MASK == TAG_CONS
    }

    /// C: `STRINGP`, src/lisp.h.
    pub const fn is_string(self) -> bool {
        self.0 & TAG_MASK == TAG_STRING
    }

    /// C: `VECTORLIKEP`, src/lisp.h.
    pub const fn is_vectorlike(self) -> bool {
        self.0 & TAG_MASK == TAG_VECTORLIKE
    }

    /// C: `FLOATP`, src/lisp.h.
    pub const fn is_float(self) -> bool {
        self.0 & TAG_MASK == TAG_FLOAT
    }

    const fn tag_index(tag: u64, index: u32) -> Self {
        Self(((index as u64) << GCTYPEBITS) | tag)
    }

    const fn untag_index(self, tag: u64) -> u32 {
        debug_assert!(self.0 & TAG_MASK == tag, "untag with wrong tag");
        (self.0 >> GCTYPEBITS) as u32
    }

    /// C: `make_lisp_symbol` / `XSYMBOL`'s offset arithmetic, src/lisp.h.
    /// `const` so builtin symbols (`Qnil`, `Qt`, ...) can be constants.
    pub(crate) const fn from_symbol_index(i: SymbolIdx) -> Self {
        Self::tag_index(TAG_SYMBOL, i.0)
    }

    pub(crate) const fn symbol_idx(self) -> SymbolIdx {
        SymbolIdx(self.untag_index(TAG_SYMBOL))
    }

    /// C: `XSETCONS` direction of `XCONS`, src/lisp.h.
    pub(crate) const fn from_cons_index(i: ConsIdx) -> Self {
        Self::tag_index(TAG_CONS, i.0)
    }

    pub(crate) const fn cons_idx(self) -> ConsIdx {
        ConsIdx(self.untag_index(TAG_CONS))
    }

    pub(crate) const fn from_string_index(i: StringIdx) -> Self {
        Self::tag_index(TAG_STRING, i.0)
    }

    pub(crate) const fn string_idx(self) -> StringIdx {
        StringIdx(self.untag_index(TAG_STRING))
    }

    pub(crate) const fn from_vector_index(i: VectorIdx) -> Self {
        Self::tag_index(TAG_VECTORLIKE, i.0)
    }

    pub(crate) const fn vector_idx(self) -> VectorIdx {
        VectorIdx(self.untag_index(TAG_VECTORLIKE))
    }

    pub(crate) const fn from_float_index(i: FloatIdx) -> Self {
        Self::tag_index(TAG_FLOAT, i.0)
    }

    pub(crate) const fn float_idx(self) -> FloatIdx {
        FloatIdx(self.untag_index(TAG_FLOAT))
    }
}

impl core::fmt::Debug for LispObject {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Real printing (prin1) is the Phase 1 printer; this is only for
        // test diagnostics.
        match self.xtype() {
            LispType::Fixnum => write!(f, "fixnum({})", self.xfixnum()),
            LispType::Symbol => write!(f, "symbol#{}", self.0 >> GCTYPEBITS),
            LispType::Cons => write!(f, "cons#{}", self.0 >> GCTYPEBITS),
            LispType::String => write!(f, "string#{}", self.0 >> GCTYPEBITS),
            LispType::Vectorlike => write!(f, "vectorlike#{}", self.0 >> GCTYPEBITS),
            LispType::Float => write!(f, "float#{}", self.0 >> GCTYPEBITS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nil_is_all_zero_bits() {
        // C guarantees XLI (Qnil) == 0 so zeroed memory reads as nil.
        assert_eq!(LispObject::NIL.to_bits(), 0);
        assert!(LispObject::NIL.is_nil());
        assert!(LispObject::NIL.is_symbol());
        assert_eq!(LispObject::default(), LispObject::NIL);
    }

    #[test]
    fn fixnum_round_trips_across_full_range() {
        for n in [
            0,
            1,
            -1,
            42,
            -42,
            MOST_POSITIVE_FIXNUM,
            MOST_NEGATIVE_FIXNUM,
            MOST_POSITIVE_FIXNUM - 1,
            MOST_NEGATIVE_FIXNUM + 1,
        ] {
            let obj = LispObject::from_fixnum(n);
            assert!(obj.is_fixnum(), "{n} should tag as fixnum");
            assert_eq!(obj.xtype(), LispType::Fixnum);
            assert_eq!(obj.xfixnum(), n, "round trip of {n}");
            assert_eq!(obj.as_fixnum(), Some(n));
        }
    }

    #[test]
    fn fixnum_value_matches_oracle_constant() {
        // `most-positive-fixnum` printed by GNU Emacs 30.2 on this machine.
        assert_eq!(MOST_POSITIVE_FIXNUM, 2305843009213693951);
        assert_eq!(MOST_NEGATIVE_FIXNUM, -2305843009213693952);
    }

    #[test]
    fn fixnum_alternates_int0_int1_tags() {
        // C: even fixnums carry Lisp_Int0 (2), odd carry Lisp_Int1 (6).
        assert_eq!(LispObject::from_fixnum(0).to_bits() & 7, 2);
        assert_eq!(LispObject::from_fixnum(1).to_bits() & 7, 6);
        assert_eq!(LispObject::from_fixnum(2).to_bits() & 7, 2);
        assert_eq!(LispObject::from_fixnum(-1).to_bits() & 7, 6);
    }

    #[test]
    fn fixnum_zero_is_not_nil() {
        let zero = LispObject::from_fixnum(0);
        assert!(!zero.is_nil());
        assert!(!zero.is_symbol());
        assert_ne!(zero, LispObject::NIL);
    }

    #[test]
    fn heap_handles_round_trip_their_index() {
        let c = LispObject::from_cons_index(ConsIdx(12345));
        assert!(c.is_cons());
        assert_eq!(c.xtype(), LispType::Cons);
        assert_eq!(c.cons_idx(), ConsIdx(12345));

        let s = LispObject::from_string_index(StringIdx(u32::MAX));
        assert!(s.is_string());
        assert_eq!(s.string_idx(), StringIdx(u32::MAX));

        let v = LispObject::from_vector_index(VectorIdx(7));
        assert!(v.is_vectorlike());
        assert_eq!(v.vector_idx(), VectorIdx(7));

        let f = LispObject::from_float_index(FloatIdx(0));
        assert!(f.is_float());
        assert_eq!(f.float_idx(), FloatIdx(0));

        let sym = LispObject::from_symbol_index(SymbolIdx(3));
        assert!(sym.is_symbol());
        assert_eq!(sym.symbol_idx(), SymbolIdx(3));
    }

    #[test]
    fn eq_is_word_equality() {
        assert_eq!(
            LispObject::from_fixnum(7),
            LispObject::from_fixnum(7),
            "fixnums with equal values are eq"
        );
        assert_ne!(
            LispObject::from_cons_index(ConsIdx(1)),
            LispObject::from_cons_index(ConsIdx(2)),
            "distinct heap slots are not eq"
        );
    }
}
