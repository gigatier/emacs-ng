//! C: the hash table section of src/fns.c — `make-hash-table` and the
//! Lisp-visible operations, user-defined tests (`define-hash-table-test`,
//! `hash_table_user_defined_call`), the `sxhash-*` primitives and the
//! `internal--hash-table-*` introspection functions.
//!
//! The table layout and the standard tests live in lisp-core
//! (`HashTable`, `Heap::hash_lookup_std`, `Heap::sxhash`); this module
//! adds everything that needs the evaluator: signaling, calling Lisp
//! hash/compare functions, and the mutability/GC guards around them.

use lisp_core::*;

use crate::interp::{EvalResult, Interp, Unwind};

/// C: `restore_mutability` — unwind function of
/// `hash_table_user_defined_call`.
fn restore_mutability(it: &mut Interp, table: LispObject) {
    if let Some(h) = it.heap.hash_table_mut(table) {
        h.mutable = true;
    }
}

/// C: the unwind of `inhibit_garbage_collection`.
fn restore_gc_inhibit(it: &mut Interp, _arg: LispObject) {
    it.gc_inhibited -= 1;
}

impl Interp {
    /// C: `inhibit_garbage_collection`, src/alloc.c — no collection until
    /// the enclosing specpdl count is unbound.
    pub fn inhibit_garbage_collection(&mut self) {
        self.record_unwind_protect(restore_gc_inhibit, Qnil);
        self.gc_inhibited += 1;
    }

    /// C: `CHECK_HASH_TABLE` + `check_hash_table`. Also thaws a table the
    /// reader built for a user-defined test (see `HashTable::frozen`).
    pub fn check_hash_table(&mut self, obj: LispObject) -> Result<(), Unwind> {
        match self.heap.hash_table(obj) {
            None => Err(self.wrong_type_argument(Qhash_table_p, obj)),
            Some(h) => {
                if h.frozen {
                    self.thaw_hash_table(obj)?;
                }
                Ok(())
            }
        }
    }

    /// Insert the pairs the reader stored without hashing, through the
    /// table's real (user-defined) test. C's reader calls `Fputhash`
    /// directly; this is that call, deferred to the first use.
    fn thaw_hash_table(&mut self, table: LispObject) -> Result<(), Unwind> {
        let pairs = self.heap.hash_table_mut(table).unwrap().take_all_entries();
        // Root the pairs: the user functions may run a GC.
        let flat: Vec<LispObject> = pairs.iter().flat_map(|&(k, v)| [k, v]).collect();
        let rooted = self.heap.list(&flat);
        self.push_root(rooted);
        let mut tail = rooted;
        let mut r = Ok(());
        while tail.is_cons() {
            let key = self.heap.car(tail);
            tail = self.heap.cdr(tail);
            let value = self.heap.car(tail);
            tail = self.heap.cdr(tail);
            if let Err(u) = self.puthash(key, value, table) {
                r = Err(u);
                break;
            }
        }
        self.pop_root();
        r
    }

    /// C: `check_mutable_hash_table`.
    fn check_mutable_hash_table(&mut self, obj: LispObject) -> Result<(), Unwind> {
        if !self.heap.hash_table(obj).unwrap().mutable {
            return Err(self.signal_error("hash table test modifies table", obj));
        }
        Ok(())
    }

    /// C: `hash_table_user_defined_call` — call a user test function with
    /// the table frozen against modification and GC inhibited.
    fn hash_table_user_defined_call(
        &mut self,
        table: LispObject,
        args: &[LispObject],
    ) -> EvalResult {
        if !self.heap.hash_table(table).unwrap().mutable {
            return self.funcall(args);
        }
        let count = self.specpdl_index();
        self.inhibit_garbage_collection();
        self.record_unwind_protect(restore_mutability, table);
        self.heap.hash_table_mut(table).unwrap().mutable = false;
        let r = self.funcall(args);
        self.unwind_result(count, r)
    }

