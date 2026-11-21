//! C: src/fns.c — lists, sequences, property lists, equality, mapping,
//! features. Hash tables, `secure-hash`, base64 and string collation
//! arrive in later slices.

use std::collections::HashMap;

use lisp_core::character::{char_string, string_char_and_length};
use lisp_core::*;
use num_traits::{Signed, ToPrimitive};

use crate::interp::{EvalResult, Interp, Unwind};

/// C: `FOR_EACH_TAIL_INTERNAL`, src/lisp.h — Brent's teleporting
/// tortoise-hare cycle detection over a list's tails.
///
/// `step` yields each cons tail in turn; after it returns `None`, `tail`
/// is the terminating non-cons (`CHECK_LIST_END` target) and `cycle`
/// tells whether a cycle was detected instead (`FOR_EACH_TAIL` signals
/// `circular-list` with `tail`; `FOR_EACH_TAIL_SAFE` just stops).
pub struct TailIter {
    pub tail: LispObject,
    pub tortoise: LispObject,
    max: i64,
    n: i64,
    q: u16,
    pub cycle: bool,
    started: bool,
}

impl TailIter {
    pub fn new(list: LispObject) -> Self {
        TailIter {
            tail: list,
            tortoise: list,
            max: 2,
            n: 0,
            q: 2,
            cycle: false,
            started: false,
        }
    }

    /// Advance to the next cons tail; `None` at the end or on a cycle.
    pub fn step(&mut self, heap: &Heap) -> Option<LispObject> {
        if !self.started {
            self.started = true;
            return if self.tail.is_cons() {
                Some(self.tail)
            } else {
                None
            };
        }
        if !self.tail.is_cons() || self.cycle {
            return None;
        }
        // The increment expression of the C macro.
        self.tail = heap.cdr(self.tail);
        self.q = self.q.wrapping_sub(1);
        let check = if self.q != 0 {
            true
        } else {
            self.n -= 1;
            if 0 < self.n {
                true
            } else {
                self.max <<= 1;
                self.n = self.max;
                self.q = self.n as u16;
                self.n >>= 16;
                self.tortoise = self.tail;
                false
            }
        };
        if check && self.tail == self.tortoise {
            self.cycle = true;
            return None;
        }
        if self.tail.is_cons() {
            Some(self.tail)
        } else {
            None
        }
    }
}

impl Interp {
    /// Finish a `FOR_EACH_TAIL` loop: signal `circular-list` on a cycle,
    /// else `CHECK_LIST_END (tail, list)`.
    pub fn for_each_tail_end(&mut self, it: &TailIter, list: LispObject) -> Result<(), Unwind> {
        if it.cycle {
            return Err(self.circular_list(it.tail));
        }
        self.check_list_end(it.tail, list)
    }

    /// C: `list_length`, src/fns.c. Note `CHECK_LIST_END (list, list)`:
    /// the error data is the offending *tail*, not the original list.
    pub fn list_length(&mut self, list: LispObject) -> Result<usize, Unwind> {
        let mut n = 0usize;
        let mut it = TailIter::new(list);
        while it.step(&self.heap).is_some() {
            n += 1;
        }
        let tail = it.tail;
        self.for_each_tail_end(&it, tail)?;
        Ok(n)
    }

    /// C: `Flength`.
    pub fn flength(&mut self, sequence: LispObject) -> EvalResult {
        let val = if sequence.is_string() {
            self.heap.string(sequence).nchars()
        } else if sequence.is_cons() {
            self.list_length(sequence)?
        } else if sequence.is_nil() {
            0
        } else if let Some(n) = self.heap.pvsize(sequence) {
            n
        } else {
            return Err(self.wrong_type_argument(Qsequencep, sequence));
        };
        Ok(LispObject::from_fixnum(val as i64))
    }

    /// C: `Fproper_list_p` — the length as a fixnum, or nil.
    pub fn proper_list_p(&mut self, object: LispObject) -> LispObject {
        let mut len = 0i64;
        let mut last_tail = object;
        let mut it = TailIter::new(object);
        while let Some(tail) = it.step(&self.heap) {
            len += 1;
            last_tail = self.heap.cdr(tail);
        }
        if it.cycle || !last_tail.is_nil() {
            return Qnil;
        }
        LispObject::from_fixnum(len)
    }

    /// C: `Fassq`.
    pub fn fassq(&mut self, key: LispObject, alist: LispObject) -> EvalResult {
        let mut it = TailIter::new(alist);
        while let Some(tail) = it.step(&self.heap) {
            let elt = self.heap.car(tail);
            if elt.is_cons() && self.heap.car(elt) == key {
                return Ok(elt);
            }
        }
        self.for_each_tail_end(&it, alist)?;
        Ok(Qnil)
    }

    /// C: `assq_no_quit` — like `Fassq` but never signals (stops at a
    /// non-cons tail, loops forever on a cycle like C).
    pub fn assq_no_quit(&self, key: LispObject, alist: LispObject) -> LispObject {
        let mut tail = alist;
        while tail.is_cons() {
            let elt = self.heap.car(tail);
            if elt.is_cons() && self.heap.car(elt) == key {
                return elt;
            }
            tail = self.heap.cdr(tail);
        }
        Qnil
    }

    /// C: `Fmemq`.
    pub fn fmemq(&mut self, elt: LispObject, list: LispObject) -> EvalResult {
        let mut it = TailIter::new(list);
        while let Some(tail) = it.step(&self.heap) {
            if self.heap.car(tail) == elt {
                return Ok(tail);
            }
        }
        self.for_each_tail_end(&it, list)?;
        Ok(Qnil)
    }

    /// `Fmemq` without signaling (for internal lookups on well-formed
    /// lists).
    pub fn memq_no_quit(&self, elt: LispObject, list: LispObject) -> LispObject {
        let mut tail = list;
        while tail.is_cons() {
            if self.heap.car(tail) == elt {
                return tail;
            }
            tail = self.heap.cdr(tail);
        }
        Qnil
    }

    /// C: `Fmemql`.
    pub fn fmemql(&mut self, elt: LispObject, list: LispObject) -> EvalResult {
        if !elt.is_float() && self.heap.bignum(elt).is_none() {
            return self.fmemq(elt, list);
        }
        let mut it = TailIter::new(list);
        while let Some(tail) = it.step(&self.heap) {
            let tem = self.heap.car(tail);
            if self.feql(elt, tem) {
                return Ok(tail);
            }
        }
        self.for_each_tail_end(&it, list)?;
        Ok(Qnil)
    }

    /// C: `eq_comparable_value` — values for which `equal` is `eq`.
    fn eq_comparable_value(&self, x: LispObject) -> bool {
        x.is_symbol() || x.is_fixnum()
    }

    /// C: `Fmember`.
    pub fn fmember(&mut self, elt: LispObject, list: LispObject) -> EvalResult {
        if self.eq_comparable_value(elt) {
            return self.fmemq(elt, list);
        }
        let mut it = TailIter::new(list);
        while let Some(tail) = it.step(&self.heap) {
            let car = self.heap.car(tail);
            if !self.fequal(elt, car)?.is_nil() {
                return Ok(tail);
            }
        }
        self.for_each_tail_end(&it, list)?;
        Ok(Qnil)
    }

    /// C: `Fassoc`.
    pub fn fassoc(&mut self, key: LispObject, alist: LispObject, testfn: LispObject) -> EvalResult {
        if testfn.is_nil() && self.eq_comparable_value(key) {
            return self.fassq(key, alist);
        }
        let mut it = TailIter::new(alist);
        while let Some(tail) = it.step(&self.heap) {
            let car = self.heap.car(tail);
            if car.is_cons() {
                let k = self.heap.car(car);
                let hit = if testfn.is_nil() || testfn == Qequal {
                    !self.fequal(k, key)?.is_nil()
                } else if testfn == Qeq {
                    k == key
                } else {
                    !self.call2(testfn, k, key)?.is_nil()
                };
                if hit {
                    return Ok(car);
                }
            }
        }
        self.for_each_tail_end(&it, alist)?;
        Ok(Qnil)
    }

    /// C: `Frassq`.
    pub fn frassq(&mut self, key: LispObject, alist: LispObject) -> EvalResult {
        let mut it = TailIter::new(alist);
        while let Some(tail) = it.step(&self.heap) {
            let car = self.heap.car(tail);
            if car.is_cons() && self.heap.cdr(car) == key {
                return Ok(car);
            }
        }
        self.for_each_tail_end(&it, alist)?;
        Ok(Qnil)
    }

