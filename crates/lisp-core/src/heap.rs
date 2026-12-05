//! C: src/alloc.c — allocation and garbage collection — plus the
//! interning operations of src/lread.c, which need the heap.
//!
//! ## The safepoint invariant (load-bearing, inherited from C)
//!
//! Allocation **never** triggers a collection. In GNU Emacs,
//! `garbage_collect` runs only from `maybe_gc` at evaluator safepoints
//! (`eval_sub`, `Ffuncall`, the command loop), never inside `Fcons` or the
//! other allocators; allocation merely decrements `consing_until_gc`.
//! We keep exactly that contract: a raw `LispObject` may be held across
//! any number of allocations, and must be reachable from a GC root only
//! across an explicit [`Heap::garbage_collect`] / [`Heap::maybe_gc`] call.
//!
//! ## Roots
//!
//! C roots a collection in `staticpro`'d globals, the `lispsym` builtins,
//! and a conservative scan of the C stack. There is no conservative
//! stack scanning in safe Rust, so the root set here is precise:
//! builtin symbols, the initial obarray (C: `staticpro (&initial_obarray)`),
//! and an explicit root stack ([`Heap::push_root`] / [`Heap::pop_root`])
//! for temporaries that must survive a safepoint. Phase 2's evaluator
//! state (specpdl, eval frames) will join the root set when it exists.

use crate::arena::Arena;
use crate::chartab::SUB_CHAR_TABLE_OFFSET;
use crate::cons::Cons;
use crate::hashtable::Weakness;
use crate::obarray::{INITIAL_OBARRAY_BITS, OBARRAY_DEFAULT_BITS, OBARRAY_MAX_BITS, Obarray};
use crate::object::{LispObject, LispType, MOST_NEGATIVE_FIXNUM, MOST_POSITIVE_FIXNUM, SymbolIdx};
use crate::string::LispString;
use crate::symbol::{
    BUILTIN_SYMBOL_NAMES, Blv, BlvIdx, Fwd, Interned, N_BUILTIN_SYMBOLS, Qnil, Qt, Qunbound,
    Redirect, Symbol, TrappedWrite,
};
use crate::vector::{Subr, Vectorlike};

/// C: `GC_DEFAULT_THRESHOLD` (`100000 * word_size`), src/alloc.c.
pub const GC_DEFAULT_THRESHOLD: i64 = 100_000 * 8;

/// Result of [`Heap::oblookup`]. C's `oblookup` returns either the found
/// symbol or the bucket index as a fixnum (recording the bucket in the
/// global `oblookup_last_bucket_number`); an enum carries the same
/// information without the global.
#[derive(Clone, Copy, Debug)]
pub enum ObLookup {
    Found { symbol: LispObject, bucket: usize },
    NotFound { bucket: usize },
}

/// Per-collection statistics. C's `garbage_collect` consing/timing stats
/// feed `Fgarbage_collect`'s Lisp-visible return value, which arrives with
/// Phase 2; this struct serves the unit tests until then.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcStats {
    pub freed_conses: usize,
    pub freed_symbols: usize,
    pub freed_strings: usize,
    pub freed_vectors: usize,
    pub freed_floats: usize,
}

impl GcStats {
    pub fn total_freed(&self) -> usize {
        self.freed_conses
            + self.freed_symbols
            + self.freed_strings
            + self.freed_vectors
            + self.freed_floats
    }
}

/// C: the `*_consed` counters of src/alloc.c (`memory-use-counts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsedCounts {
    pub cons_cells: u64,
    pub floats: u64,
    pub vector_cells: u64,
    pub symbols: u64,
    pub string_chars: u64,
    pub intervals: u64,
    pub strings: u64,
}

/// The Lisp heap: typed arenas, the initial obarray, GC bookkeeping.
pub struct Heap {
    /// C: `cons_cells_consed` and friends.
    pub consed: ConsedCounts,
    pub(crate) symbols: Arena<Symbol>,
    pub(crate) conses: Arena<Cons>,
    pub(crate) strings: Arena<LispString>,
    pub(crate) vectors: Arena<Vectorlike>,
    pub(crate) floats: Arena<f64>,
    /// C: `initial_obarray`, src/lread.c (staticpro'd → permanent root).
    initial_obarray: LispObject,
    /// Explicit GC roots (replaces C's conservative stack scan).
    roots: Vec<LispObject>,
    /// C: `Vbuffer_alist`, src/buffer.c (staticpro'd root).
    pub(crate) buffer_alist: LispObject,
    /// C: `buffer_defaults`, src/buffer.c — a static `struct buffer` in
    /// C; a rooted buffer object here. Nil until `init_buffer_once`.
    pub(crate) buffer_defaults: LispObject,
    /// C: the `xmalloc`'d `struct Lisp_Buffer_Local_Value`s (never freed
    /// in C either); indexed by `BlvIdx`.
    pub(crate) blvs: Vec<Blv>,
    /// C: `consing_until_gc`, src/alloc.c. Goes negative once enough bytes
    /// have been allocated that a safepoint should collect. Byte counts
    /// are close to but not exactly C's (allocator mechanics differ).
    pub consing_until_gc: i64,
    /// C: `gc_cons_threshold`, src/alloc.c (the `gc-cons-percentage`
    /// refinement belongs to later phases).
    pub gc_cons_threshold: i64,
    /// C: `gcs_done`, src/alloc.c.
    pub gcs_done: usize,
    /// C: `weak_hash_tables`, src/alloc.c — the weak tables found while
    /// marking; their contents are marked/swept afterwards. Empty
    /// outside a collection.
    weak_tables: Vec<u32>,
}

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

impl Heap {
    /// Create a heap with the builtin symbols defined and interned.
    /// C: `init_alloc_once` + `init_obarray_once` (src/alloc.c,
    /// src/lread.c).
    pub fn new() -> Self {
        let mut heap = Heap {
            consed: ConsedCounts::default(),
            symbols: Arena::new(),
            conses: Arena::new(),
            strings: Arena::new(),
            vectors: Arena::new(),
            floats: Arena::new(),
            initial_obarray: LispObject::NIL,
            buffer_alist: LispObject::NIL,
            buffer_defaults: LispObject::NIL,
            blvs: Vec::new(),
            roots: Vec::new(),
            consing_until_gc: GC_DEFAULT_THRESHOLD,
            gc_cons_threshold: GC_DEFAULT_THRESHOLD,
            gcs_done: 0,
            weak_tables: Vec::new(),
        };

        // C: init_obarray_once — Vobarray = make_obarray (15).
        heap.initial_obarray = heap.make_obarray(INITIAL_OBARRAY_BITS);

        // Reserve the builtin symbol slots first so their arena indices
        // are fixed (C: the static lispsym array), then run the
        // define_symbol path over them.
        for name in BUILTIN_SYMBOL_NAMES {
            let name_handle = heap.make_string(name);
            let idx = heap.symbols.alloc(Symbol {
                name: name_handle,
                value: Qunbound,
                redirect: Redirect::PlainVal,
                function: Qnil,
                plist: Qnil,
                next: None,
                interned: Interned::Uninterned,
                trapped_write: TrappedWrite::Untrapped,
                declared_special: false,
            });
            let sym = LispObject::from_symbol_index(SymbolIdx(idx));

            // C: define_symbol — Qunbound stays uninterned so it cannot be
            // confused with a program's `unbound` symbol.
            if sym != Qunbound {
                let bytes = name.as_bytes().to_vec();
                match heap.oblookup_in(heap.initial_obarray, &bytes, name.chars().count()) {
                    ObLookup::NotFound { bucket } => {
                        heap.intern_sym(sym, heap.initial_obarray, bucket);
                    }
                    ObLookup::Found { .. } => unreachable!("duplicate builtin symbol name"),
                }
            }
        }

        // C: init_obarray_once — nil and t are self-valued constants and
        // declared special.
        for sym in [Qnil, Qt] {
            let s = heap.symbol_mut(sym);
            s.value = sym;
            s.trapped_write = TrappedWrite::NoWrite; // C: make_symbol_constant
            s.declared_special = true;
        }

        heap
    }

