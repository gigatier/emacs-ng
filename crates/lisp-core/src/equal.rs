//! C: `internal_equal`, src/fns.c, and `intervals_equal`, src/intervals.c
//! — structural equality. Pure functions over the heap; the evaluator
//! turns [`EqualError`] into the corresponding signals. They live here
//! because `equal`-keyed hash tables (built by the reader for
//! `#s(hash-table test equal ...)` literals) need them without an
//! evaluator.

use std::collections::HashMap;

use crate::heap::Heap;
use crate::object::{LispObject, LispType};
use crate::tail::TailIter;
use crate::vector::Vectorlike;

/// C: `enum equal_kind`, src/lisp.h (`EQUAL_NO_QUIT` is `EQUAL_PLAIN`
/// without quit checks; batch mode never quits).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EqualKind {
    /// C: `EQUAL_PLAIN`.
    Plain,
    /// C: `EQUAL_INCLUDING_PROPERTIES`.
    IncludingProperties,
}

/// The two ways `internal_equal` leaves through a signal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EqualError {
    /// C: `error ("Stack overflow in equal")` past depth 200.
    StackOverflow,
    /// C: `FOR_EACH_TAIL` → `circular_list (tail)`.
    CircularList(LispObject),
}

/// C: the `ht` argument of `internal_equal` — an `eq` table from object
/// to the objects it has already been compared with. Keyed on handles,
/// so a Rust map is the same thing.
pub type EqualTable = Option<HashMap<LispObject, Vec<LispObject>>>;

impl Heap {
    /// C: `same_float` — bitwise identity.
    pub fn same_float(&self, a: LispObject, b: LispObject) -> bool {
        self.float_value(a).to_bits() == self.float_value(b).to_bits()
    }

    /// C: `Feql` as a predicate: `eq`, or floats with identical bits, or
    /// bignums with equal values.
    pub fn eql(&self, a: LispObject, b: LispObject) -> bool {
        if a.is_float() {
            b.is_float() && self.same_float(a, b)
        } else if let Some(ba) = self.bignum(a) {
            self.bignum(b).is_some_and(|bb| ba == bb)
        } else {
            a == b
        }
    }

    /// C: `Fequal` as a predicate (`EQUAL_PLAIN`).
    pub fn equal(&self, a: LispObject, b: LispObject) -> Result<bool, EqualError> {
        let mut ht = None;
        self.internal_equal(a, b, EqualKind::Plain, 0, &mut ht)
    }

