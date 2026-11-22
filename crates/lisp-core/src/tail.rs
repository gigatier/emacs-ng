//! C: `FOR_EACH_TAIL_INTERNAL`, src/lisp.h — Brent's teleporting
//! tortoise-hare cycle detection over a list's tails.

use crate::heap::Heap;
use crate::object::LispObject;

impl Heap {
    /// C: `Fproper_list_p` as a length: `Some(len)` for a nil-terminated,
    /// acyclic list, `None` otherwise.
    pub fn proper_list_length(&self, object: LispObject) -> Option<usize> {
        let mut n = 0usize;
        let mut it = TailIter::new(object);
        while it.step(self).is_some() {
            n += 1;
        }
        if it.cycle || !it.tail.is_nil() {
            None
        } else {
            Some(n)
        }
    }
}

/// C: `struct for_each_tail_internal` + the loop of `FOR_EACH_TAIL`.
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