    pub(crate) fn account_alloc(&mut self, nbytes: usize) {
        // C: every allocator does `consing_until_gc -= nbytes`.
        self.consing_until_gc -= nbytes as i64;
    }

    // ----------------------------------------------------------------
    // Allocation. None of these ever collect (see module docs).
    // ----------------------------------------------------------------

    /// C: `Fcons`, src/alloc.c.
    pub fn cons(&mut self, car: LispObject, cdr: LispObject) -> LispObject {
        self.account_alloc(size_of::<Cons>());
        self.consed.cons_cells += 1;
        let idx = self.conses.alloc(Cons { car, cdr });
        LispObject::from_cons_index(crate::object::ConsIdx(idx))
    }

    /// Build a proper list from a slice. C: `list1`..`list5`/`listn`,
    /// src/alloc.c.
    pub fn list(&mut self, elements: &[LispObject]) -> LispObject {
        let mut tail = Qnil;
        for &elt in elements.iter().rev() {
            tail = self.cons(elt, tail);
        }
        tail
    }

    /// C: `make_float`, src/alloc.c. Every call allocates a fresh object;
    /// equal floats are never `eq`, as in C.
    pub fn make_float(&mut self, value: f64) -> LispObject {
        self.account_alloc(size_of::<f64>());
        self.consed.floats += 1;
        let idx = self.floats.alloc(value);
        LispObject::from_float_index(crate::object::FloatIdx(idx))
    }

    /// C: `make_string`, src/alloc.c: unibyte if the bytes contain no
    /// multibyte sequence, else multibyte. For the valid UTF-8 that a
    /// `&str` guarantees, that rule reduces to: multibyte iff non-ASCII.
    /// (The full `parse_str_as_multibyte` scan over arbitrary bytes is
    /// ported with the Phase 1 reader, its first real client.)
    pub fn make_string(&mut self, s: &str) -> LispObject {
        if s.is_ascii() {
            self.make_unibyte_string(s.as_bytes())
        } else {
            self.make_multibyte_string(s.as_bytes().to_vec(), s.chars().count())
        }
    }

    /// C: `make_unibyte_string`, src/alloc.c.
    pub fn make_unibyte_string(&mut self, bytes: &[u8]) -> LispObject {
        self.account_alloc(size_of::<LispString>() + bytes.len());
        self.consed.strings += 1;
        self.consed.string_chars += bytes.len() as u64;
        let idx = self.strings.alloc(LispString {
            nchars: bytes.len(),
            data: bytes.to_vec(),
            multibyte: false,
            props: Vec::new(),
        });
        LispObject::from_string_index(crate::object::StringIdx(idx))
    }

    /// C: `make_multibyte_string`, src/alloc.c. The caller supplies the
    /// character count, exactly like the C signature.
    pub fn make_multibyte_string(&mut self, bytes: Vec<u8>, nchars: usize) -> LispObject {
        debug_assert!(nchars <= bytes.len());
        self.account_alloc(size_of::<LispString>() + bytes.len());
        self.consed.strings += 1;
        self.consed.string_chars += bytes.len() as u64;
        let idx = self.strings.alloc(LispString {
            nchars,
            data: bytes,
            multibyte: true,
            props: Vec::new(),
        });
        LispObject::from_string_index(crate::object::StringIdx(idx))
    }

    /// C: `make_specified_string`, src/alloc.c — bytes plus an explicit
    /// char count and multibyte flag (the reader's workhorse). As in C,
    /// a unibyte string's char count is its byte count regardless of the
    /// NCHARS argument.
    pub fn make_specified_string(
        &mut self,
        bytes: &[u8],
        nchars: usize,
        multibyte: bool,
    ) -> LispObject {
        if multibyte {
            self.make_multibyte_string(bytes.to_vec(), nchars)
        } else {
            self.make_unibyte_string(bytes)
        }
    }

    /// C: `make_vector` / `Fmake_vector`, src/alloc.c.
    pub fn make_vector(&mut self, length: usize, init: LispObject) -> LispObject {
        self.account_alloc(size_of::<Vectorlike>() + length * size_of::<LispObject>());
        self.consed.vector_cells += length as u64;
        let idx = self.vectors.alloc(Vectorlike::Normal(vec![init; length]));
        LispObject::from_vector_index(crate::object::VectorIdx(idx))
    }

    /// C: `make_obarray`, src/lread.c.
    pub fn make_obarray(&mut self, bits: u32) -> LispObject {
        assert!(bits <= OBARRAY_MAX_BITS);
        self.account_alloc(size_of::<Vectorlike>() + (1usize << bits) * size_of::<LispObject>());
        let idx = self
            .vectors
            .alloc(Vectorlike::Obarray(Obarray::with_bits(bits)));
        LispObject::from_vector_index(crate::object::VectorIdx(idx))
    }

    /// C: `allocate_record` (`Fmake_record`, `Frecord`), src/alloc.c.
    /// SLOTS[0] is the record type.
    pub fn make_record(&mut self, slots: Vec<LispObject>) -> LispObject {
        self.account_alloc(size_of::<Vectorlike>() + slots.len() * size_of::<LispObject>());
        let idx = self.vectors.alloc(Vectorlike::Record(slots));
        LispObject::from_vector_index(crate::object::VectorIdx(idx))
    }

    /// C: the `Fvector` + `XSETPVECTYPE (…, PVEC_CLOSURE)` of
    /// `Fmake_interpreted_closure` (src/eval.c) and `Fmake_byte_code`
    /// (src/alloc.c): a closure object with the given
    /// `enum Lisp_Closure` slots.
    pub fn make_closure(&mut self, slots: Vec<LispObject>) -> LispObject {
        self.account_alloc(size_of::<Vectorlike>() + slots.len() * size_of::<LispObject>());
        let idx = self.vectors.alloc(Vectorlike::Closure(slots));
        LispObject::from_vector_index(crate::object::VectorIdx(idx))
    }

    /// C: `defsubr`, src/lread.c — wrap a `struct Lisp_Subr` as a Lisp
    /// object (`XSETSUBR`). Subrs are allocated once at startup and
    /// stay reachable through their symbols' function cells.
    pub fn make_subr(&mut self, subr: Subr) -> LispObject {
        self.account_alloc(size_of::<Vectorlike>());
        let idx = self.vectors.alloc(Vectorlike::Subr(subr));
        LispObject::from_vector_index(crate::object::VectorIdx(idx))
    }

    /// C: `make_integer_mpz`, src/bignum.c — a fixnum when VALUE fits,
    /// else a bignum object. This is the only way to create a bignum, so
    /// a bignum never holds a fixnum-range value (and `eql` on integers
    /// can compare fixnums by `eq`).
    pub fn make_integer(&mut self, value: num_bigint::BigInt) -> LispObject {
        use num_traits::ToPrimitive;
        if let Some(n) = value.to_i64()
            && (MOST_NEGATIVE_FIXNUM..=MOST_POSITIVE_FIXNUM).contains(&n)
        {
            return LispObject::from_fixnum(n);
        }
        let limbs = value.bits().div_ceil(64) as usize;
        self.account_alloc(size_of::<Vectorlike>() + limbs * 8);
        let idx = self.vectors.alloc(Vectorlike::Bignum(value));
        LispObject::from_vector_index(crate::object::VectorIdx(idx))
    }

