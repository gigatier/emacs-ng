//! C: `struct Lisp_Hash_Table`, src/lisp.h, and the table mechanics of
//! src/fns.c (`make_hash_table` … `hash_clear`, `maybe_resize_hash_table`,
//! `sweep_weak_table`'s entry removal, `Fmake_hash_table`'s argument
//! parsing).
//!
//! The layout is C's exactly — an index vector of `2**index_bits`
//! bucket heads, parallel `hash`/`next`/`key_and_value` vectors, a free
//! list threaded through `next` — so that `hash-table-size`,
//! `internal--hash-table-buckets`, growth and iteration order are
//! observably identical. Hashing and key comparison for the standard
//! tests are pure functions over the heap ([`crate::sxhash`],
//! [`crate::equal`]); user-defined tests call Lisp and are driven by the
//! evaluator through the same primitives.

use crate::equal::EqualError;
use crate::heap::Heap;
use crate::obarray::knuth_hash;
use crate::object::{LispObject, VectorIdx};
use crate::symbol::*;
use crate::tail::TailIter;
use crate::vector::Vectorlike;

/// C: `hash_idx_t` — a table or index entry; -1 is "none".
pub type HashIdx = i32;
/// C: `hash_hash_t` — a stored hash code.
pub type HashHash = u32;

/// C: `hash_table_weakness_t`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Weakness {
    /// C: `Weak_None`.
    None,
    /// C: `Weak_Key`.
    Key,
    /// C: `Weak_Value`.
    Value,
    /// C: `Weak_Key_Or_Value` — kept while either is strongly referenced.
    KeyOrValue,
    /// C: `Weak_Key_And_Value` — kept while both are strongly referenced.
    KeyAndValue,
}

impl Weakness {
    /// C: `hash_table_weakness_symbol`.
    pub fn symbol(self) -> LispObject {
        match self {
            Weakness::None => Qnil,
            Weakness::Key => Qkey,
            Weakness::Value => Qvalue,
            Weakness::KeyAndValue => Qkey_and_value,
            Weakness::KeyOrValue => Qkey_or_value,
        }
    }

    /// C: `keep_entry_p`.
    pub fn keep_entry_p(self, strong_key: bool, strong_value: bool) -> bool {
        match self {
            Weakness::None => true,
            Weakness::Key => strong_key,
            Weakness::Value => strong_value,
            Weakness::KeyOrValue => strong_key || strong_value,
            Weakness::KeyAndValue => strong_key && strong_value,
        }
    }
}

/// C: `hash_table_std_test_t`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StdTest {
    Eql,
    Eq,
    Equal,
}

/// C: `struct hash_table_test`. The C function pointers are replaced by
/// `std` (the three built-in tests, dispatched by the heap) or, when
/// `std` is `None`, the user-supplied Lisp functions.
#[derive(Clone, Copy, Debug)]
pub struct HashTableTest {
    /// C: `name` — always a bare symbol.
    pub name: LispObject,
    pub std: Option<StdTest>,
    /// C: `user_hash_function`, or nil.
    pub user_hash_function: LispObject,
    /// C: `user_cmp_function`, or nil.
    pub user_cmp_function: LispObject,
}

impl HashTableTest {
    /// C: `hashtest_eq`.
    pub const EQ: HashTableTest = HashTableTest {
        name: Qeq,
        std: Some(StdTest::Eq),
        user_hash_function: Qnil,
        user_cmp_function: Qnil,
    };
    /// C: `hashtest_eql`.
    pub const EQL: HashTableTest = HashTableTest {
        name: Qeql,
        std: Some(StdTest::Eql),
        user_hash_function: Qnil,
        user_cmp_function: Qnil,
    };
    /// C: `hashtest_equal`.
    pub const EQUAL: HashTableTest = HashTableTest {
        name: Qequal,
        std: Some(StdTest::Equal),
        user_hash_function: Qnil,
        user_cmp_function: Qnil,
    };

    /// C: the `hash_table_user_test` record `get_hash_table_user_test`
    /// creates (one per distinct name/cmp/hash triple).
    pub fn user(name: LispObject, cmp: LispObject, hash: LispObject) -> Self {
        HashTableTest {
            name,
            std: None,
            user_hash_function: hash,
            user_cmp_function: cmp,
        }
    }