    /// C: `Frassoc`.
    pub fn frassoc(&mut self, key: LispObject, alist: LispObject) -> EvalResult {
        if self.eq_comparable_value(key) {
            return self.frassq(key, alist);
        }
        let mut it = TailIter::new(alist);
        while let Some(tail) = it.step(&self.heap) {
            let car = self.heap.car(tail);
            if car.is_cons() {
                let v = self.heap.cdr(car);
                if !self.fequal(v, key)?.is_nil() {
                    return Ok(car);
                }
            }
        }
        self.for_each_tail_end(&it, alist)?;
        Ok(Qnil)
    }

    /// C: `Fnthcdr` for a fixnum N held in Rust.
    pub fn fnthcdr(&mut self, n: i64, list: LispObject) -> EvalResult {
        self.fnthcdr_obj(LispObject::from_fixnum(n), list)
    }

    /// C: `Fnthcdr`, src/fns.c — N is a Lisp integer (fixnum or bignum).
    pub fn fnthcdr_obj(&mut self, n: LispObject, list: LispObject) -> EvalResult {
        let mut tail = list;
        self.check_integer(n)?;
        // A huge but in-range EMACS_INT that can be substituted for a
        // positive bignum while counting down. It does not introduce
        // miscounts because a list or cycle cannot possibly be this long,
        // and any counting error is fixed up later.
        let large_num: i64 = i64::MAX;
        let mut num: i64;
        if let Some(fix) = n.as_fixnum() {
            num = fix;
            // Speed up small lists by omitting circularity and quit
            // checking. C: SMALL_LIST_LEN_MAX = 127.
            if num <= 127 {
                while 0 < num {
                    if !tail.is_cons() {
                        self.check_list_end(tail, list)?;
                        return Ok(Qnil);
                    }
                    tail = self.heap.cdr(tail);
                    num -= 1;
                }
                return Ok(tail);
            }
        } else {
            if self.integer_value(n).is_negative() {
                return Ok(tail);
            }
            num = large_num;
        }
        let mut tortoise_num = num;
        let mut saved_tail = tail;
        let mut it = TailIter::new(tail);
        while let Some(t) = it.step(&self.heap) {
            // If the tortoise just jumped (which is rare), update
            // TORTOISE_NUM accordingly.
            if t == it.tortoise {
                tortoise_num = num;
            }
            saved_tail = self.heap.cdr(t);
            num -= 1;
            if num == 0 {
                return Ok(saved_tail);
            }
        }
        tail = saved_tail;
        if !tail.is_cons() {
            self.check_list_end(tail, list)?;
            return Ok(Qnil);
        }
        // TAIL is part of a cycle. Reduce NUM modulo the cycle length to
        // avoid going around this cycle repeatedly.
        let cycle_length = tortoise_num - num;
        let mut num = num as i128;
        if !n.is_fixnum() {
            // Undo any error introduced when LARGE_NUM was substituted
            // for N, by adding N - LARGE_NUM to NUM, using arithmetic
            // modulo CYCLE_LENGTH. (C's EMACS_INT arithmetic here cannot
            // overflow for any list that fits in memory; i128 keeps that
            // true unconditionally.)
            let cl = BigInt::from(cycle_length);
            let n_mod = (self.integer_value(n) % &cl).to_i128().unwrap_or(0);
            num += n_mod;
            num += (cycle_length - large_num % cycle_length) as i128;
        }
        num %= cycle_length as i128;
        // One last time through the cycle.
        while 0 < num {
            tail = self.heap.cdr(tail);
            num -= 1;
        }
        Ok(tail)
    }

    /// C: `Fnth` for a fixnum N held in Rust.
    pub fn fnth(&mut self, n: i64, list: LispObject) -> EvalResult {
        self.fnth_obj(LispObject::from_fixnum(n), list)
    }

    /// C: `Fnth`, src/fns.c.
    pub fn fnth_obj(&mut self, n: LispObject, list: LispObject) -> EvalResult {
        let t = self.fnthcdr_obj(n, list)?;
        self.fcar(t)
    }

    // ----------------------------------------------------------------
    // Property lists.
    // ----------------------------------------------------------------

    /// C: `plist_get` — EQ lookup, never signals.
    pub fn plist_get(&self, plist: LispObject, prop: LispObject) -> LispObject {
        let mut it = TailIter::new(plist);
        let mut tail = plist;
        while let Some(t) = it.step(&self.heap) {
            tail = t;
            let next = self.heap.cdr(tail);
            if !next.is_cons() {
                break;
            }
            if self.heap.car(tail) == prop {
                return self.heap.car(next);
            }
            // Skip the value: advance the iterator one extra step.
            it.tail = next;
        }
        let _ = tail;
        Qnil
    }

    /// C: `plist_put` — EQ update; signals `wrong-type-argument plistp`
    /// on a malformed plist and `circular-list` on a cycle.
    pub fn plist_put(
        &mut self,
        plist: LispObject,
        prop: LispObject,
        val: LispObject,
    ) -> EvalResult {
        let mut prev = Qnil;
        let mut it = TailIter::new(plist);
        while let Some(tail) = it.step(&self.heap) {
            let next = self.heap.cdr(tail);
            if !next.is_cons() {
                break;
            }
            if self.heap.car(tail) == prop {
                self.heap.set_car(next, val);
                return Ok(plist);
            }
            prev = tail;
            it.tail = next;
        }
        if it.cycle {
            return Err(self.circular_list(it.tail));
        }
        if !it.tail.is_nil() {
            return Err(self.wrong_type_argument(Qplistp, plist));
        }
        let rest = if prev.is_nil() {
            plist
        } else {
            self.heap.cdr(self.heap.cdr(prev))
        };
        let cell = self.heap.cons(val, rest);
        let newcell = self.heap.cons(prop, cell);
        if prev.is_nil() {
            return Ok(newcell);
        }
        let pv = self.heap.cdr(prev);
        self.heap.set_cdr(pv, newcell);
        Ok(plist)
    }

    /// `plist_put` for startup tables (well-formed by construction).
    pub fn plist_put_no_quit(
        &mut self,
        plist: LispObject,
        prop: LispObject,
        val: LispObject,
    ) -> LispObject {
        self.plist_put(plist, prop, val)
            .expect("startup plist is well-formed")
    }

    /// C: `plist_member`.
    pub fn plist_member(&mut self, plist: LispObject, prop: LispObject) -> EvalResult {
        let mut it = TailIter::new(plist);
        while let Some(tail) = it.step(&self.heap) {
            if self.heap.car(tail) == prop {
                return Ok(tail);
            }
            let next = self.heap.cdr(tail);
            if !next.is_cons() {
                it.tail = next;
                break;
            }
            it.tail = next;
        }
        if it.cycle {
            return Err(self.circular_list(it.tail));
        }
        if !it.tail.is_nil() {
            return Err(self.wrong_type_argument(Qplistp, plist));
        }
        Ok(Qnil)
    }

    /// C: `Fget`.
    pub fn fget(&mut self, symbol: LispObject, propname: LispObject) -> EvalResult {
        self.check_symbol(symbol)?;
        let env = self.var(Qoverriding_plist_environment);
        let entry = self.fassq(symbol, env)?;
        let overriding = if entry.is_cons() {
            self.heap.cdr(entry)
        } else {
            Qnil
        };
        let propval = self.plist_get(overriding, propname);
        if !propval.is_nil() {
            return Ok(propval);
        }
        Ok(self.plist_get(self.heap.symbol(symbol).plist, propname))
    }

    /// C: `Fput`.
    pub fn fput(
        &mut self,
        symbol: LispObject,
        propname: LispObject,
        value: LispObject,
    ) -> EvalResult {
        self.check_symbol(symbol)?;
        let plist = self.heap.symbol(symbol).plist;
        let new = self.plist_put(plist, propname, value)?;
        self.heap.symbol_mut(symbol).plist = new;
        Ok(value)
    }

    // ----------------------------------------------------------------
    // Equality.
    // ----------------------------------------------------------------

    /// C: `same_float` — bitwise identity.
    pub fn same_float(&self, a: LispObject, b: LispObject) -> bool {
        self.heap.float_value(a).to_bits() == self.heap.float_value(b).to_bits()
    }

    /// C: `Feql`.
    pub fn feql(&self, a: LispObject, b: LispObject) -> bool {
        if a.is_float() {
            b.is_float() && self.same_float(a, b)
        } else if let Some(ba) = self.heap.bignum(a) {
            self.heap.bignum(b).is_some_and(|bb| ba == bb)
        } else {
            a == b
        }
    }