    /// C: `hash_from_key` — `h->test->hashfn (key, h)`.
    pub fn hash_from_key(
        &mut self,
        table: LispObject,
        key: LispObject,
    ) -> Result<HashHash, Unwind> {
        let test = self.heap.hash_table(table).unwrap().test;
        match test.std {
            Some(std) => Ok(self.heap.std_hash(std, key)),
            None => {
                // C: hashfn_user_defined.
                let hash =
                    self.hash_table_user_defined_call(table, &[test.user_hash_function, key])?;
                let wide = if hash.is_fixnum() {
                    hash.xufixnum()
                } else {
                    self.heap.sxhash(hash)
                };
                Ok(reduce_emacs_uint_to_hash_hash(wide))
            }
        }
    }

    /// C: `hash_lookup_with_hash` — the entry index of KEY, if present.
    pub fn hash_lookup_with_hash(
        &mut self,
        table: LispObject,
        key: LispObject,
        hash: HashHash,
    ) -> Result<Option<HashIdx>, Unwind> {
        let test = self.heap.hash_table(table).unwrap().test;
        if test.std.is_some() {
            return match self.heap.hash_lookup_std(table, key, hash) {
                Ok(r) => Ok(r),
                Err(e) => Err(self.equal_error(e)),
            };
        }
        let start_of_bucket = self.heap.hash_table(table).unwrap().hash_index_index(hash);
        let mut i = self
            .heap
            .hash_table(table)
            .unwrap()
            .index_at(start_of_bucket);
        while i >= 0 {
            let (k, hi) = {
                let h = self.heap.hash_table(table).unwrap();
                (h.key(i), h.hash_at(i))
            };
            if key == k {
                return Ok(Some(i));
            }
            if hash == hi {
                let same =
                    self.hash_table_user_defined_call(table, &[test.user_cmp_function, key, k])?;
                if !same.is_nil() {
                    return Ok(Some(i));
                }
            }
            i = self.heap.hash_table(table).unwrap().next_at(i);
        }
        Ok(None)
    }

    /// C: `hash_lookup`.
    pub fn hash_lookup(
        &mut self,
        table: LispObject,
        key: LispObject,
    ) -> Result<Option<HashIdx>, Unwind> {
        let hash = self.hash_from_key(table, key)?;
        self.hash_lookup_with_hash(table, key, hash)
    }

    /// C: `hash_put`.
    pub fn hash_put(
        &mut self,
        table: LispObject,
        key: LispObject,
        value: LispObject,
        hash: HashHash,
    ) -> Result<HashIdx, Unwind> {
        match self
            .heap
            .hash_table_mut(table)
            .unwrap()
            .put(key, value, hash)
        {
            Ok(i) => Ok(i),
            Err(e) => Err(self.hash_table_error(e)),
        }
    }

    /// C: `hash_remove_from_table`.
    pub fn hash_remove_from_table(
        &mut self,
        table: LispObject,
        key: LispObject,
    ) -> Result<(), Unwind> {
        let hashval = self.hash_from_key(table, key)?;
        let test = self.heap.hash_table(table).unwrap().test;
        let start_of_bucket = self
            .heap
            .hash_table(table)
            .unwrap()
            .hash_index_index(hashval);
        let mut prev: HashIdx = -1;
        let mut i = self
            .heap
            .hash_table(table)
            .unwrap()
            .index_at(start_of_bucket);
        while i >= 0 {
            let (k, hi) = {
                let h = self.heap.hash_table(table).unwrap();
                (h.key(i), h.hash_at(i))
            };
            let found = key == k || {
                hashval == hi && {
                    match test.std {
                        Some(StdTest::Eq) => false,
                        Some(std) => match self.heap.std_cmp(std, key, k) {
                            Ok(b) => b,
                            Err(e) => return Err(self.equal_error(e)),
                        },
                        None => {
                            let same = self.hash_table_user_defined_call(
                                table,
                                &[test.user_cmp_function, key, k],
                            )?;
                            !same.is_nil()
                        }
                    }
                }
            };
            if found {
                self.heap
                    .hash_table_mut(table)
                    .unwrap()
                    .remove_entry(start_of_bucket, prev, i);
                break;
            }
            prev = i;
            i = self.heap.hash_table(table).unwrap().next_at(i);
        }
        Ok(())
    }