    /// C: `hash_table_test_from_std` for a test *name*: the built-in
    /// test it denotes, if any.
    pub fn std_from_name(name: LispObject) -> Option<HashTableTest> {
        if name == Qeq {
            Some(Self::EQ)
        } else if name == Qeql {
            Some(Self::EQL)
        } else if name == Qequal {
            Some(Self::EQUAL)
        } else {
            None
        }
    }
}

/// Why a table operation could not complete; the evaluator maps each
/// to its C signal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HashTableError {
    /// C: `error ("Hash table too large")`.
    TooLarge,
    /// An `equal` comparison signaled.
    Equal(EqualError),
}

impl From<EqualError> for HashTableError {
    fn from(e: EqualError) -> Self {
        HashTableError::Equal(e)
    }
}

/// C: the `signal_error` / `CHECK_SYMBOL` exits of `Fmake_hash_table`
/// and `get_hash_table_user_test`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HashTableArgError {
    /// C: `CHECK_SYMBOL (test)` inside `Fget` → `wrong-type-argument symbolp`.
    TestNotSymbol(LispObject),
    /// C: `signal_error ("Invalid hash table test", test)`.
    InvalidTest(LispObject),
    /// C: `signal_error ("Invalid hash table size", size_arg)`.
    InvalidSize(LispObject),
    /// C: `signal_error ("Invalid hash table weakness", weakness)`.
    InvalidWeakness(LispObject),
    /// C: `signal_error ("Invalid argument list", args[i])`.
    InvalidArgumentList(LispObject),
    /// C: `error ("Hash table too large")`.
    TooLarge,
}

impl HashTableArgError {
    /// The C message, and the datum it is signaled with (`None` for the
    /// plain `error`).
    pub fn message(self) -> (&'static str, Option<LispObject>) {
        match self {
            HashTableArgError::TestNotSymbol(x) => ("symbolp", Some(x)),
            HashTableArgError::InvalidTest(x) => ("Invalid hash table test", Some(x)),
            HashTableArgError::InvalidSize(x) => ("Invalid hash table size", Some(x)),
            HashTableArgError::InvalidWeakness(x) => ("Invalid hash table weakness", Some(x)),
            HashTableArgError::InvalidArgumentList(x) => ("Invalid argument list", Some(x)),
            HashTableArgError::TooLarge => ("Hash table too large", None),
        }
    }
}

/// C: `struct Lisp_Hash_Table`.
#[derive(Clone, Debug)]
pub struct HashTable {
    /// C: `index` — bucket heads, `2**index_bits` long; -1 is empty. For
    /// a size-0 table C shares a constant `{-1}`; ours is just that vector.
    pub index: Vec<HashIdx>,
    /// C: `hash` — the hash code of each entry (undefined when unused).
    pub hash: Vec<HashHash>,
    /// C: `next` — collision-chain successor of a used entry, free-list
    /// successor of an unused one; -1 ends either.
    pub next: Vec<HashIdx>,
    /// C: `key_and_value` — key of entry I at `2*I`, value at `2*I+1`;
    /// an unused entry's key is `HASH_UNUSED_ENTRY_KEY`.
    pub key_and_value: Vec<LispObject>,
    /// C: `test`.
    pub test: HashTableTest,
    /// C: `count` — number of key/value entries.
    pub count: HashIdx,
    /// C: `next_free` — head of the free list, or -1.
    pub next_free: HashIdx,
    /// C: `table_size` — length of `hash` and `next`.
    pub table_size: HashIdx,
    /// C: `index_bits` — log2 of the index vector's length.
    pub index_bits: u8,
    /// C: `weakness`.
    pub weakness: Weakness,
    /// C: `purecopy`.
    pub purecopy: bool,
    /// C: `mutable` — false while a user-defined test function runs on
    /// the table (so the test cannot modify it), and for pure tables.
    pub mutable: bool,
    /// Entries stored by the reader for a user-defined test without
    /// evaluating its hash function: `key_and_value` holds `count`
    /// consecutive pairs that are not yet in any bucket. The evaluator
    /// thaws such a table on first use (C: `hash_table_thaw` plays this
    /// role for dumped tables).
    pub frozen: bool,
}

/// C: `compute_hash_index_bits` — the index size (as log2) for a table
/// of SIZE entries: the next power of 2 above SIZE (0 for size 0).
fn compute_hash_index_bits(size: i64) -> Result<u8, HashTableError> {
    // An upper bound on the size of a hash table index.
    let upper_bound: u64 = i32::MAX as u64;
    // Use next higher power of 2. This works even for size=0.
    let bits = if size <= 0 {
        0
    } else {
        64 - (size as u64).leading_zeros()
    };
    if bits >= 64 || (1u64 << bits) > upper_bound {
        return Err(HashTableError::TooLarge);
    }
    Ok(bits as u8)
}