    /// C: `Fequal`.
    pub fn fequal(&mut self, a: LispObject, b: LispObject) -> EvalResult {
        let mut ht: Option<HashMap<LispObject, Vec<LispObject>>> = None;
        let eq = self.internal_equal(a, b, EqualKind::Plain, 0, &mut ht)?;
        Ok(if eq { Qt } else { Qnil })
    }

    /// C: `internal_equal`, src/fns.c.
    fn internal_equal(
        &mut self,
        o1: LispObject,
        o2: LispObject,
        kind: EqualKind,
        depth: i32,
        ht: &mut Option<HashMap<LispObject, Vec<LispObject>>>,
    ) -> Result<bool, Unwind> {
        let mut o1 = o1;
        let mut o2 = o2;
        let mut depth = depth;
        loop {
            if depth > 10 {
                if depth > 200 {
                    return Err(self.error("Stack overflow in equal"));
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
                    while let Some(tail) = it.step(&self.heap) {
                        if !o2.is_cons() {
                            return Ok(false);
                        }
                        let a = self.heap.car(tail);
                        let b = self.heap.car(o2);
                        if !self.internal_equal(a, b, kind, depth + 1, ht)? {
                            return Ok(false);
                        }
                        o2 = self.heap.cdr(o2);
                        if self.heap.cdr(tail) == o2 {
                            return Ok(true);
                        }
                    }
                    if it.cycle {
                        return Err(self.circular_list(it.tail));
                    }
                    o1 = it.tail;
                    depth += 1;
                    continue; // tail_recurse
                }
                LispType::Vectorlike => {
                    // Compare bignums by value (C: BIGNUMP → mpz_cmp).
                    if let (Some(b1), Some(b2)) = (self.heap.bignum(o1), self.heap.bignum(o2)) {
                        return Ok(b1 == b2);
                    }
                    // Pseudovectors have the type encoded in the size
                    // field, so this test checks the type too.
                    let same_kind = matches!(
                        (self.heap.vectorlike(o1), self.heap.vectorlike(o2)),
                        (Vectorlike::Normal(_), Vectorlike::Normal(_))
                            | (Vectorlike::Closure(_), Vectorlike::Closure(_))
                            | (Vectorlike::Record(_), Vectorlike::Record(_))
                    );
                    if !same_kind {
                        // Obarrays and subrs: only `eq` objects are equal
                        // (C: PVEC_* below PVEC_CLOSURE compare false).
                        return Ok(false);
                    }
                    let size = self.heap.pvsize(o1).unwrap();
                    if self.heap.pvsize(o2) != Some(size) {
                        return Ok(false);
                    }
                    for i in 0..size {
                        let v1 = self.heap.vector_ref(o1, i);
                        let v2 = self.heap.vector_ref(o2, i);
                        if !self.internal_equal(v1, v2, kind, depth + 1, ht)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                LispType::String => {
                    let (s1, s2) = (self.heap.string(o1), self.heap.string(o2));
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
    /// stand-in: same interval boundaries with `equal` plists would be
    /// too lenient — C's `intervals_equal` requires the same properties
    /// with `eq` values.
    fn compare_string_intervals(&mut self, s1: LispObject, s2: LispObject) -> Result<bool, Unwind> {
        let i1 = self.heap.string(s1).intervals().to_vec();
        let i2 = self.heap.string(s2).intervals().to_vec();
        if i1.len() != i2.len() {
            return Ok(false);
        }
        for ((b1, e1, p1), (b2, e2, p2)) in i1.iter().zip(i2.iter()) {
            if b1 != b2 || e1 != e2 || !self.intervals_equal(*p1, *p2)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// C: `intervals_equal_1` on two plists: same length, every property
    /// of one present in the other with an `eq` value.
    fn intervals_equal(&mut self, p1: LispObject, p2: LispObject) -> Result<bool, Unwind> {
        let l1 = self.list_length(p1)?;
        let l2 = self.list_length(p2)?;
        if l1 != l2 {
            return Ok(false);
        }
        let mut tail = p1;
        while tail.is_cons() {
            let prop = self.heap.car(tail);
            let v1 = self.heap.car(self.heap.cdr(tail));
            let m = self.plist_member(p2, prop)?;
            if m.is_nil() {
                return Ok(false);
            }
            let v2 = self.heap.car(self.heap.cdr(m));
            if v1 != v2 {
                return Ok(false);
            }
            tail = self.heap.cdr(self.heap.cdr(tail));
        }
        Ok(true)
    }

    // ----------------------------------------------------------------
    // Destructive and copying list operations.
    // ----------------------------------------------------------------

    /// C: `Fdelq`.
    pub fn fdelq(&mut self, elt: LispObject, list: LispObject) -> EvalResult {
        let mut list = list;
        let mut prev = Qnil;
        let mut it = TailIter::new(list);
        while let Some(tail) = it.step(&self.heap) {
            let tem = self.heap.car(tail);
            if elt == tem {
                let next = self.heap.cdr(tail);
                if prev.is_nil() {
                    list = next;
                } else {
                    self.heap.set_cdr(prev, next);
                }
            } else {
                prev = tail;
            }
        }
        self.for_each_tail_end(&it, list)?;
        Ok(list)
    }

    /// C: `Fdelete`.
    pub fn fdelete(&mut self, elt: LispObject, seq: LispObject) -> EvalResult {
        if self.heap.is_plain_vector(seq) {
            let n = self.heap.pvsize(seq).unwrap();
            let mut kept = Vec::new();
            for i in 0..n {
                let v = self.heap.vector_ref(seq, i);
                if self.fequal(elt, v)?.is_nil() {
                    kept.push(v);
                }
            }
            if kept.len() == n {
                return Ok(seq);
            }
            let out = self.heap.make_vector(kept.len(), Qnil);
            for (i, v) in kept.into_iter().enumerate() {
                self.heap.vector_set(out, i, v);
            }
            return Ok(out);
        }
        if seq.is_string() {
            let Some(c) = elt.as_fixnum() else {
                return Ok(seq);
            };
            let (bytes, multibyte) = {
                let s = self.heap.string(seq);
                (s.bytes().to_vec(), s.is_multibyte())
            };
            let mut out = Vec::with_capacity(bytes.len());
            let mut nchars = 0usize;
            let mut i = 0;
            let mut removed = false;
            while i < bytes.len() {
                let (ch, len) = if multibyte {
                    string_char_and_length(&bytes[i..])
                } else {
                    (bytes[i] as u32, 1)
                };
                if ch as i64 == c {
                    removed = true;
                } else {
                    out.extend_from_slice(&bytes[i..i + len]);
                    nchars += 1;
                }
                i += len;
            }
            if !removed {
                return Ok(seq);
            }
            return Ok(self.heap.make_specified_string(&out, nchars, multibyte));
        }
        let mut seq = seq;
        let mut prev = Qnil;
        let mut it = TailIter::new(seq);
        while let Some(tail) = it.step(&self.heap) {
            let tem = self.heap.car(tail);
            if !self.fequal(elt, tem)?.is_nil() {
                let next = self.heap.cdr(tail);
                if prev.is_nil() {
                    seq = next;
                } else {
                    self.heap.set_cdr(prev, next);
                }
            } else {
                prev = tail;
            }
        }
        self.for_each_tail_end(&it, seq)?;
        Ok(seq)
    }

    /// C: `Fnreverse`.
    pub fn fnreverse(&mut self, seq: LispObject) -> EvalResult {
        if seq.is_nil() {
            return Ok(seq);
        }
        if seq.is_cons() {
            let mut prev = Qnil;
            let mut tail = seq;
            while tail.is_cons() {
                let next = self.heap.cdr(tail);
                // If SEQ contains a cycle, attempting to reverse it in-place
                // will inevitably come back to SEQ.
                if next == seq {
                    return Err(self.circular_list(seq));
                }
                self.heap.set_cdr(tail, prev);
                prev = tail;
                tail = next;
            }
            self.check_list_end(tail, seq)?;
            return Ok(prev);
        }
        if self.heap.is_plain_vector(seq) {
            let size = self.heap.pvsize(seq).unwrap();
            for i in 0..size / 2 {
                let a = self.heap.vector_ref(seq, i);
                let b = self.heap.vector_ref(seq, size - i - 1);
                self.heap.vector_set(seq, i, b);
                self.heap.vector_set(seq, size - i - 1, a);
            }
            return Ok(seq);
        }
        if seq.is_string() {
            return self.freverse(seq);
        }
        Err(self.wrong_type_argument(Qarrayp, seq))
    }

    /// C: `Freverse`.
    pub fn freverse(&mut self, seq: LispObject) -> EvalResult {
        if seq.is_nil() {
            return Ok(Qnil);
        }
        if seq.is_cons() {
            let mut new = Qnil;
            let mut it = TailIter::new(seq);
            while let Some(tail) = it.step(&self.heap) {
                let car = self.heap.car(tail);
                new = self.heap.cons(car, new);
            }
            // C: FOR_EACH_TAIL (seq) ... CHECK_LIST_END (seq, seq) — the
            // advanced tail is the error datum.
            let tail = it.tail;
            self.for_each_tail_end(&it, tail)?;
            return Ok(new);
        }
        if self.heap.is_plain_vector(seq) {
            let size = self.heap.pvsize(seq).unwrap();
            let new = self.heap.make_vector(size, Qnil);
            for i in 0..size {
                let v = self.heap.vector_ref(seq, size - i - 1);
                self.heap.vector_set(new, i, v);
            }
            return Ok(new);
        }
        if seq.is_string() {
            let (bytes, nchars, multibyte) = {
                let s = self.heap.string(seq);
                (s.bytes().to_vec(), s.nchars(), s.is_multibyte())
            };
            if !multibyte {
                let mut b = bytes;
                b.reverse();
                return Ok(self.heap.make_unibyte_string(&b));
            }
            let mut chars: Vec<&[u8]> = Vec::with_capacity(nchars);
            let mut i = 0;
            while i < bytes.len() {
                let (_, len) = string_char_and_length(&bytes[i..]);
                chars.push(&bytes[i..i + len]);
                i += len;
            }
            let mut out = Vec::with_capacity(bytes.len());
            for c in chars.iter().rev() {
                out.extend_from_slice(c);
            }
            return Ok(self.heap.make_multibyte_string(out, nchars));
        }
        Err(self.wrong_type_argument(Qsequencep, seq))
    }

    /// C: `Fnconc`. A dotted argument is accepted (its last cons gets the
    /// new cdr); only a cycle signals.
    pub fn fnconc(&mut self, args: &[LispObject]) -> EvalResult {
        let mut args = args.to_vec();
        let mut val = Qnil;
        let nargs = args.len();
        for argnum in 0..nargs {
            let tem = args[argnum];
            if tem.is_nil() {
                continue;
            }
            if val.is_nil() {
                val = tem;
            }
            if argnum + 1 == nargs {
                break;
            }
            self.check_cons(tem)?;
            let mut tail = tem;
            let mut it = TailIter::new(tem);
            while let Some(t) = it.step(&self.heap) {
                tail = t;
            }
            if it.cycle {
                return Err(self.circular_list(it.tail));
            }
            let next = args[argnum + 1];
            self.heap.set_cdr(tail, next);
            if next.is_nil() {
                // C: args[argnum + 1] = tail.
                args[argnum + 1] = tail;
            }
        }
        Ok(val)
    }

    /// C: `concat_to_list`, src/fns.c — `append`.
    pub fn concat_to_list(&mut self, args: &[LispObject], last_tail: LispObject) -> EvalResult {
        // Collect every element (strings contribute their characters).
        let mut elems: Vec<LispObject> = Vec::new();
        for &arg in args {
            self.sequence_elements(arg, &mut elems)?;
        }
        let mut result = last_tail;
        for &e in elems.iter().rev() {
            result = self.heap.cons(e, result);
        }
        Ok(result)
    }

    /// The elements of SEQ (a list, vector, record, closure, or string
    /// as characters), or `wrong-type-argument sequencep`.
    pub fn sequence_elements(
        &mut self,
        seq: LispObject,
        out: &mut Vec<LispObject>,
    ) -> Result<(), Unwind> {
        if seq.is_nil() {
            return Ok(());
        }
        if seq.is_cons() {
            let mut it = TailIter::new(seq);
            while let Some(tail) = it.step(&self.heap) {
                out.push(self.heap.car(tail));
            }
            // C: FOR_EACH_TAIL (arg) ... CHECK_LIST_END (arg, arg) — the
            // dotted tail is the error datum.
            let tail = it.tail;
            self.for_each_tail_end(&it, tail)?;
            return Ok(());
        }
        if seq.is_string() {
            let s = self.heap.string(seq);
            let bytes = s.bytes();
            if s.is_multibyte() {
                let mut i = 0;
                while i < bytes.len() {
                    let (c, len) = string_char_and_length(&bytes[i..]);
                    out.push(LispObject::from_fixnum(c as i64));
                    i += len;
                }
            } else {
                for &b in bytes {
                    out.push(LispObject::from_fixnum(b as i64));
                }
            }
            return Ok(());
        }
        if let Some(n) = self.heap.pvsize(seq) {
            for i in 0..n {
                out.push(self.heap.vector_ref(seq, i));
            }
            return Ok(());
        }
        Err(self.wrong_type_argument(Qsequencep, seq))
    }

    /// C: `concat_to_vector`.
    pub fn concat_to_vector(&mut self, args: &[LispObject]) -> EvalResult {
        let mut elems = Vec::new();
        for &arg in args {
            self.sequence_elements(arg, &mut elems)?;
        }
        let v = self.heap.make_vector(elems.len(), Qnil);
        for (i, e) in elems.into_iter().enumerate() {
            self.heap.vector_set(v, i, e);
        }
        Ok(v)
    }

    /// C: `concat_to_string` — `concat`: strings, and lists/vectors of
    /// characters; text properties are carried over.
    pub fn concat_to_string(&mut self, args: &[LispObject]) -> EvalResult {
        let mut bytes: Vec<u8> = Vec::new();
        let mut nchars = 0usize;
        let mut multibyte = false;
        let mut props: Vec<(usize, usize, LispObject)> = Vec::new();
        // First pass: decide multibyteness (C: any multibyte string, or a
        // non-ASCII char from a list/vector, makes the result multibyte).
        for &arg in args {
            if arg.is_string() {
                if self.heap.string(arg).is_multibyte() {
                    multibyte = true;
                }
            } else if arg.is_nil() || arg.is_cons() || self.heap.pvsize(arg).is_some() {
                let mut elems = Vec::new();
                self.sequence_elements(arg, &mut elems)?;
                for e in elems {
                    let c = self.check_character(e)?;
                    if c > 0x7F && !lisp_core::character::char_byte8_p(c) {
                        multibyte = true;
                    } else if lisp_core::character::char_byte8_p(c) {
                        // A raw byte makes the result multibyte in C only
                        // if combined with multibyte content; handled by
                        // the str_as_unibyte fallback below.
                    }
                }
            } else {
                return Err(self.wrong_type_argument(Qsequencep, arg));
            }
        }
        let mut any_byte8 = false;
        for &arg in args {
            if arg.is_string() {
                let (abytes, anchars, amulti, aprops) = {
                    let s = self.heap.string(arg);
                    (
                        s.bytes().to_vec(),
                        s.nchars(),
                        s.is_multibyte(),
                        s.intervals().to_vec(),
                    )
                };
                for (b, e, p) in aprops {
                    props.push((b + nchars, e + nchars, p));
                }
                if amulti || !multibyte {
                    bytes.extend_from_slice(&abytes);
                } else {
                    // Unibyte source into a multibyte result: bytes
                    // 0x80..0xFF become raw-byte chars.
                    for &b in &abytes {
                        if b < 0x80 {
                            bytes.push(b);
                        } else {
                            char_string(lisp_core::character::byte8_to_char(b), &mut bytes);
                            any_byte8 = true;
                        }
                    }
                }
                nchars += anchars;
            } else {
                let mut elems = Vec::new();
                self.sequence_elements(arg, &mut elems)?;
                for e in elems {
                    let c = e.xfixnum() as u32;
                    if lisp_core::character::char_byte8_p(c) {
                        any_byte8 = true;
                    }
                    if multibyte {
                        char_string(c, &mut bytes);
                    } else if c < 0x100 {
                        bytes.push(c as u8);
                    } else {
                        char_string(c, &mut bytes);
                    }
                    nchars += 1;
                }
            }
        }
        let _ = any_byte8;
        let result = self.heap.make_specified_string(&bytes, nchars, multibyte);
        for (b, e, p) in props {
            let _ = self.heap.set_text_properties(result, b, e, p);
        }
        Ok(result)
    }

    /// C: `Fcopy_sequence`.
    pub fn fcopy_sequence(&mut self, arg: LispObject) -> EvalResult {
        if arg.is_nil() {
            return Ok(arg);
        }
        if arg.is_cons() {
            let mut elems = Vec::new();
            self.sequence_elements(arg, &mut elems)?;
            return Ok(self.heap.list(&elems));
        }
        if arg.is_string() {
            let (bytes, nchars, multibyte, props) = {
                let s = self.heap.string(arg);
                (
                    s.bytes().to_vec(),
                    s.nchars(),
                    s.is_multibyte(),
                    s.intervals().to_vec(),
                )
            };
            let r = self.heap.make_specified_string(&bytes, nchars, multibyte);
            for (b, e, p) in props {
                let _ = self.heap.set_text_properties(r, b, e, p);
            }
            return Ok(r);
        }
        if self.heap.is_plain_vector(arg) {
            let n = self.heap.pvsize(arg).unwrap();
            let v = self.heap.make_vector(n, Qnil);
            for i in 0..n {
                let e = self.heap.vector_ref(arg, i);
                self.heap.vector_set(v, i, e);
            }
            return Ok(v);
        }
        if self.heap.is_record(arg) {
            let n = self.heap.pvsize(arg).unwrap();
            let slots: Vec<LispObject> = (0..n).map(|i| self.heap.vector_ref(arg, i)).collect();
            return Ok(self.heap.make_record(slots));
        }
        if self.heap.is_closure(arg) {
            let n = self.heap.pvsize(arg).unwrap();
            let slots: Vec<LispObject> = (0..n).map(|i| self.heap.vector_ref(arg, i)).collect();
            return Ok(self.heap.make_closure(slots));
        }
        Err(self.wrong_type_argument(Qsequencep, arg))
    }

    // ----------------------------------------------------------------
    // Mapping.
    // ----------------------------------------------------------------

    /// C: `mapcar1` — call FN on each element of SEQ, collecting results
    /// (rooted while the calls run).
    fn mapcar1(
        &mut self,
        fun: LispObject,
        seq: LispObject,
        collect: bool,
    ) -> Result<Vec<LispObject>, Unwind> {
        let leni = self.flength(seq)?.xfixnum() as usize;
        let root_depth = self.root_depth();
        let r = (|| -> Result<Vec<LispObject>, Unwind> {
            let mut vals = Vec::with_capacity(if collect { leni } else { 0 });
            if self.heap.pvsize(seq).is_some() {
                for i in 0..leni {
                    let dummy = self.heap.vector_ref(seq, i);
                    let v = self.call1(fun, dummy)?;
                    if collect {
                        self.push_root(v);
                        vals.push(v);
                    }
                }
            } else if seq.is_string() {
                let mut elems = Vec::new();
                self.sequence_elements(seq, &mut elems)?;
                for c in elems {
                    let v = self.call1(fun, c)?;
                    if collect {
                        self.push_root(v);
                        vals.push(v);
                    }
                }
            } else {
                // A list. The sequence may be modified by FN, so stop at
                // the precomputed length like C.
                let mut tail = seq;
                let mut i = 0;
                while i < leni && tail.is_cons() {
                    let dummy = self.heap.car(tail);
                    let v = self.call1(fun, dummy)?;
                    if collect {
                        self.push_root(v);
                        vals.push(v);
                    }
                    tail = self.heap.cdr(tail);
                    i += 1;
                }
            }
            Ok(vals)
        })();
        while self.root_depth() > root_depth {
            self.pop_root();
        }
        r
    }

    // ----------------------------------------------------------------
    // Strings.
    // ----------------------------------------------------------------

    /// C: `Fstring_equal`.
    pub fn string_equal(&mut self, s1: LispObject, s2: LispObject) -> EvalResult {
        let s1 = if s1.is_symbol() {
            self.heap.symbol(s1).name
        } else {
            s1
        };
        let s2 = if s2.is_symbol() {
            self.heap.symbol(s2).name
        } else {
            s2
        };
        self.check_string(s1)?;
        self.check_string(s2)?;
        let (a, b) = (self.heap.string(s1), self.heap.string(s2));
        Ok(
            if a.nchars() == b.nchars() && a.nbytes() == b.nbytes() && a.bytes() == b.bytes() {
                Qt
            } else {
                Qnil
            },
        )
    }

    /// C: `Fstring_lessp` — compare by character codes.
    pub fn string_lessp(&mut self, s1: LispObject, s2: LispObject) -> EvalResult {
        let s1 = if s1.is_symbol() {
            self.heap.symbol(s1).name
        } else {
            s1
        };
        let s2 = if s2.is_symbol() {
            self.heap.symbol(s2).name
        } else {
            s2
        };
        self.check_string(s1)?;
        self.check_string(s2)?;
        let mut a = Vec::new();
        let mut b = Vec::new();
        self.sequence_elements(s1, &mut a)?;
        self.sequence_elements(s2, &mut b)?;
        let ac: Vec<i64> = a.iter().map(|x| x.xfixnum()).collect();
        let bc: Vec<i64> = b.iter().map(|x| x.xfixnum()).collect();
        Ok(if ac < bc { Qt } else { Qnil })
    }

    /// C: `validate_subarray` + `Fsubstring` for strings/vectors.
    pub fn fsubstring(
        &mut self,
        string: LispObject,
        from: LispObject,
        to: LispObject,
    ) -> EvalResult {
        let size = if string.is_string() {
            self.heap.string(string).nchars()
        } else if self.heap.is_plain_vector(string) {
            self.heap.pvsize(string).unwrap()
        } else {
            return Err(self.wrong_type_argument(Qarrayp, string));
        };
        let (f, t) = self.validate_subarray(string, from, to, size)?;
        if string.is_string() {
            let fb = self.string_char_to_byte(string, f);
            let tb = self.string_char_to_byte(string, t);
            let (bytes, multibyte, props) = {
                let s = self.heap.string(string);
                (
                    s.bytes()[fb..tb].to_vec(),
                    s.is_multibyte(),
                    s.intervals().to_vec(),
                )
            };
            let r = self.heap.make_specified_string(&bytes, t - f, multibyte);
            // C: copy_text_properties for the subrange.
            for (b, e, p) in props {
                let (nb, ne) = (b.max(f), e.min(t));
                if nb < ne {
                    let _ = self.heap.set_text_properties(r, nb - f, ne - f, p);
                }
            }
            Ok(r)
        } else {
            let v = self.heap.make_vector(t - f, Qnil);
            for i in f..t {
                let e = self.heap.vector_ref(string, i);
                self.heap.vector_set(v, i - f, e);
            }
            Ok(v)
        }
    }

    /// C: `validate_subarray`, src/fns.c.
    pub fn validate_subarray(
        &mut self,
        array: LispObject,
        from: LispObject,
        to: LispObject,
        size: usize,
    ) -> Result<(usize, usize), Unwind> {
        let size_i = size as i64;
        let f = if from.is_nil() {
            0
        } else if let Some(f) = from.as_fixnum() {
            if f < 0 { f + size_i } else { f }
        } else {
            return Err(self.wrong_type_argument(Qintegerp, from));
        };
        let t = if to.is_nil() {
            size_i
        } else if let Some(t) = to.as_fixnum() {
            if t < 0 { t + size_i } else { t }
        } else {
            return Err(self.wrong_type_argument(Qintegerp, to));
        };
        if !(0 <= f && f <= t && t <= size_i) {
            return Err(self.args_out_of_range_3(array, from, to));
        }
        Ok((f as usize, t as usize))
    }

    // ----------------------------------------------------------------
    // Features.
    // ----------------------------------------------------------------

    /// C: `Ffeaturep`.
    pub fn featurep(&mut self, feature: LispObject, subfeature: LispObject) -> EvalResult {
        self.check_symbol(feature)?;
        let features = self.var(Qfeatures);
        let tem = self.fmemq(feature, features)?;
        if !tem.is_nil() && !subfeature.is_nil() {
            let subs = self.fget(feature, Qsubfeatures)?;
            let m = self.fmember(subfeature, subs)?;
            return Ok(if m.is_nil() { Qnil } else { Qt });
        }
        Ok(if tem.is_nil() { Qnil } else { Qt })
    }

    /// C: `Fprovide`.
    pub fn provide(&mut self, feature: LispObject, subfeatures: LispObject) -> EvalResult {
        self.check_symbol(feature)?;
        self.check_list(subfeatures)?;
        let features = self.var(Qfeatures);
        let tem = self.fmemq(feature, features)?;
        if tem.is_nil() {
            let new = self.heap.cons(feature, features);
            self.set_var(Qfeatures, new);
        }
        if !subfeatures.is_nil() {
            self.fput(feature, Qsubfeatures, subfeatures)?;
        }
        // LOADHIST_ATTACH (Fcons (Qprovide, feature)) — Phase 7.
        // Run any load-hooks for this file.
        let alist = self.heap.intern("after-load-alist");
        let alist_val = self.find_symbol_value(alist)?;
        if alist_val != Qunbound {
            let tem = self.fassq(feature, alist_val)?;
            if tem.is_cons() {
                let hooks = self.heap.cdr(tem);
                let mut it = TailIter::new(hooks);
                while let Some(tail) = it.step(&self.heap) {
                    let f = self.heap.car(tail);
                    self.call0(f)?;
                }
            }
        }
        Ok(feature)
    }

    /// C: `Frequire` (the `load` path; recursive-require tracking and
    /// `require-with-check` are not ported).
    pub fn require(
        &mut self,
        feature: LispObject,
        filename: LispObject,
        noerror: LispObject,
    ) -> EvalResult {
        self.check_symbol(feature)?;
        let features = self.var(Qfeatures);
        let tem = self.fmemq(feature, features)?;
        if !tem.is_nil() {
            return Ok(feature);
        }
        let file = if filename.is_nil() {
            self.heap.symbol(feature).name
        } else {
            filename
        };
        let loaded = self.load(
            file,
            noerror,
            Qt,
            Qnil,
            if filename.is_nil() { Qt } else { Qnil },
        )?;
        if loaded.is_nil() {
            return Ok(Qnil);
        }
        let features = self.var(Qfeatures);
        let tem = self.fmemq(feature, features)?;
        if tem.is_nil() {
            let name = self.heap.symbol_name(feature).to_string();
            let fname = if file.is_string() {
                String::from_utf8_lossy(self.heap.string(file).bytes()).into_owned()
            } else {
                name.clone()
            };
            return Err(self.error_fmt(
                "Loading file %s failed to provide feature `%s'",
                &[&fname, &name],
            ));
        }
        Ok(feature)
    }

    // ----------------------------------------------------------------
    // Sorting. C: Fsort (src/sort.c, Emacs 30) — stable; a stable merge
    // sort produces the same order for the same predicate.
    // ----------------------------------------------------------------

    /// Stable sort of ITEMS. C (src/sort.c, Emacs 30): a stable timsort
    /// on the keys; REVERSE sorts in descending order while keeping
    /// equal elements in their original order (the predicate is applied
    /// with swapped arguments, not the result reversed).
    fn sort_vec(
        &mut self,
        items: &mut Vec<LispObject>,
        lessp: LispObject,
        key: LispObject,
        reverse: bool,
    ) -> Result<(), Unwind> {
        // Compute keys first (rooted), then merge sort by index.
        let n = items.len();
        let root_depth = self.root_depth();
        let r = (|| -> Result<(), Unwind> {
            let mut keys: Vec<LispObject> = Vec::with_capacity(n);
            for &x in items.iter() {
                let k = if key.is_nil() { x } else { self.call1(key, x)? };
                self.push_root(k);
                keys.push(k);
            }
            let mut idx: Vec<usize> = (0..n).collect();
            let mut buf = vec![0usize; n];
            self.merge_sort(&mut idx, &mut buf, &keys, lessp, reverse)?;
            let sorted: Vec<LispObject> = idx.iter().map(|&i| items[i]).collect();
            *items = sorted;
            Ok(())
        })();
        while self.root_depth() > root_depth {
            self.pop_root();
        }
        r
    }

    fn merge_sort(
        &mut self,
        idx: &mut [usize],
        buf: &mut [usize],
        keys: &[LispObject],
        lessp: LispObject,
        reverse: bool,
    ) -> Result<(), Unwind> {
        let n = idx.len();
        if n <= 1 {
            return Ok(());
        }
        let mid = n / 2;
        {
            let (l, r) = idx.split_at_mut(mid);
            let (bl, br) = buf.split_at_mut(mid);
            self.merge_sort(l, bl, keys, lessp, reverse)?;
            self.merge_sort(r, br, keys, lessp, reverse)?;
        }
        let (mut i, mut j, mut k) = (0, mid, 0);
        while i < mid && j < n {
            // Stable: take from the right only if right < left (or, in
            // reverse, right > left).
            let less = if reverse {
                self.sort_less(keys[idx[i]], keys[idx[j]], lessp)?
            } else {
                self.sort_less(keys[idx[j]], keys[idx[i]], lessp)?
            };
            if less {
                buf[k] = idx[j];
                j += 1;
            } else {
                buf[k] = idx[i];
                i += 1;
            }
            k += 1;
        }
        while i < mid {
            buf[k] = idx[i];
            i += 1;
            k += 1;
        }
        while j < n {
            buf[k] = idx[j];
            j += 1;
            k += 1;
        }
        idx.copy_from_slice(&buf[..n]);
        Ok(())
    }

    fn sort_less(
        &mut self,
        a: LispObject,
        b: LispObject,
        lessp: LispObject,
    ) -> Result<bool, Unwind> {
        if lessp.is_nil() {
            // C: value< — numbers, strings, symbols, lists... in order.
            return self.value_less(a, b);
        }
        Ok(!self.call2(lessp, a, b)?.is_nil())
    }

    /// C: `value<`, src/fns.c (the subset for numbers, strings, symbols,
    /// markers excluded, and lists/vectors compared lexicographically).
    pub fn value_less(&mut self, a: LispObject, b: LispObject) -> Result<bool, Unwind> {
        if self.numberp(a) && self.numberp(b) {
            return Ok(!self
                .arithcompare(a, b, crate::data::ArithComparison::Less)?
                .is_nil());
        }
        if a.is_string() && b.is_string() {
            return Ok(!self.string_lessp(a, b)?.is_nil());
        }
        if a.is_symbol() && b.is_symbol() {
            let (na, nb) = (self.heap.symbol(a).name, self.heap.symbol(b).name);
            return Ok(!self.string_lessp(na, nb)?.is_nil());
        }
        if (a.is_cons() || a.is_nil()) && (b.is_cons() || b.is_nil()) {
            let (mut x, mut y) = (a, b);
            while x.is_cons() && y.is_cons() {
                let (cx, cy) = (self.heap.car(x), self.heap.car(y));
                if self.value_less(cx, cy)? {
                    return Ok(true);
                }
                if self.value_less(cy, cx)? {
                    return Ok(false);
                }
                x = self.heap.cdr(x);
                y = self.heap.cdr(y);
            }
            if x.is_nil() {
                return Ok(!y.is_nil());
            }
            if y.is_nil() {
                return Ok(false);
            }
            return self.value_less(x, y);
        }
        if self.heap.is_plain_vector(a) && self.heap.is_plain_vector(b) {
            let (na, nb) = (self.heap.pvsize(a).unwrap(), self.heap.pvsize(b).unwrap());
            for i in 0..na.min(nb) {
                let (x, y) = (self.heap.vector_ref(a, i), self.heap.vector_ref(b, i));
                if self.value_less(x, y)? {
                    return Ok(true);
                }
                if self.value_less(y, x)? {
                    return Ok(false);
                }
            }
            return Ok(na < nb);
        }
        Err(self.xsignal2(Qtype_mismatch, a, b))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EqualKind {
    Plain,
    IncludingProperties,
}

fn bool_to_lisp(b: bool) -> LispObject {
    if b { Qt } else { Qnil }
}

// --------------------------------------------------------------------
// DEFUN wrappers.
// --------------------------------------------------------------------

fn f_identity(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(a[0])
}
fn f_length(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.flength(a[0])
}
fn f_safe_length(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let mut len = 0i64;
    let mut iter = TailIter::new(a[0]);
    while iter.step(&it.heap).is_some() {
        len += 1;
    }
    Ok(LispObject::from_fixnum(len))
}
fn f_proper_list_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.proper_list_p(a[0]))
}
/// C: `length_internal`, src/fns.c — count down LEN over the conses of
/// SEQUENCE; -1 if the list has at least LEN conses. A short LEN uses a
/// loop that ignores circularity and dotted tails; a long one signals
/// `circular-list` (and still accepts a dotted tail).
fn length_internal(it: &mut Interp, sequence: LispObject, len: i64) -> Result<i64, Unwind> {
    let mut len = len;
    let mut sequence = sequence;
    if len < 0xffff {
        while sequence.is_cons() {
            len -= 1;
            if len <= 0 {
                return Ok(-1);
            }
            sequence = it.heap.cdr(sequence);
        }
    } else {
        let mut iter = TailIter::new(sequence);
        while iter.step(&it.heap).is_some() {
            len -= 1;
            if len <= 0 {
                return Ok(-1);
            }
        }
        if iter.cycle {
            return Err(it.circular_list(iter.tail));
        }
    }
    Ok(len)
}
fn f_length_less(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (sequence, length) = (a[0], a[1]);
    let len = it.check_fixnum(length)?;
    if sequence.is_cons() {
        Ok(bool_to_lisp(length_internal(it, sequence, len)? != -1))
    } else {
        Ok(bool_to_lisp(it.flength(sequence)?.xfixnum() < len))
    }
}
fn f_length_greater(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (sequence, length) = (a[0], a[1]);
    let len = it.check_fixnum(length)?;
    if sequence.is_cons() {
        Ok(bool_to_lisp(length_internal(it, sequence, len + 1)? == -1))
    } else {
        Ok(bool_to_lisp(it.flength(sequence)?.xfixnum() > len))
    }
}
fn f_length_equal(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (sequence, length) = (a[0], a[1]);
    let len = it.check_fixnum(length)?;
    if len < 0 {
        return Ok(Qnil);
    }
    if sequence.is_cons() {
        Ok(bool_to_lisp(length_internal(it, sequence, len + 1)? == 1))
    } else {
        Ok(bool_to_lisp(it.flength(sequence)?.xfixnum() == len))
    }
}
fn f_string_bytes(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_string(a[0])?;
    Ok(LispObject::from_fixnum(it.heap.string(a[0]).nbytes() as i64))
}
fn f_string_equal(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.string_equal(a[0], a[1])
}
fn f_string_lessp(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.string_lessp(a[0], a[1])
}
fn f_append(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    if a.is_empty() {
        return Ok(Qnil);
    }
    let last = a[a.len() - 1];
    it.concat_to_list(&a[..a.len() - 1], last)
}
fn f_concat(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.concat_to_string(a)
}
fn f_vconcat(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.concat_to_vector(a)
}
fn f_copy_sequence(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fcopy_sequence(a[0])
}
fn f_copy_alist(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let alist = a[0];
    it.check_list(alist)?;
    if alist.is_nil() {
        return Ok(alist);
    }
    let mut elems = Vec::new();
    it.sequence_elements(alist, &mut elems)?;
    let mut copied = Vec::with_capacity(elems.len());
    for e in elems {
        if e.is_cons() {
            let (car, cdr) = (it.heap.car(e), it.heap.cdr(e));
            copied.push(it.heap.cons(car, cdr));
        } else {
            copied.push(e);
        }
    }
    Ok(it.heap.list(&copied))
}
fn f_substring(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fsubstring(a[0], a[1], a[2])
}
fn f_substring_no_properties(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let r = it.fsubstring(a[0], a[1], a[2])?;
    if r.is_string() {
        let (bytes, nchars, multibyte) = {
            let s = it.heap.string(r);
            (s.bytes().to_vec(), s.nchars(), s.is_multibyte())
        };
        return Ok(it.heap.make_specified_string(&bytes, nchars, multibyte));
    }
    Ok(r)
}
/// C: `Ftake`.
fn f_take(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (n, mut list) = (a[0], a[1]);
    let Some(mut m) = n.as_fixnum() else {
        return Err(it.wrong_type_argument(Qintegerp, n));
    };
    if m <= 0 {
        return Ok(Qnil);
    }
    it.check_list(list)?;
    if list.is_nil() {
        return Ok(Qnil);
    }
    let mut elems = vec![it.heap.car(list)];
    m -= 1;
    list = it.heap.cdr(list);
    while m > 0 && list.is_cons() {
        elems.push(it.heap.car(list));
        m -= 1;
        list = it.heap.cdr(list);
    }
    if m > 0 && !list.is_nil() {
        return Err(it.wrong_type_argument(Qlistp, list));
    }
    Ok(it.heap.list(&elems))
}
/// C: `Fntake`.
fn f_ntake(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (n, list) = (a[0], a[1]);
    let Some(mut m) = n.as_fixnum() else {
        return Err(it.wrong_type_argument(Qintegerp, n));
    };
    if m <= 0 {
        return Ok(Qnil);
    }
    it.check_list(list)?;
    let mut tail = list;
    m -= 1;
    while m > 0 && tail.is_cons() {
        tail = it.heap.cdr(tail);
        m -= 1;
    }
    if tail.is_cons() {
        it.heap.set_cdr(tail, Qnil);
    } else if !tail.is_nil() {
        return Err(it.wrong_type_argument(Qlistp, list));
    }
    Ok(list)
}
fn f_nthcdr(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fnthcdr_obj(a[0], a[1])
}
fn f_nth(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fnth_obj(a[0], a[1])
}
/// C: `Felt`.
fn f_elt(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (sequence, n) = (a[0], a[1]);
    if sequence.is_cons() || sequence.is_nil() {
        return it.fnth_obj(n, sequence);
    }
    if !it.arrayp(sequence) {
        return Err(it.wrong_type_argument(Qsequencep, sequence));
    }
    it.faref(sequence, n)
}
fn f_member(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fmember(a[0], a[1])
}
fn f_memq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fmemq(a[0], a[1])
}
fn f_memql(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fmemql(a[0], a[1])
}
fn f_assq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fassq(a[0], a[1])
}
fn f_assoc(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fassoc(a[0], a[1], a[2])
}
fn f_rassq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.frassq(a[0], a[1])
}
fn f_rassoc(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.frassoc(a[0], a[1])
}
fn f_delq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fdelq(a[0], a[1])
}
fn f_delete(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fdelete(a[0], a[1])
}
fn f_nreverse(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fnreverse(a[0])
}
fn f_reverse(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.freverse(a[0])
}
/// C: `Fsort` (src/sort.c): `(sort SEQ &key key lessp reverse in-place)`
/// or the old `(sort SEQ PREDICATE)` form.
fn f_sort(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let seq = a[0];
    let (mut key, mut lessp, mut reverse, mut inplace) = (Qnil, Qnil, Qnil, Qnil);
    if a.len() == 2 {
        // Old-style (sort SEQ PREDICATE): in-place, destructive.
        lessp = a[1];
        inplace = Qt;
    } else {
        let rest = &a[1..];
        if !rest.len().is_multiple_of(2) {
            return Err(it.error("Invalid argument list"));
        }
        let kkey = it.heap.intern(":key");
        let klessp = it.heap.intern(":lessp");
        let kreverse = it.heap.intern(":reverse");
        let kinplace = it.heap.intern(":in-place");
        let mut i = 0;
        while i < rest.len() {
            let (k, v) = (rest[i], rest[i + 1]);
            if k == kkey {
                key = v;
            } else if k == klessp {
                lessp = v;
            } else if k == kreverse {
                reverse = v;
            } else if k == kinplace {
                inplace = v;
            } else {
                return Err(it.signal_error("Invalid keyword argument", k));
            }
            i += 2;
        }
    }
    let mut items = Vec::new();
    if seq.is_nil() {
        return Ok(Qnil);
    }
    if !(seq.is_cons() || it.heap.is_plain_vector(seq)) {
        let pred = it.heap.intern("list-or-vector-p");
        return Err(it.wrong_type_argument(pred, seq));
    }
    it.sequence_elements(seq, &mut items)?;
    it.push_root(seq);
    let r = it.sort_vec(&mut items, lessp, key, !reverse.is_nil());
    it.pop_root();
    r?;
    if seq.is_cons() {
        if !inplace.is_nil() {
            let mut tail = seq;
            for &x in &items {
                it.heap.set_car(tail, x);
                tail = it.heap.cdr(tail);
            }
            Ok(seq)
        } else {
            Ok(it.heap.list(&items))
        }
    } else {
        let target = if !inplace.is_nil() {
            seq
        } else {
            it.heap.make_vector(items.len(), Qnil)
        };
        for (i, &x) in items.iter().enumerate() {
            it.heap.vector_set(target, i, x);
        }
        Ok(target)
    }
}

fn f_plist_get(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (plist, prop, predicate) = (a[0], a[1], a[2]);
    if predicate.is_nil() {
        return Ok(it.plist_get(plist, prop));
    }
    let mut iter = TailIter::new(plist);
    while let Some(tail) = iter.step(&it.heap) {
        let next = it.heap.cdr(tail);
        if !next.is_cons() {
            break;
        }
        let k = it.heap.car(tail);
        if !it.call2(predicate, k, prop)?.is_nil() {
            return Ok(it.heap.car(next));
        }
        iter.tail = next;
    }
    Ok(Qnil)
}
fn f_plist_put(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (plist, prop, val, predicate) = (a[0], a[1], a[2], a[3]);
    if predicate.is_nil() {
        return it.plist_put(plist, prop, val);
    }
    let mut prev = Qnil;
    let mut iter = TailIter::new(plist);
    while let Some(tail) = iter.step(&it.heap) {
        let next = it.heap.cdr(tail);
        if !next.is_cons() {
            break;
        }
        let k = it.heap.car(tail);
        if !it.call2(predicate, k, prop)?.is_nil() {
            it.heap.set_car(next, val);
            return Ok(plist);
        }
        prev = tail;
        iter.tail = next;
    }
    if iter.cycle {
        return Err(it.circular_list(iter.tail));
    }
    if !iter.tail.is_nil() {
        return Err(it.wrong_type_argument(Qplistp, plist));
    }
    let rest = if prev.is_nil() {
        plist
    } else {
        it.heap.cdr(it.heap.cdr(prev))
    };
    let cell = it.heap.cons(val, rest);
    let newcell = it.heap.cons(prop, cell);
    if prev.is_nil() {
        return Ok(newcell);
    }
    let pv = it.heap.cdr(prev);
    it.heap.set_cdr(pv, newcell);
    Ok(plist)
}
fn f_plist_member(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (plist, prop, predicate) = (a[0], a[1], a[2]);
    if predicate.is_nil() {
        return it.plist_member(plist, prop);
    }
    let mut iter = TailIter::new(plist);
    while let Some(tail) = iter.step(&it.heap) {
        let k = it.heap.car(tail);
        if !it.call2(predicate, k, prop)?.is_nil() {
            return Ok(tail);
        }
        let next = it.heap.cdr(tail);
        iter.tail = next;
        if !next.is_cons() {
            break;
        }
    }
    if iter.cycle {
        return Err(it.circular_list(iter.tail));
    }
    if !iter.tail.is_nil() {
        return Err(it.wrong_type_argument(Qplistp, plist));
    }
    Ok(Qnil)
}
fn f_get(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fget(a[0], a[1])
}
fn f_put(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fput(a[0], a[1], a[2])
}
fn f_eql(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(bool_to_lisp(it.feql(a[0], a[1])))
}
fn f_equal(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fequal(a[0], a[1])
}
fn f_equal_including_properties(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let mut ht = None;
    let eq = it.internal_equal(a[0], a[1], EqualKind::IncludingProperties, 0, &mut ht)?;
    Ok(bool_to_lisp(eq))
}
fn f_fillarray(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (array, item) = (a[0], a[1]);
    if it.heap.is_plain_vector(array) {
        let n = it.heap.pvsize(array).unwrap();
        for i in 0..n {
            it.heap.vector_set(array, i, item);
        }
        return Ok(array);
    }
    if array.is_string() {
        let c = it.check_character(item)?;
        let nchars = it.heap.string(array).nchars();
        let multibyte = it.heap.string(array).is_multibyte() || c > 0x7F;
        let mut bytes = Vec::new();
        for _ in 0..nchars {
            if multibyte {
                char_string(c, &mut bytes);
            } else {
                bytes.push(c as u8);
            }
        }
        it.heap.string_set_contents(array, bytes, nchars, multibyte);
        return Ok(array);
    }
    Err(it.wrong_type_argument(Qarrayp, array))
}
fn f_nconc(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.fnconc(a)
}
fn f_mapcar(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let vals = it.mapcar1(a[0], a[1], true)?;
    Ok(it.heap.list(&vals))
}
fn f_mapc(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.mapcar1(a[0], a[1], false)?;
    Ok(a[1])
}
fn f_mapcan(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let vals = it.mapcar1(a[0], a[1], true)?;
    if vals.is_empty() {
        return Ok(Qnil);
    }
    it.fnconc(&vals)
}
fn f_mapconcat(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (function, sequence, separator) = (a[0], a[1], a[2]);
    let vals = it.mapcar1(function, sequence, true)?;
    let mut parts: Vec<LispObject> = Vec::with_capacity(vals.len() * 2);
    for (i, v) in vals.into_iter().enumerate() {
        if i > 0 && !separator.is_nil() {
            parts.push(separator);
        }
        parts.push(v);
    }
    let root_depth = it.root_depth();
    for &p in &parts {
        it.push_root(p);
    }
    let r = it.concat_to_string(&parts);
    while it.root_depth() > root_depth {
        it.pop_root();
    }
    r
}
fn f_featurep(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.featurep(a[0], a[1])
}
fn f_provide(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.provide(a[0], a[1])
}
fn f_require(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.require(a[0], a[1], a[2])
}
/// C: `Frandom` — a different generator from Emacs's; only `(random N)`
/// range semantics are preserved, not the sequence.
fn f_random(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let limit = a[0];
    if limit == Qt || limit.is_string() {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        STATE.store(seed | 1, Ordering::Relaxed);
    }
    let mut x = STATE.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.store(x, Ordering::Relaxed);
    let v = (x >> 2) as i64; // 62 bits
    if let Some(n) = limit.as_fixnum()
        && n > 0
    {
        return Ok(LispObject::from_fixnum(v % n));
    }
    let _ = it;
    Ok(LispObject::from_fixnum(v))
}

/// C: `syms_of_fns` (ported subset).
pub fn syms_of_fns(it: &mut Interp) {
    it.defvar_lisp(Qoverriding_plist_environment, Qnil);
    // C: Vfeatures = list1 (Qemacs);
    it.defvar_lisp(Qfeatures, Qnil);
    let emacs = it.heap.intern("emacs");
    let f = it.heap.list(&[emacs]);
    it.set_var(Qfeatures, f);
    let v = it.heap.intern("after-load-alist");
    it.defvar_lisp(v, Qnil);

    it.defsubr("identity", 1, 1, f_identity);
    it.defsubr("random", 0, 1, f_random);
    it.defsubr("length", 1, 1, f_length);
    it.defsubr("safe-length", 1, 1, f_safe_length);
    it.defsubr("length<", 2, 2, f_length_less);
    it.defsubr("length>", 2, 2, f_length_greater);
    it.defsubr("length=", 2, 2, f_length_equal);
    it.defsubr("proper-list-p", 1, 1, f_proper_list_p);
    it.defsubr("string-bytes", 1, 1, f_string_bytes);
    it.defsubr("string-equal", 2, 2, f_string_equal);
    it.defsubr("string-lessp", 2, 2, f_string_lessp);
    it.defsubr("append", 0, MANY, f_append);
    it.defsubr("concat", 0, MANY, f_concat);
    it.defsubr("vconcat", 0, MANY, f_vconcat);
    it.defsubr("copy-sequence", 1, 1, f_copy_sequence);
    it.defsubr("copy-alist", 1, 1, f_copy_alist);
    it.defsubr("substring", 1, 3, f_substring);
    it.defsubr("substring-no-properties", 1, 3, f_substring_no_properties);
    it.defsubr("take", 2, 2, f_take);
    it.defsubr("ntake", 2, 2, f_ntake);
    it.defsubr("nthcdr", 2, 2, f_nthcdr);
    it.defsubr("nth", 2, 2, f_nth);
    it.defsubr("elt", 2, 2, f_elt);
    it.defsubr("member", 2, 2, f_member);
    it.defsubr("memq", 2, 2, f_memq);
    it.defsubr("memql", 2, 2, f_memql);
    it.defsubr("assq", 2, 2, f_assq);
    it.defsubr("assoc", 2, 3, f_assoc);
    it.defsubr("rassq", 2, 2, f_rassq);
    it.defsubr("rassoc", 2, 2, f_rassoc);
    it.defsubr("delq", 2, 2, f_delq);
    it.defsubr("delete", 2, 2, f_delete);
    it.defsubr("nreverse", 1, 1, f_nreverse);
    it.defsubr("reverse", 1, 1, f_reverse);
    it.defsubr("sort", 1, MANY, f_sort);
    it.defsubr("plist-get", 2, 3, f_plist_get);
    it.defsubr("get", 2, 2, f_get);
    it.defsubr("plist-put", 3, 4, f_plist_put);
    it.defsubr("put", 3, 3, f_put);
    it.defsubr("plist-member", 2, 3, f_plist_member);
    it.defsubr("eql", 2, 2, f_eql);
    it.defsubr("equal", 2, 2, f_equal);
    it.defsubr(
        "equal-including-properties",
        2,
        2,
        f_equal_including_properties,
    );
    it.defsubr("fillarray", 2, 2, f_fillarray);
    it.defsubr("nconc", 0, MANY, f_nconc);
    it.defsubr("mapconcat", 2, 3, f_mapconcat);
    it.defsubr("mapcar", 2, 2, f_mapcar);
    it.defsubr("mapc", 2, 2, f_mapc);
    it.defsubr("mapcan", 2, 2, f_mapcan);
    it.defsubr("featurep", 1, 2, f_featurep);
    it.defsubr("provide", 1, 2, f_provide);
    it.defsubr("require", 1, 3, f_require);
}
