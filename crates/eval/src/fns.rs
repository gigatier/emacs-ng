//! C: src/fns.c — lists, sequences, property lists, equality, mapping,
//! features. Hash tables, `secure-hash`, base64 and string collation
//! arrive in later slices.

use lisp_core::character::{char_string, string_char_and_length};
use lisp_core::*;
use num_traits::{Signed, ToPrimitive};

use crate::interp::{EvalResult, Interp, Unwind};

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
        } else if let Some(bv) = self.heap.bool_vector(sequence) {
            bv.size
        } else if self.heap.is_char_table(sequence) {
            lisp_core::character::MAX_CHAR as usize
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
        self.heap.same_float(a, b)
    }

    /// C: `Feql`.
    pub fn feql(&self, a: LispObject, b: LispObject) -> bool {
        self.heap.eql(a, b)
    }

    /// C: `Fequal`.
    pub fn fequal(&mut self, a: LispObject, b: LispObject) -> EvalResult {
        let mut ht: EqualTable = None;
        let eq = self.internal_equal(a, b, EqualKind::Plain, 0, &mut ht)?;
        Ok(if eq { Qt } else { Qnil })
    }

    /// C: `internal_equal`, src/fns.c. The structural walk is
    /// `Heap::internal_equal` in lisp-core (the reader needs it for
    /// `equal`-keyed hash table literals); this turns its exits into the
    /// C signals.
    pub fn internal_equal(
        &mut self,
        o1: LispObject,
        o2: LispObject,
        kind: EqualKind,
        depth: i32,
        ht: &mut EqualTable,
    ) -> Result<bool, Unwind> {
        match self.heap.internal_equal(o1, o2, kind, depth, ht) {
            Ok(b) => Ok(b),
            Err(e) => Err(self.equal_error(e)),
        }
    }

    /// The signals behind `internal_equal`'s error exits.
    pub fn equal_error(&mut self, e: EqualError) -> Unwind {
        match e {
            EqualError::StackOverflow => self.error("Stack overflow in equal"),
            EqualError::CircularList(tail) => self.circular_list(tail),
        }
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
        // C: `else if (CONSP (seq)) ... else wrong_type_argument (Qsequencep, seq)`.
        if !seq.is_nil() && !seq.is_cons() {
            return Err(self.wrong_type_argument(Qsequencep, seq));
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
        if let Some(bv) = self.heap.bool_vector_mut(seq) {
            let size = bv.size;
            for i in 0..size / 2 {
                let tem = bv.bitref(i);
                let other = bv.bitref(size - i - 1);
                bv.set(i, other);
                bv.set(size - i - 1, tem);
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
        if let Some(bv) = self.heap.bool_vector(seq) {
            let size = bv.size;
            let mut new = BoolVector::new(size);
            for i in 0..size {
                new.set(i, bv.bitref(size - i - 1));
            }
            return Ok(self.heap.make_bool_vector(new));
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
        if let Some(bv) = self.heap.bool_vector(seq) {
            // C: bool_vector_ref — t or nil per bit.
            for i in 0..bv.size {
                out.push(if bv.bitref(i) { Qt } else { Qnil });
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
        if self.heap.is_char_table(arg) {
            return Ok(self.heap.copy_char_table(arg));
        }
        if let Some(bv) = self.heap.bool_vector(arg) {
            let copy = bv.clone();
            return Ok(self.heap.make_bool_vector(copy));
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
        if self.heap.is_char_table(seq) {
            return Err(self.wrong_type_argument(Qlistp, seq));
        }
        self.with_root_scope(|it| -> Result<Vec<LispObject>, Unwind> {
            let mut vals = Vec::with_capacity(if collect { leni } else { 0 });
            if it.heap.pvsize(seq).is_some() {
                for i in 0..leni {
                    let dummy = it.heap.vector_ref(seq, i);
                    let v = it.call1(fun, dummy)?;
                    if collect {
                        it.push_root(v);
                        vals.push(v);
                    }
                }
            } else if seq.is_string() || it.heap.is_bool_vector(seq) {
                let mut elems = Vec::new();
                it.sequence_elements(seq, &mut elems)?;
                for c in elems {
                    let v = it.call1(fun, c)?;
                    if collect {
                        it.push_root(v);
                        vals.push(v);
                    }
                }
            } else {
                // A list. The sequence may be modified by FN, so stop at
                // the precomputed length like C.
                let mut tail = seq;
                let mut i = 0;
                while i < leni && tail.is_cons() {
                    let dummy = it.heap.car(tail);
                    let v = it.call1(fun, dummy)?;
                    if collect {
                        it.push_root(v);
                        vals.push(v);
                    }
                    tail = it.heap.cdr(tail);
                    i += 1;
                }
            }
            Ok(vals)
        })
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
        self.with_root_scope(|it| -> Result<(), Unwind> {
            let mut keys: Vec<LispObject> = Vec::with_capacity(n);
            for &x in items.iter() {
                let k = if key.is_nil() { x } else { it.call1(key, x)? };
                it.push_root(k);
                keys.push(k);
            }
            let mut idx: Vec<usize> = (0..n).collect();
            let mut buf = vec![0usize; n];
            it.merge_sort(&mut idx, &mut buf, &keys, lessp, reverse)?;
            let sorted: Vec<LispObject> = idx.iter().map(|&i| items[i]).collect();
            *items = sorted;
            Ok(())
        })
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

fn bool_to_lisp(b: bool) -> LispObject {
    if b { Qt } else { Qnil }
}

// --------------------------------------------------------------------
// DEFUN wrappers.
// --------------------------------------------------------------------

crate::defsubr! {
    S_IDENTITY = "identity", min 1;
    fn f_identity(_it, argument) -> EvalResult {
        Ok(argument)
    }
}
crate::defsubr! {
    S_LENGTH = "length", min 1;
    fn f_length(it, sequence) -> EvalResult {
        it.flength(sequence)
    }
}
crate::defsubr! {
    S_SAFE_LENGTH = "safe-length", min 1;
    fn f_safe_length(it, list) -> EvalResult {
        let mut len = 0i64;
        let mut iter = TailIter::new(list);
        while iter.step(&it.heap).is_some() {
            len += 1;
        }
        Ok(LispObject::from_fixnum(len))
    }
}
crate::defsubr! {
    S_PROPER_LIST_P = "proper-list-p", min 1;
    fn f_proper_list_p(it, object) -> EvalResult {
        Ok(it.proper_list_p(object))
    }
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
crate::defsubr! {
    S_LENGTH_LESS = "length<", min 2;
    fn f_length_less(it, sequence, length) -> EvalResult {
        let len = it.check_fixnum(length)?;
        if sequence.is_cons() {
            Ok(bool_to_lisp(length_internal(it, sequence, len)? != -1))
        } else {
            Ok(bool_to_lisp(it.flength(sequence)?.xfixnum() < len))
        }
    }
}
crate::defsubr! {
    S_LENGTH_GREATER = "length>", min 2;
    fn f_length_greater(it, sequence, length) -> EvalResult {
        let len = it.check_fixnum(length)?;
        if sequence.is_cons() {
            Ok(bool_to_lisp(length_internal(it, sequence, len + 1)? == -1))
        } else {
            Ok(bool_to_lisp(it.flength(sequence)?.xfixnum() > len))
        }
    }
}
crate::defsubr! {
    S_LENGTH_EQUAL = "length=", min 2;
    fn f_length_equal(it, sequence, length) -> EvalResult {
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
}
crate::defsubr! {
    S_STRING_BYTES = "string-bytes", min 1;
    fn f_string_bytes(it, string) -> EvalResult {
        it.check_string(string)?;
        Ok(LispObject::from_fixnum(it.heap.string(string).nbytes() as i64))
    }
}
crate::defsubr! {
    S_STRING_EQUAL = "string-equal", min 2;
    fn f_string_equal(it, s1, s2) -> EvalResult {
        it.string_equal(s1, s2)
    }
}
crate::defsubr! {
    S_STRING_LESSP = "string-lessp", min 2;
    fn f_string_lessp(it, string1, string2) -> EvalResult {
        it.string_lessp(string1, string2)
    }
}
crate::defsubr! {
    S_APPEND = "append", min 0;
    fn f_append(it, &rest a) -> EvalResult {
        if a.is_empty() {
            return Ok(Qnil);
        }
        let last = a[a.len() - 1];
        it.concat_to_list(&a[..a.len() - 1], last)
    }
}
crate::defsubr! {
    S_CONCAT = "concat", min 0;
    fn f_concat(it, &rest a) -> EvalResult {
        it.concat_to_string(a)
    }
}
crate::defsubr! {
    S_VCONCAT = "vconcat", min 0;
    fn f_vconcat(it, &rest a) -> EvalResult {
        it.concat_to_vector(a)
    }
}
crate::defsubr! {
    S_COPY_SEQUENCE = "copy-sequence", min 1;
    fn f_copy_sequence(it, arg) -> EvalResult {
        it.fcopy_sequence(arg)
    }
}
crate::defsubr! {
    S_COPY_ALIST = "copy-alist", min 1;
    fn f_copy_alist(it, alist) -> EvalResult {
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
}
crate::defsubr! {
    S_SUBSTRING = "substring", min 1;
    fn f_substring(it, string, from, to) -> EvalResult {
        it.fsubstring(string, from, to)
    }
}
crate::defsubr! {
    S_SUBSTRING_NO_PROPERTIES = "substring-no-properties", min 1;
    fn f_substring_no_properties(it, string, from, to) -> EvalResult {
        let r = it.fsubstring(string, from, to)?;
        if r.is_string() {
            let (bytes, nchars, multibyte) = {
                let s = it.heap.string(r);
                (s.bytes().to_vec(), s.nchars(), s.is_multibyte())
            };
            return Ok(it.heap.make_specified_string(&bytes, nchars, multibyte));
        }
        Ok(r)
    }
}
crate::defsubr! {
    /// C: `Ftake`.
    S_TAKE = "take", min 2;
    fn f_take(it, n, list) -> EvalResult {
        let mut list = list;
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
}
crate::defsubr! {
    /// C: `Fntake`.
    S_NTAKE = "ntake", min 2;
    fn f_ntake(it, n, list) -> EvalResult {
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
}
crate::defsubr! {
    S_NTHCDR = "nthcdr", min 2;
    fn f_nthcdr(it, n, list) -> EvalResult {
        it.fnthcdr_obj(n, list)
    }
}
crate::defsubr! {
    S_NTH = "nth", min 2;
    fn f_nth(it, n, list) -> EvalResult {
        it.fnth_obj(n, list)
    }
}
crate::defsubr! {
    /// C: `Felt`.
    S_ELT = "elt", min 2;
    fn f_elt(it, sequence, n) -> EvalResult {
        if sequence.is_cons() || sequence.is_nil() {
            return it.fnth_obj(n, sequence);
        }
        if !it.arrayp(sequence) {
            return Err(it.wrong_type_argument(Qsequencep, sequence));
        }
        it.faref(sequence, n)
    }
}
crate::defsubr! {
    S_MEMBER = "member", min 2;
    fn f_member(it, elt, list) -> EvalResult {
        it.fmember(elt, list)
    }
}
crate::defsubr! {
    S_MEMQ = "memq", min 2;
    fn f_memq(it, elt, list) -> EvalResult {
        it.fmemq(elt, list)
    }
}
crate::defsubr! {
    S_MEMQL = "memql", min 2;
    fn f_memql(it, elt, list) -> EvalResult {
        it.fmemql(elt, list)
    }
}
crate::defsubr! {
    S_ASSQ = "assq", min 2;
    fn f_assq(it, key, alist) -> EvalResult {
        it.fassq(key, alist)
    }
}
crate::defsubr! {
    S_ASSOC = "assoc", min 2;
    fn f_assoc(it, key, alist, testfn) -> EvalResult {
        it.fassoc(key, alist, testfn)
    }
}
crate::defsubr! {
    S_RASSQ = "rassq", min 2;
    fn f_rassq(it, key, alist) -> EvalResult {
        it.frassq(key, alist)
    }
}
crate::defsubr! {
    S_RASSOC = "rassoc", min 2;
    fn f_rassoc(it, key, alist) -> EvalResult {
        it.frassoc(key, alist)
    }
}
crate::defsubr! {
    S_DELQ = "delq", min 2;
    fn f_delq(it, elt, list) -> EvalResult {
        it.fdelq(elt, list)
    }
}
crate::defsubr! {
    S_DELETE = "delete", min 2;
    fn f_delete(it, elt, seq) -> EvalResult {
        it.fdelete(elt, seq)
    }
}
crate::defsubr! {
    S_NREVERSE = "nreverse", min 1;
    fn f_nreverse(it, seq) -> EvalResult {
        it.fnreverse(seq)
    }
}
crate::defsubr! {
    S_REVERSE = "reverse", min 1;
    fn f_reverse(it, seq) -> EvalResult {
        it.freverse(seq)
    }
}
crate::defsubr! {
    /// C: `Fsort` (src/sort.c): `(sort SEQ &key key lessp reverse in-place)`
    /// or the old `(sort SEQ PREDICATE)` form.
    S_SORT = "sort", min 1;
    fn f_sort(it, &rest a) -> EvalResult {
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
        it.with_root(seq, |it| {
            it.sort_vec(&mut items, lessp, key, !reverse.is_nil())
        })?;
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
}

crate::defsubr! {
    S_PLIST_GET = "plist-get", min 2;
    fn f_plist_get(it, plist, prop, predicate) -> EvalResult {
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
}
crate::defsubr! {
    S_PLIST_PUT = "plist-put", min 3;
    fn f_plist_put(it, plist, prop, val, predicate) -> EvalResult {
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
}
crate::defsubr! {
    S_PLIST_MEMBER = "plist-member", min 2;
    fn f_plist_member(it, plist, prop, predicate) -> EvalResult {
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
}
crate::defsubr! {
    S_GET = "get", min 2;
    fn f_get(it, symbol, propname) -> EvalResult {
        it.fget(symbol, propname)
    }
}
crate::defsubr! {
    S_PUT = "put", min 3;
    fn f_put(it, symbol, propname, value) -> EvalResult {
        it.fput(symbol, propname, value)
    }
}
crate::defsubr! {
    S_EQL = "eql", min 2;
    fn f_eql(it, obj1, obj2) -> EvalResult {
        Ok(bool_to_lisp(it.feql(obj1, obj2)))
    }
}
crate::defsubr! {
    S_EQUAL = "equal", min 2;
    fn f_equal(it, o1, o2) -> EvalResult {
        it.fequal(o1, o2)
    }
}
crate::defsubr! {
    S_EQUAL_INCLUDING_PROPERTIES = "equal-including-properties", min 2;
    fn f_equal_including_properties(it, o1, o2) -> EvalResult {
        let mut ht = None;
        let eq = it.internal_equal(o1, o2, EqualKind::IncludingProperties, 0, &mut ht)?;
        Ok(bool_to_lisp(eq))
    }
}
crate::defsubr! {
    S_FILLARRAY = "fillarray", min 2;
    fn f_fillarray(it, array, item) -> EvalResult {
        if it.heap.is_plain_vector(array) {
            let n = it.heap.pvsize(array).unwrap();
            for i in 0..n {
                it.heap.vector_set(array, i, item);
            }
            return Ok(array);
        }
        if let Some(t) = it.heap.char_table_mut(array) {
            // C: the 64 top-level contents and the default; the `ascii`
            // cache and the extra slots are left alone.
            for slot in t.contents.iter_mut() {
                *slot = item;
            }
            t.defalt = item;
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
        if let Some(bv) = it.heap.bool_vector_mut(array) {
            // C: bool_vector_fill.
            bv.fill(!item.is_nil());
            return Ok(array);
        }
        Err(it.wrong_type_argument(Qarrayp, array))
    }
}
crate::defsubr! {
    S_NCONC = "nconc", min 0;
    fn f_nconc(it, &rest a) -> EvalResult {
        it.fnconc(a)
    }
}
crate::defsubr! {
    S_MAPCAR = "mapcar", min 2;
    fn f_mapcar(it, function, sequence) -> EvalResult {
        let vals = it.mapcar1(function, sequence, true)?;
        Ok(it.heap.list(&vals))
    }
}
crate::defsubr! {
    S_MAPC = "mapc", min 2;
    fn f_mapc(it, function, sequence) -> EvalResult {
        it.mapcar1(function, sequence, false)?;
        Ok(sequence)
    }
}
crate::defsubr! {
    S_MAPCAN = "mapcan", min 2;
    fn f_mapcan(it, function, sequence) -> EvalResult {
        let vals = it.mapcar1(function, sequence, true)?;
        if vals.is_empty() {
            return Ok(Qnil);
        }
        it.fnconc(&vals)
    }
}
crate::defsubr! {
    S_MAPCONCAT = "mapconcat", min 2;
    fn f_mapconcat(it, function, sequence, separator) -> EvalResult {
        let vals = it.mapcar1(function, sequence, true)?;
        let mut parts: Vec<LispObject> = Vec::with_capacity(vals.len() * 2);
        for (i, v) in vals.into_iter().enumerate() {
            if i > 0 && !separator.is_nil() {
                parts.push(separator);
            }
            parts.push(v);
        }
        it.with_roots(&parts, |it| it.concat_to_string(&parts))
    }
}
crate::defsubr! {
    S_FEATUREP = "featurep", min 1;
    fn f_featurep(it, feature, subfeature) -> EvalResult {
        it.featurep(feature, subfeature)
    }
}
crate::defsubr! {
    S_PROVIDE = "provide", min 1;
    fn f_provide(it, feature, subfeatures) -> EvalResult {
        it.provide(feature, subfeatures)
    }
}
crate::defsubr! {
    S_REQUIRE = "require", min 1;
    fn f_require(it, feature, filename, noerror) -> EvalResult {
        it.require(feature, filename, noerror)
    }
}
crate::defsubr! {
    /// C: `Frandom` — a different generator from Emacs's; only `(random N)`
    /// range semantics are preserved, not the sequence.
    S_RANDOM = "random", min 0;
    fn f_random(it, arg0) -> EvalResult {
        use std::sync::atomic::{AtomicU64, Ordering};
        static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
        let limit = arg0;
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

    it.register_subrs(&[
        S_IDENTITY,
        S_RANDOM,
        S_LENGTH,
        S_SAFE_LENGTH,
        S_LENGTH_LESS,
        S_LENGTH_GREATER,
        S_LENGTH_EQUAL,
        S_PROPER_LIST_P,
        S_STRING_BYTES,
        S_STRING_EQUAL,
        S_STRING_LESSP,
        S_APPEND,
        S_CONCAT,
        S_VCONCAT,
        S_COPY_SEQUENCE,
        S_COPY_ALIST,
        S_SUBSTRING,
        S_SUBSTRING_NO_PROPERTIES,
        S_TAKE,
        S_NTAKE,
        S_NTHCDR,
        S_NTH,
        S_ELT,
        S_MEMBER,
        S_MEMQ,
        S_MEMQL,
        S_ASSQ,
        S_ASSOC,
        S_RASSQ,
        S_RASSOC,
        S_DELQ,
        S_DELETE,
        S_NREVERSE,
        S_REVERSE,
        S_SORT,
        S_PLIST_GET,
        S_GET,
        S_PLIST_PUT,
        S_PUT,
        S_PLIST_MEMBER,
        S_EQL,
        S_EQUAL,
        S_EQUAL_INCLUDING_PROPERTIES,
        S_FILLARRAY,
        S_NCONC,
        S_MAPCONCAT,
        S_MAPCAR,
        S_MAPC,
        S_MAPCAN,
        S_FEATUREP,
        S_PROVIDE,
        S_REQUIRE,
    ]);
}