impl HashTable {
    /// C: `make_hash_table`.
    pub fn new(
        test: HashTableTest,
        size: i64,
        weakness: Weakness,
        purecopy: bool,
    ) -> Result<HashTable, HashTableError> {
        debug_assert!(test.name.is_symbol());
        if size < 0 || size > i32::MAX as i64 {
            return Err(HashTableError::TooLarge);
        }
        let mut h = HashTable {
            index: Vec::new(),
            hash: Vec::new(),
            next: Vec::new(),
            key_and_value: Vec::new(),
            test,
            count: 0,
            next_free: -1,
            table_size: size as HashIdx,
            index_bits: 0,
            weakness,
            purecopy,
            mutable: true,
            frozen: false,
        };
        if size == 0 {
            h.index = vec![-1];
        } else {
            let size = size as usize;
            h.key_and_value = vec![LispObject::HASH_UNUSED_ENTRY_KEY; 2 * size];
            h.hash = vec![0; size];
            h.next = (0..size)
                .map(|i| if i + 1 < size { (i + 1) as HashIdx } else { -1 })
                .collect();
            let index_bits = compute_hash_index_bits(size as i64)?;
            h.index_bits = index_bits;
            h.index = vec![-1; 1usize << index_bits];
            h.next_free = 0;
        }
        Ok(h)
    }

    /// C: `copy_hash_table` — the table itself is copied, keys and values
    /// are not.
    pub fn copy(&self) -> HashTable {
        let mut h = self.clone();
        h.mutable = true;
        h
    }

    /// C: `HASH_TABLE_SIZE`.
    pub fn size(&self) -> usize {
        self.table_size as usize
    }

    /// C: `hash_table_index_size`.
    pub fn index_size(&self) -> usize {
        1usize << self.index_bits
    }

    /// C: `hash_index_index` — the bucket of a hash code.
    pub fn hash_index_index(&self, hash: HashHash) -> usize {
        knuth_hash(hash, u32::from(self.index_bits))
    }

    /// C: `HASH_KEY`.
    pub fn key(&self, i: HashIdx) -> LispObject {
        self.key_and_value[2 * i as usize]
    }

    /// C: `HASH_VALUE`.
    pub fn value(&self, i: HashIdx) -> LispObject {
        self.key_and_value[2 * i as usize + 1]
    }

    /// C: `set_hash_value_slot`.
    pub fn set_value(&mut self, i: HashIdx, value: LispObject) {
        self.key_and_value[2 * i as usize + 1] = value;
    }

    /// C: `HASH_HASH`.
    pub fn hash_at(&self, i: HashIdx) -> HashHash {
        self.hash[i as usize]
    }

    /// C: `HASH_NEXT`.
    pub fn next_at(&self, i: HashIdx) -> HashIdx {
        self.next[i as usize]
    }

    /// C: `HASH_INDEX`.
    pub fn index_at(&self, bucket: usize) -> HashIdx {
        self.index[bucket]
    }

    /// C: `hash_unused_entry_key_p (HASH_KEY (h, i))`.
    pub fn entry_used(&self, i: usize) -> bool {
        self.key_and_value[2 * i] != LispObject::HASH_UNUSED_ENTRY_KEY
    }

    /// C: `maybe_resize_hash_table` — grow when the free list is empty.
    pub fn maybe_resize(&mut self) -> Result<(), HashTableError> {
        if self.next_free >= 0 {
            return Ok(());
        }
        let old_size = self.size();
        let min_size = 6usize;
        let base_size = old_size.max(min_size);
        // Grow aggressively at small sizes, then just double.
        let new_size = if old_size == 0 {
            min_size
        } else if base_size <= 64 {
            base_size * 4
        } else {
            base_size * 2
        };
        let index_bits = compute_hash_index_bits(new_size as i64)?;
        if new_size > i32::MAX as usize {
            return Err(HashTableError::TooLarge);
        }

        let mut next: Vec<HashIdx> = vec![0; new_size];
        next[..old_size].copy_from_slice(&self.next);
        for (i, slot) in next.iter_mut().enumerate().skip(old_size) {
            *slot = if i + 1 < new_size {
                (i + 1) as HashIdx
            } else {
                -1
            };
        }
        self.key_and_value
            .resize(2 * new_size, LispObject::HASH_UNUSED_ENTRY_KEY);
        self.hash.resize(new_size, 0);
        self.next = next;

        self.index_bits = index_bits;
        self.table_size = new_size as HashIdx;
        self.next_free = old_size as HashIdx;
        self.index = vec![-1; 1usize << index_bits];

        // Rehash: all data occupy entries 0..old_size-1.
        for i in 0..old_size {
            let hash_code = self.hash[i];
            let start_of_bucket = self.hash_index_index(hash_code);
            self.next[i] = self.index[start_of_bucket];
            self.index[start_of_bucket] = i as HashIdx;
        }
        Ok(())
    }

