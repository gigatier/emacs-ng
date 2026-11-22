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
        self.with_root(rooted, |it| {
            let mut tail = rooted;
            while tail.is_cons() {
                let key = it.heap.car(tail);
                tail = it.heap.cdr(tail);
                let value = it.heap.car(tail);
                tail = it.heap.cdr(tail);
                it.puthash(key, value, table)?;
            }
            Ok(())
        })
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
        self.with_unwind(|it| {
            it.inhibit_garbage_collection();
            it.record_unwind_protect(restore_mutability, table);
            it.heap.hash_table_mut(table).unwrap().mutable = false;
            it.funcall(args)
        })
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

crate::defsubr! {
    /// C: `Fmake_hash_table`.
    S_MAKE_HASH_TABLE = "make-hash-table", min 0;
    fn f_make_hash_table(it, &rest a) -> EvalResult {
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
}

crate::defsubr! {
    /// C: `Fcopy_hash_table`.
    S_COPY_HASH_TABLE = "copy-hash-table", min 1;
    fn f_copy_hash_table(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        let copy = it.heap.hash_table(table).unwrap().copy();
        Ok(it.heap.make_hash_table(copy))
    }
}

crate::defsubr! {
    /// C: `Fhash_table_count`.
    S_HASH_TABLE_COUNT = "hash-table-count", min 1;
    fn f_hash_table_count(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        Ok(LispObject::from_fixnum(i64::from(
            it.heap.hash_table(table).unwrap().count,
        )))
    }
}

crate::defsubr! {
    /// C: `Fhash_table_rehash_size` — a nominal value, for compatibility.
    S_HASH_TABLE_REHASH_SIZE = "hash-table-rehash-size", min 1;
    fn f_hash_table_rehash_size(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        Ok(it.heap.make_float(1.5))
    }
}

crate::defsubr! {
    /// C: `Fhash_table_rehash_threshold` — a nominal value, for compatibility.
    S_HASH_TABLE_REHASH_THRESHOLD = "hash-table-rehash-threshold", min 1;
    fn f_hash_table_rehash_threshold(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        Ok(it.heap.make_float(0.8125))
    }
}

crate::defsubr! {
    /// C: `Fhash_table_size`.
    S_HASH_TABLE_SIZE = "hash-table-size", min 1;
    fn f_hash_table_size(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        Ok(LispObject::from_fixnum(
            it.heap.hash_table(table).unwrap().size() as i64,
        ))
    }
}

crate::defsubr! {
    /// C: `Fhash_table_test`.
    S_HASH_TABLE_TEST = "hash-table-test", min 1;
    fn f_hash_table_test(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        Ok(it.heap.hash_table(table).unwrap().test.name)
    }
}

crate::defsubr! {
    /// C: `Fhash_table_weakness`.
    S_HASH_TABLE_WEAKNESS = "hash-table-weakness", min 1;
    fn f_hash_table_weakness(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        Ok(it.heap.hash_table(table).unwrap().weakness.symbol())
    }
}

crate::defsubr! {
    /// C: `Fhash_table_p`.
    S_HASH_TABLE_P = "hash-table-p", min 1;
    fn f_hash_table_p(it, obj) -> EvalResult {
        Ok(if it.heap.is_hash_table(obj) {
            Qt
        } else {
            Qnil
        })
    }
}

crate::defsubr! {
    /// C: `Fclrhash`.
    S_CLRHASH = "clrhash", min 1;
    fn f_clrhash(it, table) -> EvalResult {
        it.check_hash_table(table)?;
        it.check_mutable_hash_table(table)?;
        it.heap.hash_table_mut(table).unwrap().clear();
        // Be compatible with XEmacs.
        Ok(table)
    }
}

crate::defsubr! {
    /// C: `Fgethash`.
    S_GETHASH = "gethash", min 2;
    fn f_gethash(it, key, table, dflt) -> EvalResult {
        it.check_hash_table(table)?;
        match it.hash_lookup(table, key)? {
            Some(i) => Ok(it.heap.hash_table(table).unwrap().value(i)),
            None => Ok(dflt),
        }
    }
}

crate::defsubr! {
    /// C: `Fputhash`.
    S_PUTHASH = "puthash", min 3;
    fn f_puthash(it, key, value, table) -> EvalResult {
        it.puthash(key, value, table)
    }
}

crate::defsubr! {
    /// C: `Fremhash`.
    S_REMHASH = "remhash", min 2;
    fn f_remhash(it, key, table) -> EvalResult {
        it.check_hash_table(table)?;
        it.check_mutable_hash_table(table)?;
        it.hash_remove_from_table(table, key)?;
        Ok(Qnil)
    }
}

crate::defsubr! {
    /// C: `Fmaphash` — `DOHASH_SAFE`: the size is re-read every iteration
    /// since FUNCTION may mutate the table.
    S_MAPHASH = "maphash", min 2;
    fn f_maphash(it, function, table) -> EvalResult {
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
}

crate::defsubr! {
    /// C: `Fdefine_hash_table_test`.
    S_DEFINE_HASH_TABLE_TEST = "define-hash-table-test", min 3;
    fn f_define_hash_table_test(it, name, test, hash) -> EvalResult {
        let value = it.heap.list(&[test, hash]);
        it.fput(name, Qhash_table_test, value)
    }
}

crate::defsubr! {
    /// C: `Fsxhash_eq`.
    S_SXHASH_EQ = "sxhash-eq", min 1;
    fn f_sxhash_eq(it, obj) -> EvalResult {
        Ok(reduce_emacs_uint_to_fixnum(it.heap.sxhash_eq(obj)))
    }
}

crate::defsubr! {
    /// C: `Fsxhash_eql`.
    S_SXHASH_EQL = "sxhash-eql", min 1;
    fn f_sxhash_eql(it, obj) -> EvalResult {
        Ok(reduce_emacs_uint_to_fixnum(it.heap.sxhash_eql(obj)))
    }
}

crate::defsubr! {
    /// C: `Fsxhash_equal`.
    S_SXHASH_EQUAL = "sxhash-equal", min 1;
    fn f_sxhash_equal(it, obj) -> EvalResult {
        Ok(reduce_emacs_uint_to_fixnum(it.heap.sxhash(obj)))
    }
}

crate::defsubr! {
    /// C: `Fsxhash_equal_including_properties` — `sxhash`, then
    /// `hash_interval` over every interval of a string (position, length,
    /// plist hash). Our interval stand-in stores only the propertied
    /// stretches; C's tree also has the default (nil-plist) intervals between
    /// them, which are reconstructed here.
    S_SXHASH_EQUAL_INCLUDING_PROPERTIES = "sxhash-equal-including-properties", min 1;
    fn f_sxhash_equal_including_properties(it, obj) -> EvalResult {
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
}

crate::defsubr! {
    /// C: `Finternal__hash_table_histogram`.
    S_INTERNAL_HASH_TABLE_HISTOGRAM = "internal--hash-table-histogram", min 1;
    fn f_internal_hash_table_histogram(it, hash_table) -> EvalResult {
        it.check_hash_table(hash_table)?;
        let h = it.heap.hash_table(hash_table).unwrap();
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
}

crate::defsubr! {
    /// C: `Finternal__hash_table_buckets`.
    S_INTERNAL_HASH_TABLE_BUCKETS = "internal--hash-table-buckets", min 1;
    fn f_internal_hash_table_buckets(it, hash_table) -> EvalResult {
        it.check_hash_table(hash_table)?;
        let mut buckets: Vec<Vec<(LispObject, u32)>> = Vec::new();
        {
            let h = it.heap.hash_table(hash_table).unwrap();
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
}

crate::defsubr! {
    /// C: `Finternal__hash_table_index_size`.
    S_INTERNAL_HASH_TABLE_INDEX_SIZE = "internal--hash-table-index-size", min 1;
    fn f_internal_hash_table_index_size(it, hash_table) -> EvalResult {
        it.check_hash_table(hash_table)?;
        Ok(LispObject::from_fixnum(
            it.heap.hash_table(hash_table).unwrap().index_size() as i64,
        ))
    }
}

/// C: the hash table part of `syms_of_fns`.
pub fn syms_of_hash(it: &mut Interp) {
    it.register_subrs(&[
        S_SXHASH_EQ,
        S_SXHASH_EQL,
        S_SXHASH_EQUAL,
        S_SXHASH_EQUAL_INCLUDING_PROPERTIES,
        S_MAKE_HASH_TABLE,
        S_COPY_HASH_TABLE,
        S_HASH_TABLE_COUNT,
        S_HASH_TABLE_REHASH_SIZE,
        S_HASH_TABLE_REHASH_THRESHOLD,
        S_HASH_TABLE_SIZE,
        S_HASH_TABLE_TEST,
        S_HASH_TABLE_WEAKNESS,
        S_HASH_TABLE_P,
        S_CLRHASH,
        S_GETHASH,
        S_PUTHASH,
        S_REMHASH,
        S_MAPHASH,
        S_DEFINE_HASH_TABLE_TEST,
        S_INTERNAL_HASH_TABLE_HISTOGRAM,
        S_INTERNAL_HASH_TABLE_BUCKETS,
        S_INTERNAL_HASH_TABLE_INDEX_SIZE,
    ]);
}