    /// C: `internal_equal`, src/fns.c.
    pub fn internal_equal(
        &self,
        o1: LispObject,
        o2: LispObject,
        kind: EqualKind,
        depth: i32,
        ht: &mut EqualTable,
    ) -> Result<bool, EqualError> {
        let mut o1 = o1;
        let mut o2 = o2;
        let mut depth = depth;
        loop {
            if depth > 10 {
                if depth > 200 {
                    return Err(EqualError::StackOverflow);
                }
                if o1.is_cons() || o1.is_vectorlike() {
                    let table = ht.get_or_insert_with(HashMap::new);
                    match table.get_mut(&o1) {
                        Some(seen) => {
                            // `o1' was seen already.
                            if seen.contains(&o2) {
                                return Ok(true);
                            }
                            seen.push(o2);
                        }
                        None => {
                            table.insert(o1, vec![o2]);
                        }
                    }
                }
            }
            if o1 == o2 {
                return Ok(true);
            }
            if o1.xtype() != o2.xtype() {
                return Ok(false);
            }
            match o1.xtype() {
                LispType::Float => return Ok(self.same_float(o1, o2)),
                LispType::Cons => {
                    let mut it = TailIter::new(o1);
                    while let Some(tail) = it.step(self) {
                        if !o2.is_cons() {
                            return Ok(false);
                        }
                        let a = self.car(tail);
                        let b = self.car(o2);
                        if !self.internal_equal(a, b, kind, depth + 1, ht)? {
                            return Ok(false);
                        }
                        o2 = self.cdr(o2);
                        if self.cdr(tail) == o2 {
                            return Ok(true);
                        }
                    }
                    if it.cycle {
                        return Err(EqualError::CircularList(it.tail));
                    }
                    o1 = it.tail;
                    depth += 1;
                    continue; // tail_recurse
                }
                LispType::Vectorlike => {
                    // Compare bignums by value (C: BIGNUMP → mpz_cmp).
                    if let (Some(b1), Some(b2)) = (self.bignum(o1), self.bignum(o2)) {
                        return Ok(b1 == b2);
                    }
                    // C: MARKERP (o1) — same buffer, and the same byte
                    // position unless both point nowhere.
                    if let Some(m1) = self.marker(o1) {
                        return Ok(match self.marker(o2) {
                            Some(m2) => {
                                m1.buffer == m2.buffer
                                    && (m1.buffer.is_none() || m1.bytepos == m2.bytepos)
                            }
                            None => false,
                        });
                    }
                    // Boolvectors are compared much like strings.
                    if let (Some(v1), Some(v2)) = (self.bool_vector(o1), self.bool_vector(o2)) {
                        return Ok(v1.size == v2.size && v1.data == v2.data);
                    }
                    // C: PVEC_CHAR_TABLE and PVEC_SUB_CHAR_TABLE sort
                    // above PVEC_CLOSURE, so they are compared slot by
                    // slot (the size word carries the type and count).
                    if self.is_char_table(o1) && self.is_char_table(o2) {
                        let n1 = self.char_table(o1).unwrap().nslots();
                        let n2 = self.char_table(o2).unwrap().nslots();
                        if n1 != n2 {
                            return Ok(false);
                        }
                        for i in 0..n1 {
                            let v1 = self.char_table(o1).unwrap().slot(i);
                            let v2 = self.char_table(o2).unwrap().slot(i);
                            if !self.internal_equal(v1, v2, kind, depth + 1, ht)? {
                                return Ok(false);
                            }
                        }
                        return Ok(true);
                    }
                    if self.is_sub_char_table(o1) && self.is_sub_char_table(o2) {
                        // Slot 0 is the C depth/min_char word, which
                        // `AREF` yields as a raw Lisp_Object: it is equal
                        // only when identical.
                        let (d1, m1, n1) = {
                            let t = self.sub_char_table(o1).unwrap();
                            (t.depth, t.min_char, t.contents.len())
                        };
                        let (d2, m2, n2) = {
                            let t = self.sub_char_table(o2).unwrap();
                            (t.depth, t.min_char, t.contents.len())
                        };
                        if d1 != d2 || m1 != m2 || n1 != n2 {
                            return Ok(false);
                        }
                        for i in 0..n1 {
                            let v1 = self.sub_char_table(o1).unwrap().contents[i];
                            let v2 = self.sub_char_table(o2).unwrap().contents[i];
                            if !self.internal_equal(v1, v2, kind, depth + 1, ht)? {
                                return Ok(false);
                            }
                        }
                        return Ok(true);
                    }
                    // Pseudovectors have the type encoded in the size
                    // field, so this test checks the type too. Aside from
                    // true vectors, closures and records, only `eq`
                    // pseudovectors are equal (C: the PVEC_* types below
                    // PVEC_CLOSURE are eliminated first).
                    let same_kind = matches!(
                        (self.vectorlike(o1), self.vectorlike(o2)),
                        (Vectorlike::Normal(_), Vectorlike::Normal(_))
                            | (Vectorlike::Closure(_), Vectorlike::Closure(_))
                            | (Vectorlike::Record(_), Vectorlike::Record(_))
                    );
                    if !same_kind {
                        return Ok(false);
                    }
                    let size = self.pvsize(o1).unwrap();
                    if self.pvsize(o2) != Some(size) {
                        return Ok(false);
                    }
                    for i in 0..size {
                        let v1 = self.vector_ref(o1, i);
                        let v2 = self.vector_ref(o2, i);
                        if !self.internal_equal(v1, v2, kind, depth + 1, ht)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                LispType::String => {
                    let (s1, s2) = (self.string(o1), self.string(o2));
                    let same = s1.nchars() == s2.nchars()
                        && s1.nbytes() == s2.nbytes()
                        && s1.bytes() == s2.bytes();
                    if !same {
                        return Ok(false);
                    }
                    if kind == EqualKind::IncludingProperties {
                        return self.compare_string_intervals(o1, o2);
                    }
                    return Ok(true);
                }
                _ => return Ok(false),
            }
        }
    }

    /// C: `compare_string_intervals`, src/intervals.c, over our interval
    /// stand-in (sorted, non-overlapping intervals with non-nil plists;
    /// the gaps are C's default intervals): walk both strings in
    /// lockstep and require `intervals_equal_1 (i1, i2, true)` on every
    /// stretch where either side's interval changes.
    fn compare_string_intervals(&self, s1: LispObject, s2: LispObject) -> Result<bool, EqualError> {
        let i1 = self.string(s1).intervals();
        let i2 = self.string(s2).intervals();
        let len = self.string(s1).nchars();
        let plist_at = |ivs: &[(usize, usize, LispObject)], pos: usize| -> LispObject {
            for &(b, e, p) in ivs {
                if b <= pos && pos < e {
                    return p;
                }
            }
            LispObject::NIL
        };
        // Positions where either side's interval starts or ends.
        let mut cuts: Vec<usize> = vec![0];
        for &(b, e, _) in i1.iter().chain(i2.iter()) {
            cuts.push(b);
            cuts.push(e);
        }
        cuts.retain(|&c| c < len);
        cuts.sort_unstable();
        cuts.dedup();
        for pos in cuts {
            let p1 = plist_at(i1, pos);
            let p2 = plist_at(i2, pos);
            if !self.intervals_equal(p1, p2, true)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// C: `intervals_equal_1`, src/intervals.c, on two interval plists:
    /// every property of the first is present in the second with an `eq`
    /// (or, with USE_EQUAL, `equal`) value, and the plists have the same
    /// length. A nil plist is C's default interval.
    fn intervals_equal(
        &self,
        plist0: LispObject,
        plist1: LispObject,
        use_equal: bool,
    ) -> Result<bool, EqualError> {
        if plist0.is_nil() && plist1.is_nil() {
            return Ok(true);
        }
        if plist0.is_nil() || plist1.is_nil() {
            return Ok(false);
        }
        let mut i0_cdr = plist0;
        let mut i1_cdr = plist1;
        while i0_cdr.is_cons() && i1_cdr.is_cons() {
            let i0_sym = self.car(i0_cdr);
            i0_cdr = self.cdr(i0_cdr);
            if !i0_cdr.is_cons() {
                return Ok(false);
            }
            let mut i1_val = plist1;
            while i1_val.is_cons() && self.car(i1_val) != i0_sym {
                i1_val = self.cdr(i1_val);
                if !i1_val.is_cons() {
                    return Ok(false);
                }
                i1_val = self.cdr(i1_val);
            }
            // i0 has something i1 doesn't.
            if i1_val.is_nil() {
                return Ok(false);
            }
            // i0 and i1 both have sym, but it has different values in each.
            if !i1_val.is_cons() {
                return Ok(false);
            }
            i1_val = self.cdr(i1_val);
            if !i1_val.is_cons() {
                return Ok(false);
            }
            let (v1, v0) = (self.car(i1_val), self.car(i0_cdr));
            let same = if use_equal {
                self.equal(v1, v0)?
            } else {
                v1 == v0
            };
            if !same {
                return Ok(false);
            }
            i0_cdr = self.cdr(i0_cdr);
            i1_cdr = self.cdr(i1_cdr);
            if !i1_cdr.is_cons() {
                return Ok(false);
            }
            i1_cdr = self.cdr(i1_cdr);
        }
        // Lengths of the two plists were equal.
        Ok(i0_cdr.is_nil() && i1_cdr.is_nil())
    }
}