    /// C: `make_int` — an `i128` (never overflows for products of two
    /// fixnums) as a Lisp integer.
    pub fn make_int(&mut self, n: i128) -> LispObject {
        if (MOST_NEGATIVE_FIXNUM as i128..=MOST_POSITIVE_FIXNUM as i128).contains(&n) {
            LispObject::from_fixnum(n as i64)
        } else {
            self.make_integer(num_bigint::BigInt::from(n))
        }
    }

    /// C: `make_bignum_str`, src/bignum.c, plus the normalization of
    /// `string_to_number`'s callers: DIGITS is an optional `-` followed by
    /// base-RADIX digits. `None` if the digits are invalid.
    pub fn make_integer_from_digits(&mut self, digits: &[u8], radix: u32) -> Option<LispObject> {
        let value = num_bigint::BigInt::parse_bytes(digits, radix)?;
        Some(self.make_integer(value))
    }

    /// C: `BIGNUMP` + `XBIGNUM`'s value.
    pub fn bignum(&self, obj: LispObject) -> Option<&num_bigint::BigInt> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::Bignum(b) => Some(b),
            _ => None,
        }
    }

    /// C: `INTEGERP` — fixnum or bignum.
    pub fn is_integer(&self, obj: LispObject) -> bool {
        obj.is_fixnum() || self.bignum(obj).is_some()
    }

    /// The value of a Lisp integer (fixnum or bignum) as a `BigInt`.
    /// C: `bignum_integer`.
    pub fn integer_value(&self, obj: LispObject) -> Option<num_bigint::BigInt> {
        if let Some(n) = obj.as_fixnum() {
            return Some(num_bigint::BigInt::from(n));
        }
        self.bignum(obj).cloned()
    }

    /// C: `Fmake_symbol` + `init_symbol`, src/alloc.c — a fresh
    /// *uninterned* symbol. NAME must be a string.
    pub fn make_symbol(&mut self, name: LispObject) -> LispObject {
        assert!(name.is_string(), "make-symbol: NAME must be a string");
        self.account_alloc(size_of::<Symbol>());
        self.consed.symbols += 1;
        // C: init_symbol defaults.
        let idx = self.symbols.alloc(Symbol {
            name,
            value: Qunbound,
            redirect: Redirect::PlainVal,
            function: Qnil,
            plist: Qnil,
            next: None,
            interned: Interned::Uninterned,
            trapped_write: TrappedWrite::Untrapped,
            declared_special: false,
        });
        LispObject::from_symbol_index(SymbolIdx(idx))
    }

    // ----------------------------------------------------------------
    // Accessors. These are the *internal* (XFOO) level: they panic on a
    // type mismatch like C's eassert, because Lisp-level `signal` belongs
    // to the Phase 2 error machinery.
    // ----------------------------------------------------------------

    /// C: `XCAR`, src/lisp.h.
    pub fn car(&self, cons: LispObject) -> LispObject {
        self.conses.get(cons.cons_idx().0).car
    }

    /// C: `XCDR`, src/lisp.h.
    pub fn cdr(&self, cons: LispObject) -> LispObject {
        self.conses.get(cons.cons_idx().0).cdr
    }

    /// C: `XSETCAR`, src/lisp.h.
    pub fn set_car(&mut self, cons: LispObject, value: LispObject) {
        self.conses.get_mut(cons.cons_idx().0).car = value;
    }

    /// C: `XSETCDR`, src/lisp.h.
    pub fn set_cdr(&mut self, cons: LispObject, value: LispObject) {
        self.conses.get_mut(cons.cons_idx().0).cdr = value;
    }

    /// C: `XFLOAT_DATA`, src/lisp.h.
    pub fn float_value(&self, float: LispObject) -> f64 {
        *self.floats.get(float.float_idx().0)
    }

    /// C: `XSTRING`, src/lisp.h.
    pub fn string(&self, string: LispObject) -> &LispString {
        self.strings.get(string.string_idx().0)
    }

    /// Replace a string's contents in place (C: `SSET`, `STRING_SET_MULTIBYTE`
    /// and `resize_string_data` in `Faset`). Text property intervals are
    /// kept; callers preserve the character count.
    pub fn string_set_contents(
        &mut self,
        string: LispObject,
        data: Vec<u8>,
        nchars: usize,
        multibyte: bool,
    ) {
        let s = self.strings.get_mut(string.string_idx().0);
        s.data = data;
        s.nchars = nchars;
        s.multibyte = multibyte;
    }

    /// C: `XBARE_SYMBOL`, src/lisp.h.
    pub fn symbol(&self, symbol: LispObject) -> &Symbol {
        self.symbols.get(symbol.symbol_idx().0)
    }

    pub fn symbol_mut(&mut self, symbol: LispObject) -> &mut Symbol {
        self.symbols.get_mut(symbol.symbol_idx().0)
    }

    /// C: `SYMBOL_NAME`, src/lisp.h — the name as `&str`.
    /// (Builtin and ordinary symbol names in this phase are valid UTF-8;
    /// symbols with raw-byte names will need a bytes-level accessor when
    /// the reader can create them.)
    pub fn symbol_name(&self, symbol: LispObject) -> &str {
        let name = self.symbol(symbol).name;
        core::str::from_utf8(self.string(name).bytes()).expect("symbol name is not valid UTF-8")
    }

    /// C: `ASIZE` / `PVSIZE`, src/lisp.h — the slot count of a vector,
    /// closure or record (the vectorlikes `aref` and `length` accept).
    /// Panics on other pseudovectors; see [`Heap::pvsize`] for the
    /// checked form.
    pub fn vector_len(&self, vector: LispObject) -> usize {
        match self.vectors.get(vector.vector_idx().0).slots() {
            Some(v) => v.len(),
            None => panic!("vector_len on non-indexable pseudovector"),
        }
    }

    /// Slot count of a vector, closure or record; `None` for anything
    /// else (including non-vectorlikes).
    pub fn pvsize(&self, obj: LispObject) -> Option<usize> {
        if !obj.is_vectorlike() {
            return None;
        }
        self.vectors
            .get(obj.vector_idx().0)
            .slots()
            .map(<[LispObject]>::len)
    }

    /// C: `AREF`, src/lisp.h (vectors, closures, records).
    pub fn vector_ref(&self, vector: LispObject, i: usize) -> LispObject {
        match self.vectors.get(vector.vector_idx().0).slots() {
            Some(v) => v[i],
            None => panic!("vector_ref on non-indexable pseudovector"),
        }
    }

    /// C: `ASET`, src/lisp.h (vectors, closures, records).
    pub fn vector_set(&mut self, vector: LispObject, i: usize, value: LispObject) {
        match self.vectors.get_mut(vector.vector_idx().0).slots_mut() {
            Some(v) => v[i] = value,
            None => panic!("vector_set on non-indexable pseudovector"),
        }
    }

    /// C: `PVSIZE` on the `struct Lisp_Vector` view that `equal`,
    /// `sxhash`, the printer and the reader's `#N=` substitution use:
    /// vectors, closures, records, char-tables (defalt, parent, purpose,
    /// ascii, contents, extras) and sub-char-tables (whose slot 0 is the
    /// depth/min_char word, see `SUB_CHAR_TABLE_OFFSET`). `None` for the
    /// other pseudovectors. `aref` indexing is [`Heap::pvsize`] instead:
    /// a char-table is indexed by character there.
    pub fn vector_view_len(&self, obj: LispObject) -> Option<usize> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::Normal(v) | Vectorlike::Closure(v) | Vectorlike::Record(v) => Some(v.len()),
            Vectorlike::CharTable(t) => Some(t.nslots()),
            Vectorlike::SubCharTable(t) => Some(t.nslots()),
            _ => None,
        }
    }

    /// C: `AREF` on the vector view (see [`Heap::vector_view_len`]).
    /// Panics on slot 0 of a sub-char-table, which is not a Lisp object.
    pub fn vector_view_ref(&self, obj: LispObject, i: usize) -> LispObject {
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::Normal(v) | Vectorlike::Closure(v) | Vectorlike::Record(v) => v[i],
            Vectorlike::CharTable(t) => t.slot(i),
            Vectorlike::SubCharTable(t) => {
                assert!(
                    i >= SUB_CHAR_TABLE_OFFSET,
                    "slot 0 of a sub-char-table is not Lisp"
                );
                t.contents[i - SUB_CHAR_TABLE_OFFSET]
            }
            _ => panic!("vector_view_ref on a pseudovector without Lisp slots"),
        }
    }

    /// C: `ASET` on the vector view (see [`Heap::vector_view_len`]).
    pub fn vector_view_set(&mut self, obj: LispObject, i: usize, value: LispObject) {
        match self.vectors.get_mut(obj.vector_idx().0) {
            Vectorlike::Normal(v) | Vectorlike::Closure(v) | Vectorlike::Record(v) => v[i] = value,
            Vectorlike::CharTable(t) => t.set_slot(i, value),
            Vectorlike::SubCharTable(t) => {
                assert!(
                    i >= SUB_CHAR_TABLE_OFFSET,
                    "slot 0 of a sub-char-table is not Lisp"
                );
                t.contents[i - SUB_CHAR_TABLE_OFFSET] = value;
            }
            _ => panic!("vector_view_set on a pseudovector without Lisp slots"),
        }
    }

    /// C: `VECTORP` — a *plain* vector (not a pseudovector).
    pub fn is_plain_vector(&self, obj: LispObject) -> bool {
        obj.is_vectorlike() && matches!(self.vectors.get(obj.vector_idx().0), Vectorlike::Normal(_))
    }

    /// C: `CLOSUREP`.
    pub fn is_closure(&self, obj: LispObject) -> bool {
        obj.is_vectorlike()
            && matches!(self.vectors.get(obj.vector_idx().0), Vectorlike::Closure(_))
    }

    /// C: `RECORDP`.
    pub fn is_record(&self, obj: LispObject) -> bool {
        obj.is_vectorlike() && matches!(self.vectors.get(obj.vector_idx().0), Vectorlike::Record(_))
    }

    /// C: `SUBRP` + `XSUBR` — the descriptor if OBJ is a subr.
    pub fn subr(&self, obj: LispObject) -> Option<&Subr> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::Subr(s) => Some(s),
            _ => None,
        }
    }

    /// C: `OBARRAYP`.
    pub fn is_obarray(&self, obj: LispObject) -> bool {
        obj.is_vectorlike()
            && matches!(self.vectors.get(obj.vector_idx().0), Vectorlike::Obarray(_))
    }

    /// C: `XVECTOR`-level access to a vectorlike's payload (the printer
    /// and GC dispatch on the pseudovector type this way).
    pub fn vectorlike(&self, obj: LispObject) -> &Vectorlike {
        self.vectors.get(obj.vector_idx().0)
    }

    /// C: `Fset_text_properties`, src/textprop.c — the minimal slice the
    /// reader's `#(...)` syntax needs (see `LispString::props`). Replaces
    /// the properties of chars [BEG, END): existing intervals are split
    /// at the boundaries; a nil PLIST just removes. Panics like the C
    /// signals on bad ranges or an odd-length plist (Phase 2 turns these
    /// into conditions); returns Err strings until then.
    pub fn set_text_properties(
        &mut self,
        string: LispObject,
        beg: usize,
        end: usize,
        plist: LispObject,
    ) -> Result<(), String> {
        // C: validate_plist — pairs counted by a do/while, so a dotted
        // tail after an even run is accepted, and a non-list PLIST is
        // wrapped as (PLIST nil).
        let plist = if plist.is_nil() {
            plist
        } else if plist.is_cons() {
            let mut tail = plist;
            loop {
                tail = self.cdr(tail);
                if !tail.is_cons() {
                    return Err("Odd length text property list".into());
                }
                tail = self.cdr(tail);
                if !tail.is_cons() {
                    break;
                }
            }
            plist
        } else {
            // C: return list2 (list, Qnil).
            let tail = self.cons(Qnil, Qnil);
            self.cons(plist, tail)
        };
        // A dotted tail survives validate_plist (its do/while only counts
        // pairs) but the property machinery walks plists properly and
        // signals; oracle: reading #("ab" 0 2 (x 1 . y)) errors
        // "Wrong type argument: listp, y".
        let mut tail = plist;
        while tail.is_cons() {
            tail = self.cdr(tail);
        }
        if !tail.is_nil() {
            return Err("Wrong type argument: listp".into());
        }

        let len = self.string(string).nchars();
        if beg > end || end > len {
            return Err(format!("Args out of range: {beg}, {end}"));
        }
        if beg == end {
            return Ok(());
        }

        let s = self.strings.get_mut(string.string_idx().0);
        let mut new: Vec<(usize, usize, LispObject)> = Vec::with_capacity(s.props.len() + 1);
        let mut inserted = false;
        for &(is, ie, ip) in &s.props {
            // Pieces strictly before the new range.
            if is < beg {
                new.push((is, ie.min(beg), ip));
            }
            // Insert the new interval once we're past its start.
            if !inserted && ie > beg {
                if !plist.is_nil() {
                    new.push((beg, end, plist));
                }
                inserted = true;
            }
            // Pieces strictly after the new range.
            if ie > end {
                new.push((end.max(is), ie, ip));
            }
        }
        if !inserted && !plist.is_nil() {
            new.push((beg, end, plist));
        }
        new.sort_by_key(|&(s, _, _)| s);
        s.props = new;
        Ok(())
    }

    /// C: `OBARRAYP` + `XOBARRAY`, src/lisp.h.
    pub fn obarray(&self, obarray: LispObject) -> &Obarray {
        match self.vectors.get(obarray.vector_idx().0) {
            Vectorlike::Obarray(o) => o,
            other => panic!("not an obarray: {other:?}"),
        }
    }

    /// C: `Fobarray_clear`, src/lread.c — remove all symbols: back to the
    /// default bucket count, every bucket empty. (Like C, the contained
    /// symbols' interned status is not touched.)
    pub fn obarray_clear(&mut self, obarray: LispObject) {
        let o = self.obarray_mut(obarray);
        *o = Obarray::with_bits(OBARRAY_DEFAULT_BITS);
    }

    fn obarray_mut(&mut self, obarray: LispObject) -> &mut Obarray {
        match self.vectors.get_mut(obarray.vector_idx().0) {
            Vectorlike::Obarray(o) => o,
            other => panic!("not an obarray: {other:?}"),
        }
    }

    /// The default obarray. C: `initial_obarray` / the `Vobarray` variable
    /// (which becomes a real Lisp variable in Phase 2).
    pub fn initial_obarray(&self) -> LispObject {
        self.initial_obarray
    }

    // ----------------------------------------------------------------
    // Interning. C: src/lread.c.
    // ----------------------------------------------------------------

    /// C: `oblookup`, src/lread.c. NAME is compared by byte length,
    /// char length, and bytes — so a unibyte and a multibyte symbol name
    /// with identical bytes but different char counts are distinct,
    /// exactly as in C.
    pub fn oblookup_in(&self, obarray: LispObject, name_bytes: &[u8], nchars: usize) -> ObLookup {
        let oa = self.obarray(obarray);
        let bucket = oa.index_for(name_bytes);
        let head = oa.buckets[bucket];
        if head.is_symbol() {
            let mut cur = head.symbol_idx();
            loop {
                let sym = self.symbols.get(cur.0);
                let name = self.strings.get(sym.name.string_idx().0);
                if name.nbytes() == name_bytes.len()
                    && name.nchars() == nchars
                    && name.bytes() == name_bytes
                {
                    return ObLookup::Found {
                        symbol: LispObject::from_symbol_index(cur),
                        bucket,
                    };
                }
                match sym.next {
                    Some(next) => cur = next,
                    None => break,
                }
            }
        }
        ObLookup::NotFound { bucket }
    }

    /// C: `intern_sym`, src/lread.c — insert SYM at the front of BUCKET.
    fn intern_sym(&mut self, sym: LispObject, obarray: LispObject, bucket: usize) -> LispObject {
        let in_initial = obarray == self.initial_obarray;
        let sidx = sym.symbol_idx();

        self.symbols.get_mut(sidx.0).interned = if in_initial {
            Interned::InternedInInitialObarray
        } else {
            Interned::Interned
        };

        // C: keywords interned in the initial obarray become self-valued
        // constants and are marked special.
        let name = self.symbols.get(sidx.0).name;
        let starts_with_colon =
            self.strings.get(name.string_idx().0).bytes().first() == Some(&b':');
        if starts_with_colon && in_initial {
            let s = self.symbols.get_mut(sidx.0);
            s.trapped_write = TrappedWrite::NoWrite;
            s.declared_special = true;
            s.value = sym;
        }

        let oa = self.obarray_mut(obarray);
        let head = oa.buckets[bucket];
        oa.buckets[bucket] = sym;
        oa.count += 1;
        let needs_grow = oa.count > oa.size();

        self.symbols.get_mut(sidx.0).next = if head.is_symbol() {
            Some(head.symbol_idx())
        } else {
            None
        };

        if needs_grow {
            self.grow_obarray(obarray);
        }
        sym
    }

    /// C: `grow_obarray`, src/lread.c — double the bucket array and
    /// rehash every chain (old buckets in ascending order, each chain
    /// front-to-back, re-inserting at the front of the new bucket).
    fn grow_obarray(&mut self, obarray: LispObject) {
        let (old_buckets, old_bits) = {
            let oa = self.obarray_mut(obarray);
            let new_bits = oa.size_bits + 1;
            // C: error ("Obarray too big") — becomes a Lisp signal in
            // Phase 2.
            assert!(new_bits <= OBARRAY_MAX_BITS, "Obarray too big");
            let old = std::mem::replace(
                &mut oa.buckets,
                vec![LispObject::from_fixnum(0); 1usize << new_bits],
            );
            let old_bits = oa.size_bits;
            oa.size_bits = new_bits;
            (old, old_bits)
        };
        let _ = old_bits;

        for head in old_buckets {
            if !head.is_symbol() {
                continue;
            }
            let mut cur = Some(head.symbol_idx());
            while let Some(sidx) = cur {
                let next = self.symbols.get(sidx.0).next;
                let name = self.symbols.get(sidx.0).name;
                let bucket = {
                    let name_bytes = self.strings.get(name.string_idx().0).bytes();
                    // Borrow gymnastics: compute index before taking the
                    // obarray mutably.
                    self.obarray(obarray).index_for(name_bytes)
                };
                let prev_head = {
                    let oa = self.obarray_mut(obarray);
                    std::mem::replace(&mut oa.buckets[bucket], LispObject::from_symbol_index(sidx))
                };
                self.symbols.get_mut(sidx.0).next = if prev_head.is_symbol() {
                    Some(prev_head.symbol_idx())
                } else {
                    None
                };
                cur = next;
            }
        }
    }

    /// C: `Fintern` (via `intern_driver`), src/lread.c, for the common
    /// case of a Rust string in the initial obarray.
    /// (Symbol shorthands — `oblookup_considering_shorthand` — are reader
    /// machinery and arrive with Phase 1.)
    pub fn intern(&mut self, name: &str) -> LispObject {
        self.intern_in(self.initial_obarray, name)
    }

    /// C: `Fintern` with an explicit obarray.
    pub fn intern_in(&mut self, obarray: LispObject, name: &str) -> LispObject {
        match self.oblookup_in(obarray, name.as_bytes(), name.chars().count()) {
            ObLookup::Found { symbol, .. } => symbol,
            ObLookup::NotFound { bucket } => {
                // C: intern_driver — make the name string, the symbol,
                // then intern_sym.
                let string = self.make_string(name);
                let sym = self.make_symbol(string);
                self.intern_sym(sym, obarray, bucket)
            }
        }
    }

    /// C: the `intern_driver` path of `read0`'s symbol case, src/lread.c —
    /// intern by raw name bytes with explicit char count and
    /// multibyteness. Used by the reader, which may produce symbol names
    /// containing any bytes.
    pub fn intern_bytes_in(
        &mut self,
        obarray: LispObject,
        name_bytes: &[u8],
        nchars: usize,
        multibyte: bool,
    ) -> LispObject {
        match self.oblookup_in(obarray, name_bytes, nchars) {
            ObLookup::Found { symbol, .. } => symbol,
            ObLookup::NotFound { bucket } => {
                let string = self.make_specified_string(name_bytes, nchars, multibyte);
                let sym = self.make_symbol(string);
                self.intern_sym(sym, obarray, bucket)
            }
        }
    }

    /// C: `Fintern_soft`, src/lread.c, NAME given as a Rust string:
    /// the interned symbol or `Qnil`.
    pub fn intern_soft(&self, name: &str) -> LispObject {
        self.intern_soft_in(self.initial_obarray, name)
    }

    pub fn intern_soft_in(&self, obarray: LispObject, name: &str) -> LispObject {
        match self.oblookup_in(obarray, name.as_bytes(), name.chars().count()) {
            ObLookup::Found { symbol, .. } => symbol,
            ObLookup::NotFound { .. } => Qnil,
        }
    }

    /// C: `Fintern_soft` with a symbol argument: that exact symbol if it
    /// is the one interned under its name, else nil.
    pub fn intern_soft_symbol(&self, symbol: LispObject) -> LispObject {
        let name = self.symbol(symbol).name;
        let (bytes, nchars) = {
            let s = self.string(name);
            (s.bytes().to_vec(), s.nchars())
        };
        match self.oblookup_in(self.initial_obarray, &bytes, nchars) {
            ObLookup::Found { symbol: found, .. } if found == symbol => symbol,
            _ => Qnil,
        }
    }

    /// C: `Funintern`, src/lread.c. NAME is a symbol or a string handle;
    /// returns true iff a symbol was removed. When NAME is a symbol, only
    /// that exact symbol is removed. The removed symbol's `next` link is
    /// left stale, exactly as in C (see `Symbol::next`).
    pub fn unintern(&mut self, name: LispObject, obarray: LispObject) -> bool {
        let string = if name.is_symbol() {
            self.symbol(name).name
        } else {
            assert!(
                name.is_string(),
                "unintern: NAME must be a symbol or string"
            );
            name
        };
        let (bytes, nchars) = {
            let s = self.string(string);
            (s.bytes().to_vec(), s.nchars())
        };

        let (sym, bucket) = match self.oblookup_in(obarray, &bytes, nchars) {
            ObLookup::NotFound { .. } => return false,
            ObLookup::Found { symbol, bucket } => (symbol, bucket),
        };
        // C: "If arg was a symbol, don't delete anything but that symbol
        // itself."
        if name.is_symbol() && name != sym {
            return false;
        }

        let sidx = sym.symbol_idx();
        self.symbols.get_mut(sidx.0).interned = Interned::Uninterned;

        let head = self.obarray(obarray).buckets[bucket];
        debug_assert!(head.is_symbol());
        if head == sym {
            let next = self.symbols.get(sidx.0).next;
            self.obarray_mut(obarray).buckets[bucket] = match next {
                Some(n) => LispObject::from_symbol_index(n),
                None => LispObject::from_fixnum(0),
            };
        } else {
            let mut prev = head.symbol_idx();
            loop {
                let next = self
                    .symbols
                    .get(prev.0)
                    .next
                    .expect("chain must contain symbol");
                if next == sidx {
                    self.symbols.get_mut(prev.0).next = self.symbols.get(sidx.0).next;
                    break;
                }
                prev = next;
            }
        }
        self.obarray_mut(obarray).count -= 1;
        true
    }

    /// Convenience for tests: unintern by Rust string from an obarray.
    pub fn unintern_name(&mut self, name: &str, obarray: LispObject) -> bool {
        let string = self.make_string(name);
        self.unintern(string, obarray)
    }

    /// All symbols of OBARRAY in iteration order. C: `DOOBARRAY` /
    /// `map_obarray` (src/lisp.h, src/lread.c): buckets in ascending
    /// index order, each chain front to back. This is `mapatoms` order.
    pub fn obarray_symbols(&self, obarray: LispObject) -> Vec<LispObject> {
        let mut result = Vec::new();
        let oa = self.obarray(obarray);
        for &head in &oa.buckets {
            if !head.is_symbol() {
                continue;
            }
            let mut cur = Some(head.symbol_idx());
            while let Some(sidx) = cur {
                result.push(LispObject::from_symbol_index(sidx));
                cur = self.symbols.get(sidx.0).next;
            }
        }
        result
    }

    /// Bucket-by-bucket view, including empty buckets.
    /// C: `Finternal__obarray_buckets`, src/lread.c (chain order).
    pub fn obarray_buckets(&self, obarray: LispObject) -> Vec<Vec<LispObject>> {
        let oa = self.obarray(obarray);
        let mut result = Vec::with_capacity(oa.size());
        for &head in &oa.buckets {
            let mut bucket = Vec::new();
            let mut cur = if head.is_symbol() {
                Some(head.symbol_idx())
            } else {
                None
            };
            while let Some(sidx) = cur {
                bucket.push(LispObject::from_symbol_index(sidx));
                cur = self.symbols.get(sidx.0).next;
            }
            result.push(bucket);
        }
        result
    }

    // ----------------------------------------------------------------
    // GC roots.
    // ----------------------------------------------------------------

    /// Protect OBJ across future safepoints. Pops must balance pushes
    /// (C's dynamic-extent GCPRO discipline, made explicit).
    pub fn push_root(&mut self, obj: LispObject) {
        self.roots.push(obj);
    }

    pub fn pop_root(&mut self) -> LispObject {
        self.roots.pop().expect("pop_root on empty root stack")
    }

    pub fn root_depth(&self) -> usize {
        self.roots.len()
    }

    // ----------------------------------------------------------------
    // Garbage collection. C: garbage_collect / process_mark_stack /
    // sweep, src/alloc.c.
    // ----------------------------------------------------------------

    /// GC stress aid: when enabled, collected slots are never reused, so
    /// any access through a handle to a collected object hits the arena
    /// liveness assertion (debug builds) instead of aliasing a new
    /// object. Memory grows without bound; tests only.
    pub fn set_debug_no_reuse(&mut self, no_reuse: bool) {
        self.symbols.reuse_freed = !no_reuse;
        self.conses.reuse_freed = !no_reuse;
        self.strings.reuse_freed = !no_reuse;
        self.vectors.reuse_freed = !no_reuse;
        self.floats.reuse_freed = !no_reuse;
    }

    /// C: `maybe_gc`, src/lisp.h — collect iff enough has been consed.
    /// This is the only place collection happens implicitly; call it at
    /// safepoints only.
    pub fn maybe_gc(&mut self) {
        if self.consing_until_gc < 0 {
            self.garbage_collect();
        }
    }

    /// C: `garbage_collect`, src/alloc.c.
    pub fn garbage_collect(&mut self) -> GcStats {
        self.garbage_collect_with_extra_roots(&[])
    }

    /// [`Heap::garbage_collect`] with additional roots supplied by the
    /// caller for this collection only. The evaluator passes its specpdl,
    /// handler stack and backtrace contents this way (C: `mark_specpdl`
    /// and the handler/thread state marked from `garbage_collect`).
    pub fn garbage_collect_with_extra_roots(&mut self, extra: &[LispObject]) -> GcStats {
        // --- Mark. Roots per visit_static_gc_roots: every builtin
        // symbol (lispsym), the staticpro'd initial obarray, and our
        // explicit root stack (in place of the conservative stack scan).
        let mut worklist: Vec<LispObject> = Vec::with_capacity(self.roots.len() + extra.len() + 8);
        for i in 0..N_BUILTIN_SYMBOLS {
            worklist.push(LispObject::from_symbol_index(SymbolIdx(i as u32)));
        }
        worklist.push(self.initial_obarray);
        worklist.push(self.buffer_alist);
        worklist.push(self.buffer_defaults);
        worklist.extend_from_slice(&self.roots);
        worklist.extend_from_slice(extra);
        debug_assert!(self.weak_tables.is_empty());
        self.mark(worklist);
        self.mark_and_sweep_weak_table_contents();
        debug_assert!(self.weak_tables.is_empty());
        self.unchain_dead_markers();

        // --- Sweep.
        let stats = GcStats {
            freed_conses: self.conses.sweep(),
            freed_symbols: self.symbols.sweep(),
            freed_strings: self.strings.sweep(),
            freed_vectors: self.vectors.sweep(),
            freed_floats: self.floats.sweep(),
        };

        // Builtins are roots, so they can never be swept.
        debug_assert!((0..N_BUILTIN_SYMBOLS).all(|i| self.symbols.is_live(i as u32)));

        self.consing_until_gc = self.gc_cons_threshold;
        self.gcs_done += 1;
        stats
    }

    /// C: `process_mark_stack`, src/alloc.c — iterative marking with an
    /// explicit worklist (no recursion, so arbitrarily deep structures
    /// are safe).
    fn mark(&mut self, mut worklist: Vec<LispObject>) {
        while let Some(obj) = worklist.pop() {
            match obj.xtype() {
                LispType::Fixnum => {}

                LispType::Cons => {
                    let idx = obj.cons_idx().0;
                    if !self.conses.is_marked(idx) {
                        self.conses.set_mark(idx);
                        let cons = *self.conses.get(idx);
                        // C skips pushing a nil cdr; pure optimization,
                        // kept for symmetry with the source.
                        if !cons.cdr.is_nil() {
                            worklist.push(cons.cdr);
                        }
                        worklist.push(cons.car);
                    }
                }

                LispType::Float => {
                    // C: mark_object must cope with HASH_UNUSED_ENTRY_KEY,
                    // which is float-tagged but not an object.
                    if obj != LispObject::HASH_UNUSED_ENTRY_KEY {
                        self.floats.set_mark(obj.float_idx().0);
                    }
                }

                LispType::String => {
                    // C: set_string_marked + mark_interval_tree.
                    let sidx = obj.string_idx().0;
                    if !self.strings.is_marked(sidx) {
                        self.strings.set_mark(sidx);
                        let nprops = self.strings.get(sidx).props.len();
                        for k in 0..nprops {
                            worklist.push(self.strings.get(sidx).props[k].2);
                        }
                    }
                }

                LispType::Symbol => {
                    // C marks the whole bucket chain from here (the
                    // `nextsym` loop in process_mark_stack).
                    let mut sidx = obj.symbol_idx();
                    loop {
                        if self.symbols.is_marked(sidx.0) {
                            break;
                        }
                        self.symbols.set_mark(sidx.0);
                        let (name, value, function, plist, next, redirect) = {
                            let s = self.symbols.get(sidx.0);
                            (s.name, s.value, s.function, s.plist, s.next, s.redirect)
                        };
                        worklist.push(function);
                        worklist.push(plist);
                        match redirect {
                            // C: SYMBOL_PLAINVAL case (Forwarded variables
                            // keep their value here too; see `Fwd`).
                            Redirect::PlainVal | Redirect::Forwarded(_) => {
                                worklist.push(value);
                            }
                            // C: mark_localized_symbol — if the value is
                            // set up for a killed buffer restore its global
                            // binding; then mark where, valcell, defcell.
                            Redirect::Localized(idx) => {
                                let where_ = self.blvs[idx.0 as usize].where_;
                                if where_
                                    .is_some_and(|w| self.buffer(w).is_some_and(|b| !b.is_live()))
                                {
                                    let sym = LispObject::from_symbol_index(sidx);
                                    self.swap_in_global_binding(sym);
                                }
                                let blv = self.blvs[idx.0 as usize];
                                worklist.push(value);
                                if let Some(w) = blv.where_ {
                                    worklist.push(w);
                                }
                                worklist.push(blv.valcell);
                                worklist.push(blv.defcell);
                            }
                            // C: SYMBOL_VARALIAS marks the alias symbol.
                            Redirect::VarAlias(alias) => {
                                worklist.push(value);
                                worklist.push(alias);
                            }
                        }
                        // C: set_string_marked (name) + its interval tree.
                        worklist.push(name);
                        match next {
                            Some(n) => sidx = n,
                            None => break,
                        }
                    }
                }

                LispType::Vectorlike => {
                    let vidx = obj.vector_idx().0;
                    if !self.vectors.is_marked(vidx) {
                        self.vectors.set_mark(vidx);
                        match self.vectors.get(vidx) {
                            Vectorlike::Buffer(b) => {
                                // C: mark_buffer — the BVAR slots and the
                                // base buffer; never the marker chain
                                // (markers are weak, see
                                // unchain_dead_markers).
                                worklist.extend_from_slice(&b.slots);
                                if let Some(base) = b.base_buffer {
                                    worklist.push(base);
                                }
                                continue;
                            }
                            Vectorlike::Marker(m) => {
                                // C does not mark through a marker at
                                // all (a live buffer is kept by
                                // Vbuffer_alist); marking the buffer is
                                // harmless and keeps the handle valid.
                                if let Some(b) = m.buffer {
                                    worklist.push(b);
                                }
                                continue;
                            }
                            _ => {}
                        }
                        if let Vectorlike::HashTable(h) = self.vectors.get(vidx) {
                            // C: PVEC_HASH_TABLE in process_mark_stack.
                            worklist.push(h.test.name);
                            worklist.push(h.test.user_hash_function);
                            worklist.push(h.test.user_cmp_function);
                            if h.weakness == Weakness::None {
                                // The values pushed here may include
                                // HASH_UNUSED_ENTRY_KEY, which the Float
                                // case above copes with.
                                worklist.extend_from_slice(&h.key_and_value);
                            } else {
                                // For weak tables, don't mark the contents
                                // --- that's what makes it weak.
                                self.weak_tables.push(vidx);
                            }
                            continue;
                        }
                        // Push children one by one to keep borrows local.
                        let len = match self.vectors.get(vidx) {
                            Vectorlike::Normal(v)
                            | Vectorlike::Closure(v)
                            | Vectorlike::Record(v) => v.len(),
                            // C: mark_char_table — every Lisp slot (a
                            // sub-char-table's depth/min_char word is
                            // not one).
                            Vectorlike::CharTable(t) => t.nslots(),
                            Vectorlike::SubCharTable(t) => t.contents.len(),
                            Vectorlike::Obarray(o) => o.buckets.len(),
                            // C: PVEC_SUBR / PVEC_BIGNUM / PVEC_BOOL_VECTOR
                            // have no Lisp children to mark.
                            Vectorlike::Subr(_)
                            | Vectorlike::Bignum(_)
                            | Vectorlike::BoolVector(_) => 0,
                            Vectorlike::HashTable(_)
                            | Vectorlike::Buffer(_)
                            | Vectorlike::Marker(_) => unreachable!("handled above"),
                        };
                        for k in 0..len {
                            let child = match self.vectors.get(vidx) {
                                Vectorlike::Normal(v)
                                | Vectorlike::Closure(v)
                                | Vectorlike::Record(v) => v[k],
                                Vectorlike::CharTable(t) => t.slot(k),
                                Vectorlike::SubCharTable(t) => t.contents[k],
                                // C: PVEC_OBARRAY pushes every bucket;
                                // fixnum-0 entries are no-ops when popped.
                                Vectorlike::Obarray(o) => o.buckets[k],
                                Vectorlike::Subr(_)
                                | Vectorlike::Bignum(_)
                                | Vectorlike::HashTable(_)
                                | Vectorlike::BoolVector(_)
                                | Vectorlike::Buffer(_)
                                | Vectorlike::Marker(_) => {
                                    unreachable!("no slots")
                                }
                            };
                            worklist.push(child);
                        }
                    }
                }
            }
        }
    }

    /// C: `make_blv`, src/data.c — a buffer-local-value record for SYMBOL
    /// whose default is VALUE (the forwarded value when FWD is given).
    pub fn make_blv(&mut self, symbol: LispObject, fwd: Option<Fwd>, value: LispObject) -> BlvIdx {
        let tem = self.cons(symbol, value);
        self.blvs.push(Blv {
            local_if_set: false,
            found: false,
            fwd,
            where_: None,
            defcell: tem,
            valcell: tem,
        });
        BlvIdx((self.blvs.len() - 1) as u32)
    }

    /// C: `SYMBOL_BLV`.
    pub fn blv(&self, idx: BlvIdx) -> &Blv {
        &self.blvs[idx.0 as usize]
    }

    pub fn blv_mut(&mut self, idx: BlvIdx) -> &mut Blv {
        &mut self.blvs[idx.0 as usize]
    }

    /// C: `blv_value` — the loaded binding's value, `XCDR (valcell)`.
    pub fn blv_value(&self, idx: BlvIdx) -> LispObject {
        self.cdr(self.blvs[idx.0 as usize].valcell)
    }

    /// C: `set_blv_value`.
    pub fn set_blv_value(&mut self, idx: BlvIdx, value: LispObject) {
        let cell = self.blvs[idx.0 as usize].valcell;
        self.set_cdr(cell, value);
    }

    /// C: `do_symval_forwarding` for the forwarding kinds a blv can carry
    /// (`Lisp_Fwd_Int`/`Bool`/`Obj`): the value cell of the symbol.
    pub fn simple_fwd_value(&self, sym: LispObject) -> LispObject {
        self.symbol(sym).value
    }

    /// C: `store_symval_forwarding` for the same kinds, with a value known
    /// to be of the right type (it was checked when first stored).
    pub fn store_simple_fwd(&mut self, sym: LispObject, fwd: Fwd, value: LispObject) {
        let stored = match fwd {
            Fwd::Bool => {
                if value.is_nil() {
                    LispObject::NIL
                } else {
                    crate::symbol::Qt
                }
            }
            _ => value,
        };
        self.symbol_mut(sym).value = stored;
    }

    /// C: `swap_in_global_binding`, src/data.c — unload the loaded binding
    /// of localized SYMBOL and select its default binding.
    pub fn swap_in_global_binding(&mut self, sym: LispObject) {
        let Redirect::Localized(idx) = self.symbol(sym).redirect else {
            return;
        };
        let blv = self.blvs[idx.0 as usize];
        // Unload the previously loaded binding.
        if blv.fwd.is_some() {
            let v = self.simple_fwd_value(sym);
            self.set_blv_value(idx, v);
        }
        // Select the global binding in the symbol.
        self.blvs[idx.0 as usize].valcell = blv.defcell;
        if let Some(fwd) = blv.fwd {
            let v = self.cdr(blv.defcell);
            self.store_simple_fwd(sym, fwd, v);
        }
        // Indicate that the global binding is set up now.
        let b = &mut self.blvs[idx.0 as usize];
        b.where_ = None;
        b.found = false;
    }

    /// C: `unchain_dead_markers`, src/alloc.c — drop the markers that did
    /// not survive this collection from every live buffer's chain, before
    /// the sweep frees them.
    fn unchain_dead_markers(&mut self) {
        let n = self.vectors.len();
        for vidx in 0..n {
            if !self.vectors.is_live(vidx) || !self.vectors.is_marked(vidx) {
                continue;
            }
            let dead: Vec<usize> = match self.vectors.get(vidx) {
                Vectorlike::Buffer(b) => b
                    .text
                    .markers
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| !self.vectors.is_marked(m.vector_idx().0))
                    .map(|(i, _)| i)
                    .collect(),
                _ => continue,
            };
            if dead.is_empty() {
                continue;
            }
            if let Vectorlike::Buffer(b) = self.vectors.get_mut(vidx) {
                let mut i = 0;
                b.text.markers.retain(|_| {
                    let keep = !dead.contains(&i);
                    i += 1;
                    keep
                });
            }
        }
    }

    /// C: `survives_gc_p`, src/alloc.c — is OBJ already known to be live?
    /// Subrs are static in C and always survive; here one surviving only
    /// by that rule is marked by the caller so the sweep keeps it.
    fn survives_gc_p(&self, obj: LispObject) -> bool {
        match obj.xtype() {
            LispType::Fixnum => true,
            LispType::Symbol => self.symbols.is_marked(obj.symbol_idx().0),
            LispType::String => self.strings.is_marked(obj.string_idx().0),
            LispType::Vectorlike => {
                self.vectors.is_marked(obj.vector_idx().0)
                    || matches!(self.vectors.get(obj.vector_idx().0), Vectorlike::Subr(_))
            }
            LispType::Cons => self.conses.is_marked(obj.cons_idx().0),
            LispType::Float => self.floats.is_marked(obj.float_idx().0),
        }
    }

    /// Strictly "has the mark bit" (fixnums count as marked).
    fn marked_p(&self, obj: LispObject) -> bool {
        match obj.xtype() {
            LispType::Fixnum => true,
            LispType::Symbol => self.symbols.is_marked(obj.symbol_idx().0),
            LispType::String => self.strings.is_marked(obj.string_idx().0),
            LispType::Vectorlike => self.vectors.is_marked(obj.vector_idx().0),
            LispType::Cons => self.conses.is_marked(obj.cons_idx().0),
            LispType::Float => self.floats.is_marked(obj.float_idx().0),
        }
    }

    /// C: `mark_and_sweep_weak_table_contents`, src/alloc.c.
    fn mark_and_sweep_weak_table_contents(&mut self) {
        // Mark all keys and values that are in use. Keep on marking until
        // there is no more change. This is necessary for cases like
        // value-weak table A containing an entry X -> Y, where Y is used
        // in a key-weak table B, Z -> Y. If B comes after A in the list
        // of weak tables, X -> Y might be removed from A, although when
        // looking at B one finds that it shouldn't.
        loop {
            let mut marked = false;
            for k in 0..self.weak_tables.len() {
                let vidx = self.weak_tables[k];
                marked |= self.sweep_weak_table(vidx, false);
            }
            if !marked {
                break;
            }
        }
        // Remove hash table entries that aren't used.
        let tables = std::mem::take(&mut self.weak_tables);
        for vidx in tables {
            self.sweep_weak_table(vidx, true);
        }
    }

    /// C: `sweep_weak_table`, src/fns.c. REMOVE_ENTRIES_P means remove
    /// entries from the table that don't survive the current GC;
    /// otherwise mark the entries that are in use. Returns whether
    /// anything was marked.
    fn sweep_weak_table(&mut self, vidx: u32, remove_entries_p: bool) -> bool {
        let mut marked = false;
        let mut to_mark: Vec<LispObject> = Vec::new();
        let (n, weakness) = match self.vectors.get(vidx) {
            Vectorlike::HashTable(h) => (h.index_size(), h.weakness),
            _ => unreachable!("weak table list holds hash tables"),
        };
        for bucket in 0..n {
            // Follow collision chain, removing entries that don't survive
            // this garbage collection.
            let mut prev: i32 = -1;
            let mut i = match self.vectors.get(vidx) {
                Vectorlike::HashTable(h) => h.index_at(bucket),
                _ => unreachable!(),
            };
            while i >= 0 {
                let (key, value, next) = match self.vectors.get(vidx) {
                    Vectorlike::HashTable(h) => (h.key(i), h.value(i), h.next_at(i)),
                    _ => unreachable!(),
                };
                let key_known_to_survive_p = self.survives_gc_p(key);
                let value_known_to_survive_p = self.survives_gc_p(value);
                let remove_p =
                    !weakness.keep_entry_p(key_known_to_survive_p, value_known_to_survive_p);
                if remove_entries_p {
                    if remove_p {
                        if let Vectorlike::HashTable(h) = self.vectors.get_mut(vidx) {
                            h.remove_entry(bucket, prev, i);
                        }
                    } else {
                        prev = i;
                    }
                } else if !remove_p {
                    // Make sure key and value survive.
                    if !self.marked_p(key) {
                        to_mark.push(key);
                        marked = true;
                    }
                    if !self.marked_p(value) {
                        to_mark.push(value);
                        marked = true;
                    }
                }
                i = next;
            }
        }
        if !to_mark.is_empty() {
            self.mark(to_mark);
        }
        marked
    }

    // Live-object counts for tests and future `garbage-collect` stats.
    pub fn live_conses(&self) -> usize {
        self.conses.live_count()
    }
    pub fn live_symbols(&self) -> usize {
        self.symbols.live_count()
    }
    pub fn live_strings(&self) -> usize {
        self.strings.live_count()
    }
    pub fn live_vectors(&self) -> usize {
        self.vectors.live_count()
    }
    pub fn live_floats(&self) -> usize {
        self.floats.live_count()
    }
}