    /// C: `hash_put` — add an entry (KEY must not be present) with a
    /// precomputed HASH; returns its index.
    pub fn put(
        &mut self,
        key: LispObject,
        value: LispObject,
        hash: HashHash,
    ) -> Result<HashIdx, HashTableError> {
        debug_assert!(key != LispObject::HASH_UNUSED_ENTRY_KEY);
        // Increment count after resizing because resizing may fail.
        self.maybe_resize()?;
        self.count += 1;

        // Store key/value in the key_and_value vector.
        let i = self.next_free;
        debug_assert!(!self.entry_used(i as usize));
        self.next_free = self.next[i as usize];
        self.key_and_value[2 * i as usize] = key;
        self.key_and_value[2 * i as usize + 1] = value;

        // Remember its hash code.
        self.hash[i as usize] = hash;

        // Add new entry to its collision chain.
        let start_of_bucket = self.hash_index_index(hash);
        self.next[i as usize] = self.index[start_of_bucket];
        self.index[start_of_bucket] = i;
        Ok(i)
    }

    /// C: the removal half of `hash_remove_from_table` /
    /// `sweep_weak_table`: unlink entry I (whose chain predecessor is
    /// PREV, -1 for the bucket head) and return it to the free list.
    pub fn remove_entry(&mut self, bucket: usize, prev: HashIdx, i: HashIdx) {
        let next = self.next[i as usize];
        // Take entry out of collision chain.
        if prev < 0 {
            self.index[bucket] = next;
        } else {
            self.next[prev as usize] = next;
        }
        // Clear slots in key_and_value and add the slots to the free list.
        self.key_and_value[2 * i as usize] = LispObject::HASH_UNUSED_ENTRY_KEY;
        self.key_and_value[2 * i as usize + 1] = Qnil;
        self.next[i as usize] = self.next_free;
        self.next_free = i;
        self.count -= 1;
        debug_assert!(self.count >= 0);
    }

    /// C: `hash_clear`.
    pub fn clear(&mut self) {
        if self.count > 0 {
            let size = self.size();
            for i in 0..size {
                self.next[i] = if i + 1 < size { (i + 1) as HashIdx } else { -1 };
                self.key_and_value[2 * i] = LispObject::HASH_UNUSED_ENTRY_KEY;
                self.key_and_value[2 * i + 1] = Qnil;
            }
            for slot in self.index.iter_mut() {
                *slot = -1;
            }
            self.next_free = 0;
            self.count = 0;
        }
    }

    /// The reader's deferred insertion for a user-defined test (see
    /// `frozen`): append the pair without hashing it.
    pub fn put_frozen(&mut self, key: LispObject, value: LispObject) -> Result<(), HashTableError> {
        self.frozen = true;
        self.maybe_resize()?;
        let i = self.next_free;
        self.next_free = self.next[i as usize];
        self.key_and_value[2 * i as usize] = key;
        self.key_and_value[2 * i as usize + 1] = value;
        self.count += 1;
        Ok(())
    }

    /// Drain every pair of a table (in slot order) and leave it empty;
    /// the evaluator's thaw re-inserts them through the real test.
    pub fn take_all_entries(&mut self) -> Vec<(LispObject, LispObject)> {
        let mut pairs = Vec::with_capacity(self.count as usize);
        for i in 0..self.size() {
            if self.entry_used(i) {
                pairs.push((self.key_and_value[2 * i], self.key_and_value[2 * i + 1]));
            }
        }
        // hash_clear only resets a non-empty table; do it unconditionally
        // since frozen tables never linked their entries.
        let size = self.size();
        for i in 0..size {
            self.next[i] = if i + 1 < size { (i + 1) as HashIdx } else { -1 };
            self.key_and_value[2 * i] = LispObject::HASH_UNUSED_ENTRY_KEY;
            self.key_and_value[2 * i + 1] = Qnil;
        }
        for slot in self.index.iter_mut() {
            *slot = -1;
        }
        self.next_free = if size > 0 { 0 } else { -1 };
        self.count = 0;
        self.frozen = false;
        pairs
    }
}