    /// C: `Fputhash`.
    pub fn puthash(&mut self, key: LispObject, value: LispObject, table: LispObject) -> EvalResult {
        self.check_hash_table(table)?;
        self.check_mutable_hash_table(table)?;
        let hash = self.hash_from_key(table, key)?;
        match self.hash_lookup_with_hash(table, key, hash)? {
            Some(i) => self.heap.hash_table_mut(table).unwrap().set_value(i, value),
            None => {
                self.hash_put(table, key, value, hash)?;
            }
        }
        Ok(value)
    }

    /// C: `get_hash_table_user_test` — the evaluator's variant goes
    /// through `Fget` (type check, `overriding-plist-environment`).
    fn get_hash_table_user_test(&mut self, test: LispObject) -> Result<HashTableTest, Unwind> {
        let prop = self.fget(test, Qhash_table_test)?;
        match self.heap.user_test_from_property(test, prop) {
            Ok(t) => Ok(t),
            Err(e) => Err(self.hash_table_arg_error(e)),
        }
    }

    /// C: the `signal_error` / `error` exits of `Fmake_hash_table`.
    pub fn hash_table_arg_error(&mut self, e: HashTableArgError) -> Unwind {
        match e {
            HashTableArgError::TestNotSymbol(x) => self.wrong_type_argument(Qsymbolp, x),
            HashTableArgError::TooLarge => self.error("Hash table too large"),
            other => {
                let (msg, arg) = other.message();
                self.signal_error(msg, arg.unwrap_or(Qnil))
            }
        }
    }

    /// C: the error exits of the table mechanics.
    pub fn hash_table_error(&mut self, e: HashTableError) -> Unwind {
        match e {
            HashTableError::TooLarge => self.error("Hash table too large"),
            HashTableError::Equal(e) => self.equal_error(e),
        }
    }
}

/// C: `Fmake_hash_table`.
fn f_make_hash_table(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let parser = HashTableArgParser::new(a);
    let test_name = parser.test();
    let test = match HashTableTest::std_from_name(test_name) {
        Some(t) => t,
        None => it.get_hash_table_user_test(test_name)?,
    };
    match parser.finish(a, test) {
        Ok(table) => Ok(it.heap.make_hash_table(table)),
        Err(e) => Err(it.hash_table_arg_error(e)),
    }
}

/// C: `Fcopy_hash_table`.
fn f_copy_hash_table(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    let copy = it.heap.hash_table(a[0]).unwrap().copy();
    Ok(it.heap.make_hash_table(copy))
}

/// C: `Fhash_table_count`.
fn f_hash_table_count(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    Ok(LispObject::from_fixnum(i64::from(
        it.heap.hash_table(a[0]).unwrap().count,
    )))
}

/// C: `Fhash_table_rehash_size` — a nominal value, for compatibility.
fn f_hash_table_rehash_size(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    Ok(it.heap.make_float(1.5))
}

/// C: `Fhash_table_rehash_threshold` — a nominal value, for compatibility.
fn f_hash_table_rehash_threshold(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    Ok(it.heap.make_float(0.8125))
}

/// C: `Fhash_table_size`.
fn f_hash_table_size(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    Ok(LispObject::from_fixnum(
        it.heap.hash_table(a[0]).unwrap().size() as i64,
    ))
}

/// C: `Fhash_table_test`.
fn f_hash_table_test(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    Ok(it.heap.hash_table(a[0]).unwrap().test.name)
}

/// C: `Fhash_table_weakness`.
fn f_hash_table_weakness(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    Ok(it.heap.hash_table(a[0]).unwrap().weakness.symbol())
}

/// C: `Fhash_table_p`.
fn f_hash_table_p(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(if it.heap.is_hash_table(a[0]) {
        Qt
    } else {
        Qnil
    })
}

