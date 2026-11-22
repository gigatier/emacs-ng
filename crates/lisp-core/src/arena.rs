//! Typed object pools with mark bits and free lists.
//!
//! C: src/alloc.c manages per-type blocks (`cons_block`, `float_block`,
//! `symbol_block`, ...) with free lists threaded through dead objects and
//! mark bits stored in block headers. The Rust translation gives each type
//! one growable arena addressed by the index carried in a `LispObject`
//! handle; mark/live bits live in side bitsets and the free list is an
//! explicit stack of indices.
//!
//! The *mechanics* differ from C by design (safety policy: no pointers,
//! no intrusive free-list links). The *observable semantics* match:
//! unreachable slots are reclaimed at GC and their indices reused by later
//! allocations, exactly as C reuses addresses.

/// Minimal fixed-purpose bitset (no external dependencies).
#[derive(Default)]
pub(crate) struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    fn ensure(&mut self, index: usize) {
        let word = index / 64;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
    }

    pub(crate) fn get(&self, index: usize) -> bool {
        self.words
            .get(index / 64)
            .is_some_and(|w| w & (1 << (index % 64)) != 0)
    }

    pub(crate) fn set(&mut self, index: usize) {
        self.ensure(index);
        self.words[index / 64] |= 1 << (index % 64);
    }

    pub(crate) fn clear(&mut self, index: usize) {
        if let Some(w) = self.words.get_mut(index / 64) {
            *w &= !(1 << (index % 64));
        }
    }

    pub(crate) fn clear_all(&mut self) {
        self.words.fill(0);
    }
}

/// One typed object pool. `T` is the unboxed object payload
/// (`Cons`, `Symbol`, `LispString`, `Vectorlike`, `f64`).
pub(crate) struct Arena<T> {
    slots: Vec<T>,
    /// Slot currently holds a live (allocated, not swept) object.
    live: BitSet,
    /// GC mark bits; only meaningful during a collection.
    marks: BitSet,
    /// Indices available for reuse. C: per-type `*_free_list` chains.
    free: Vec<u32>,
    live_count: usize,
    /// Debug aid: when false, swept slots are never reused, so a stale
    /// handle to a collected object trips the liveness assertion instead
    /// of silently aliasing a new object (GC stress testing).
    pub(crate) reuse_freed: bool,
}

impl<T: Default> Arena<T> {
    pub(crate) fn new() -> Self {
        Self {
            slots: Vec::new(),
            live: BitSet::default(),
            marks: BitSet::default(),
            free: Vec::new(),
            live_count: 0,
            reuse_freed: true,
        }
    }

    /// Allocate a slot, reusing a freed one when available.
    /// Never triggers GC (see the crate-level invariant).
    pub(crate) fn alloc(&mut self, value: T) -> u32 {
        self.live_count += 1;
        if self.reuse_freed
            && let Some(idx) = self.free.pop()
        {
            debug_assert!(!self.live.get(idx as usize));
            self.slots[idx as usize] = value;
            self.live.set(idx as usize);
            idx
        } else {
            let idx = self.slots.len();
            assert!(idx <= u32::MAX as usize, "arena exhausted u32 index space");
            self.slots.push(value);
            self.live.set(idx);
            idx as u32
        }
    }

    pub(crate) fn get(&self, idx: u32) -> &T {
        debug_assert!(self.live.get(idx as usize), "access to dead arena slot");
        &self.slots[idx as usize]
    }

    pub(crate) fn get_mut(&mut self, idx: u32) -> &mut T {
        debug_assert!(self.live.get(idx as usize), "access to dead arena slot");
        &mut self.slots[idx as usize]
    }

    pub(crate) fn is_marked(&self, idx: u32) -> bool {
        self.marks.get(idx as usize)
    }

    pub(crate) fn set_mark(&mut self, idx: u32) {
        debug_assert!(self.live.get(idx as usize), "marking dead arena slot");
        self.marks.set(idx as usize);
    }

    pub(crate) fn is_live(&self, idx: u32) -> bool {
        self.live.get(idx as usize)
    }

    /// The number of slots ever allocated (live or free); valid indices
    /// are `0..len()`.
    pub(crate) fn len(&self) -> u32 {
        self.slots.len() as u32
    }

    pub(crate) fn live_count(&self) -> usize {
        self.live_count
    }

    /// Free every live-but-unmarked slot, then clear all mark bits.
    /// Returns the number of slots freed.
    ///
    /// C: the `sweep_conses` / `sweep_floats` / `sweep_symbols` /
    /// `sweep_strings` / vector sweep family in src/alloc.c, which push
    /// dead objects onto free lists and unmark survivors.
    pub(crate) fn sweep(&mut self) -> usize {
        let mut freed = 0;
        for idx in 0..self.slots.len() {
            if self.live.get(idx) && !self.marks.get(idx) {
                // Resetting to T::default() drops owned payload (string
                // bytes, vector elements), the moral equivalent of C
                // returning sdata / vector blocks to their allocators.
                self.slots[idx] = T::default();
                self.live.clear(idx);
                self.free.push(idx as u32);
                freed += 1;
            }
        }
        self.live_count -= freed;
        self.marks.clear_all();
        freed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_reuses_swept_slots() {
        let mut a: Arena<u32> = Arena::new();
        let i0 = a.alloc(10);
        let i1 = a.alloc(11);
        assert_eq!((i0, i1), (0, 1));
        assert_eq!(a.live_count(), 2);

        // Mark only slot 1; sweep must free slot 0 and reuse it next.
        a.set_mark(i1);
        assert_eq!(a.sweep(), 1);
        assert_eq!(a.live_count(), 1);
        assert!(!a.is_live(i0));
        assert!(a.is_live(i1));
        assert_eq!(*a.get(i1), 11);

        let i2 = a.alloc(12);
        assert_eq!(i2, i0, "freed index is reused");
        assert_eq!(*a.get(i2), 12);
    }

    #[test]
    fn sweep_clears_marks_for_next_cycle() {
        let mut a: Arena<u32> = Arena::new();
        let i = a.alloc(1);
        a.set_mark(i);
        a.sweep();
        assert!(!a.is_marked(i), "marks reset after sweep");
        // Unmarked now: a second sweep collects it.
        assert_eq!(a.sweep(), 1);
        assert_eq!(a.live_count(), 0);
    }
}