/// C: the argument scan of `Fmake_hash_table`, split so that the caller
/// resolves a user-defined `:test` (which may consult Lisp state) between
/// finding it and validating the remaining arguments — C's order of
/// checks is preserved: test, then size, weakness, leftover arguments.
pub struct HashTableArgParser {
    used: Vec<bool>,
    test: LispObject,
}

impl HashTableArgParser {
    /// Scan ARGS for `:test TEST` (default `eql`).
    pub fn new(args: &[LispObject]) -> Self {
        let mut used = vec![false; args.len()];
        let i = get_key_arg(QCtest, args, &mut used);
        let test = if i != 0 { args[i] } else { Qeql };
        HashTableArgParser { used, test }
    }

    /// The `:test` argument (a symbol, if the call is valid).
    pub fn test(&self) -> LispObject {
        self.test
    }

    /// Validate `:purecopy`, `:size`, `:weakness` and the leftover
    /// arguments, then build the table with the resolved TEST.
    pub fn finish(
        mut self,
        args: &[LispObject],
        test: HashTableTest,
    ) -> Result<HashTable, HashTableArgError> {
        // See if there's a `:purecopy PURECOPY' argument.
        let i = get_key_arg(QCpurecopy, args, &mut self.used);
        let purecopy = i != 0 && !args[i].is_nil();
        // See if there's a `:size SIZE' argument.
        let i = get_key_arg(QCsize, args, &mut self.used);
        let size_arg = if i != 0 { args[i] } else { Qnil };
        let size: i64 = if size_arg.is_nil() {
            0 // C: DEFAULT_HASH_SIZE
        } else if let Some(n) = size_arg.as_fixnum().filter(|&n| n >= 0) {
            n
        } else {
            return Err(HashTableArgError::InvalidSize(size_arg));
        };
        // Look for `:weakness WEAK'.
        let i = get_key_arg(QCweakness, args, &mut self.used);
        let weakness = if i != 0 { args[i] } else { Qnil };
        let weak = if weakness.is_nil() {
            Weakness::None
        } else if weakness == Qkey {
            Weakness::Key
        } else if weakness == Qvalue {
            Weakness::Value
        } else if weakness == Qkey_or_value {
            Weakness::KeyOrValue
        } else if weakness == Qt || weakness == Qkey_and_value {
            Weakness::KeyAndValue
        } else {
            return Err(HashTableArgError::InvalidWeakness(weakness));
        };
        // Now, all args should have been used up, or there's a problem.
        let mut i = 0;
        while i < args.len() {
            if !self.used[i] {
                // Ignore obsolete arguments.
                if args[i] == QCrehash_threshold || args[i] == QCrehash_size {
                    i += 1;
                } else {
                    return Err(HashTableArgError::InvalidArgumentList(args[i]));
                }
            }
            i += 1;
        }
        HashTable::new(test, size, weak, purecopy).map_err(|_| HashTableArgError::TooLarge)
    }
}

/// C: `get_key_arg` — find KEY among the keyword/argument pairs of ARGS
/// not yet consumed; mark both and return the argument's index, or 0.
fn get_key_arg(key: LispObject, args: &[LispObject], used: &mut [bool]) -> usize {
    for i in 1..args.len() {
        if !used[i - 1] && args[i - 1] == key {
            used[i - 1] = true;
            used[i] = true;
            return i;
        }
    }
    0
}

impl Heap {
    /// C: `make_lisp_hash_table` — allocate the table object.
    pub fn make_hash_table(&mut self, table: HashTable) -> LispObject {
        let bytes = size_of::<Vectorlike>()
            + size_of::<HashTable>()
            + table.index.len() * 4
            + table.size() * (4 + 4 + 16);
        self.account_alloc(bytes);
        let idx = self.vectors.alloc(Vectorlike::HashTable(Box::new(table)));
        LispObject::from_vector_index(VectorIdx(idx))
    }

    /// C: `HASH_TABLE_P`.
    pub fn is_hash_table(&self, obj: LispObject) -> bool {
        self.hash_table(obj).is_some()
    }