/// C: `Fclrhash`.
fn f_clrhash(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    it.check_mutable_hash_table(a[0])?;
    it.heap.hash_table_mut(a[0]).unwrap().clear();
    // Be compatible with XEmacs.
    Ok(a[0])
}

/// C: `Fgethash`.
fn f_gethash(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (key, table, dflt) = (a[0], a[1], a[2]);
    it.check_hash_table(table)?;
    match it.hash_lookup(table, key)? {
        Some(i) => Ok(it.heap.hash_table(table).unwrap().value(i)),
        None => Ok(dflt),
    }
}

/// C: `Fputhash`.
fn f_puthash(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.puthash(a[0], a[1], a[2])
}

/// C: `Fremhash`.
fn f_remhash(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (key, table) = (a[0], a[1]);
    it.check_hash_table(table)?;
    it.check_mutable_hash_table(table)?;
    it.hash_remove_from_table(table, key)?;
    Ok(Qnil)
}

/// C: `Fmaphash` — `DOHASH_SAFE`: the size is re-read every iteration
/// since FUNCTION may mutate the table.
fn f_maphash(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (function, table) = (a[0], a[1]);
    it.check_hash_table(table)?;
    let mut i = 0usize;
    loop {
        let entry = {
            let h = it.heap.hash_table(table).unwrap();
            if i >= h.size() {
                break;
            }
            if h.entry_used(i) {
                Some((h.key(i as HashIdx), h.value(i as HashIdx)))
            } else {
                None
            }
        };
        if let Some((k, v)) = entry {
            it.call2(function, k, v)?;
        }
        i += 1;
    }
    Ok(Qnil)
}

/// C: `Fdefine_hash_table_test`.
fn f_define_hash_table_test(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let (name, test, hash) = (a[0], a[1], a[2]);
    let value = it.heap.list(&[test, hash]);
    it.fput(name, Qhash_table_test, value)
}

/// C: `Fsxhash_eq`.
fn f_sxhash_eq(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(reduce_emacs_uint_to_fixnum(it.heap.sxhash_eq(a[0])))
}

/// C: `Fsxhash_eql`.
fn f_sxhash_eql(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(reduce_emacs_uint_to_fixnum(it.heap.sxhash_eql(a[0])))
}

/// C: `Fsxhash_equal`.
fn f_sxhash_equal(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(reduce_emacs_uint_to_fixnum(it.heap.sxhash(a[0])))
}

/// C: `Fsxhash_equal_including_properties` — `sxhash`, then
/// `hash_interval` over every interval of a string (position, length,
/// plist hash). Our interval stand-in stores only the propertied
/// stretches; C's tree also has the default (nil-plist) intervals between
/// them, which are reconstructed here.
fn f_sxhash_equal_including_properties(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let obj = a[0];
    let mut hash = it.heap.sxhash(obj);
    if obj.is_string() {
        let s = it.heap.string(obj);
        let props = s.intervals().to_vec();
        if !props.is_empty() {
            let len = s.nchars();
            let mut pos = 0usize;
            let mut intervals: Vec<(usize, usize, LispObject)> = Vec::new();
            for &(b, e, p) in &props {
                if pos < b {
                    intervals.push((pos, b, Qnil));
                }
                intervals.push((b, e, p));
                pos = e;
            }
            if pos < len {
                intervals.push((pos, len, Qnil));
            }
            for (b, e, p) in intervals {
                // C: hash_interval.
                hash = sxhash_combine(hash, b as u64);
                hash = sxhash_combine(hash, (e - b) as u64);
                hash = sxhash_combine(hash, it.heap.sxhash(p));
            }
        }
    }
    Ok(reduce_emacs_uint_to_fixnum(hash))
}

/// C: `Finternal__hash_table_histogram`.
fn f_internal_hash_table_histogram(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    let h = it.heap.hash_table(a[0]).unwrap();
    let size = h.size();
    let mut freq = vec![0i64; size];
    for i in 0..h.index_size() {
        let mut n = 0usize;
        let mut j = h.index_at(i);
        while j != -1 {
            n += 1;
            j = h.next_at(j);
        }
        if n > 0 {
            freq[n - 1] += 1;
        }
    }
    let mut ret = Qnil;
    for (i, &f) in freq.iter().enumerate() {
        if f > 0 {
            let pair = it.heap.cons(
                LispObject::from_fixnum(i as i64 + 1),
                LispObject::from_fixnum(f),
            );
            ret = it.heap.cons(pair, ret);
        }
    }
    it.fnreverse(ret)
}

/// C: `Finternal__hash_table_buckets`.
fn f_internal_hash_table_buckets(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    let mut buckets: Vec<Vec<(LispObject, u32)>> = Vec::new();
    {
        let h = it.heap.hash_table(a[0]).unwrap();
        for i in 0..h.index_size() {
            let mut bucket = Vec::new();
            let mut j = h.index_at(i);
            while j != -1 {
                bucket.push((h.key(j), h.hash_at(j)));
                j = h.next_at(j);
            }
            if !bucket.is_empty() {
                buckets.push(bucket);
            }
        }
    }
    // C builds each bucket by consing then nreverse: chain order.
    let mut ret = Qnil;
    for bucket in buckets {
        let mut list = Qnil;
        for (key, hash) in bucket.into_iter().rev() {
            let pair = it.heap.cons(key, LispObject::from_fixnum(i64::from(hash)));
            list = it.heap.cons(pair, list);
        }
        ret = it.heap.cons(list, ret);
    }
    it.fnreverse(ret)
}

/// C: `Finternal__hash_table_index_size`.
fn f_internal_hash_table_index_size(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_hash_table(a[0])?;
    Ok(LispObject::from_fixnum(
        it.heap.hash_table(a[0]).unwrap().index_size() as i64,
    ))
}

/// C: the hash table part of `syms_of_fns`.
pub fn syms_of_hash(it: &mut Interp) {
    it.defsubr("sxhash-eq", 1, 1, f_sxhash_eq);
    it.defsubr("sxhash-eql", 1, 1, f_sxhash_eql);
    it.defsubr("sxhash-equal", 1, 1, f_sxhash_equal);
    it.defsubr(
        "sxhash-equal-including-properties",
        1,
        1,
        f_sxhash_equal_including_properties,
    );
    it.defsubr("make-hash-table", 0, MANY, f_make_hash_table);
    it.defsubr("copy-hash-table", 1, 1, f_copy_hash_table);
    it.defsubr("hash-table-count", 1, 1, f_hash_table_count);
    it.defsubr("hash-table-rehash-size", 1, 1, f_hash_table_rehash_size);
    it.defsubr(
        "hash-table-rehash-threshold",
        1,
        1,
        f_hash_table_rehash_threshold,
    );
    it.defsubr("hash-table-size", 1, 1, f_hash_table_size);
    it.defsubr("hash-table-test", 1, 1, f_hash_table_test);
    it.defsubr("hash-table-weakness", 1, 1, f_hash_table_weakness);
    it.defsubr("hash-table-p", 1, 1, f_hash_table_p);
    it.defsubr("clrhash", 1, 1, f_clrhash);
    it.defsubr("gethash", 2, 3, f_gethash);
    it.defsubr("puthash", 3, 3, f_puthash);
    it.defsubr("remhash", 2, 2, f_remhash);
    it.defsubr("maphash", 2, 2, f_maphash);
    it.defsubr("define-hash-table-test", 3, 3, f_define_hash_table_test);
    it.defsubr(
        "internal--hash-table-histogram",
        1,
        1,
        f_internal_hash_table_histogram,
    );
    it.defsubr(
        "internal--hash-table-buckets",
        1,
        1,
        f_internal_hash_table_buckets,
    );
    it.defsubr(
        "internal--hash-table-index-size",
        1,
        1,
        f_internal_hash_table_index_size,
    );
}