    /// C: `XHASH_TABLE` — the table if OBJ is one.
    pub fn hash_table(&self, obj: LispObject) -> Option<&HashTable> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::HashTable(h) => Some(h),
            _ => None,
        }
    }

    pub fn hash_table_mut(&mut self, obj: LispObject) -> Option<&mut HashTable> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get_mut(obj.vector_idx().0) {
            Vectorlike::HashTable(h) => Some(h),
            _ => None,
        }
    }

    /// C: `plist_get`, src/lisp.h — the non-signaling property lookup
    /// (`FOR_EACH_TAIL_SAFE`: a malformed or circular plist just ends).
    pub fn plist_get(&self, plist: LispObject, prop: LispObject) -> LispObject {
        let mut it = TailIter::new(plist);
        while let Some(tail) = it.step(self) {
            let next = self.cdr(tail);
            if !next.is_cons() {
                break;
            }
            if self.car(tail) == prop {
                return self.car(next);
            }
            // The loop increment steps to `next`'s cdr.
            it.tail = next;
        }
        Qnil
    }

    /// C: `get_hash_table_user_test` as the reader can perform it:
    /// `Fget (test, Qhash_table_test)` on the symbol's own plist (the
    /// evaluator's variant also honors `overriding-plist-environment`).
    pub fn get_hash_table_user_test(
        &self,
        test: LispObject,
    ) -> Result<HashTableTest, HashTableArgError> {
        if !test.is_symbol() {
            return Err(HashTableArgError::TestNotSymbol(test));
        }
        let prop = self.plist_get(self.symbol(test).plist, Qhash_table_test);
        self.user_test_from_property(test, prop)
    }

    /// The validation `get_hash_table_user_test` applies to the
    /// `hash-table-test` property value PROP: `(CMP HASH . _)`.
    pub fn user_test_from_property(
        &self,
        test: LispObject,
        prop: LispObject,
    ) -> Result<HashTableTest, HashTableArgError> {
        if !prop.is_cons() || !self.cdr(prop).is_cons() {
            return Err(HashTableArgError::InvalidTest(test));
        }
        let equal_fn = self.car(prop);
        let hash_fn = self.car(self.cdr(prop));
        Ok(HashTableTest::user(test, equal_fn, hash_fn))
    }

    /// C: `hash_from_key` for a standard test.
    pub fn std_hash(&self, test: StdTest, key: LispObject) -> HashHash {
        match test {
            StdTest::Eq => self.hashfn_eq(key),
            StdTest::Eql => self.hashfn_eql(key),
            StdTest::Equal => self.hashfn_equal(key),
        }
    }

    /// C: `h->test->cmpfn` for a standard test (`eq` has none: keys
    /// match only by identity).
    pub fn std_cmp(&self, test: StdTest, a: LispObject, b: LispObject) -> Result<bool, EqualError> {
        match test {
            StdTest::Eq => Ok(a == b),
            StdTest::Eql => Ok(self.eql(a, b)),
            StdTest::Equal => self.equal(a, b),
        }
    }

    /// C: `hash_lookup_with_hash` for a table with a standard test.
    pub fn hash_lookup_std(
        &self,
        table: LispObject,
        key: LispObject,
        hash: HashHash,
    ) -> Result<Option<HashIdx>, EqualError> {
        let h = self.hash_table(table).expect("hash table");
        let test = h.test.std.expect("standard test");
        let start_of_bucket = h.hash_index_index(hash);
        let mut i = h.index_at(start_of_bucket);
        while i >= 0 {
            let k = h.key(i);
            if key == k
                || (test != StdTest::Eq && hash == h.hash_at(i) && self.std_cmp(test, key, k)?)
            {
                return Ok(Some(i));
            }
            i = h.next_at(i);
        }
        Ok(None)
    }

    /// C: `Fputhash` for a table with a standard test (the reader's path
    /// for `#s(hash-table ...)` literals).
    pub fn hash_put_std(
        &mut self,
        table: LispObject,
        key: LispObject,
        value: LispObject,
    ) -> Result<(), HashTableError> {
        let test = self
            .hash_table(table)
            .expect("hash table")
            .test
            .std
            .expect("standard test");
        let hash = self.std_hash(test, key);
        match self.hash_lookup_std(table, key, hash)? {
            Some(i) => self.hash_table_mut(table).unwrap().set_value(i, value),
            None => {
                self.hash_table_mut(table).unwrap().put(key, value, hash)?;
            }
        }
        Ok(())
    }
}
