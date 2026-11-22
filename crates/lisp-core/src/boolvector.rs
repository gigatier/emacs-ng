//! C: `struct Lisp_Bool_Vector`, src/lisp.h, with the bit operations of
//! src/alloc.c (`bool_vector_fill`) and src/data.c
//! (`bool_vector_binop_driver`, `Fbool_vector_not`,
//! `Fbool_vector_count_population`, `Fbool_vector_count_consecutive`) and
//! src/fns.c (`bool_vector_cmp`). Bits are packed little-endian in bytes
//! as in C; the padding bits of the last byte are always zero.

use crate::heap::Heap;
use crate::object::{LispObject, VectorIdx};
use crate::vector::Vectorlike;

/// C: `BOOL_VECTOR_BITS_PER_CHAR`.
pub const BOOL_VECTOR_BITS_PER_CHAR: usize = 8;

/// C: `struct Lisp_Bool_Vector`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoolVector {
    /// C: `size` — the size in bits.
    pub size: usize,
    /// C: `data` — the bits, packed into bytes.
    pub data: Vec<u8>,
}

/// C: `enum bool_vector_op`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BoolVectorOp {
    ExclusiveOr,
    Union,
    Intersection,
    SetDifference,
    Subsetp,
}

/// C: `bool_vector_bytes`.
pub fn bool_vector_bytes(size: usize) -> usize {
    size.div_ceil(BOOL_VECTOR_BITS_PER_CHAR)
}

impl BoolVector {
    /// C: `make_uninit_bool_vector` with cleared storage.
    pub fn new(size: usize) -> Self {
        BoolVector {
            size,
            data: vec![0; bool_vector_bytes(size)],
        }
    }

    /// C: `bool_vector_bitref`.
    pub fn bitref(&self, i: usize) -> bool {
        debug_assert!(i < self.size);
        self.data[i / BOOL_VECTOR_BITS_PER_CHAR] & (1 << (i % BOOL_VECTOR_BITS_PER_CHAR)) != 0
    }

    /// C: `bool_vector_set`.
    pub fn set(&mut self, i: usize, b: bool) {
        debug_assert!(i < self.size);
        let byte = &mut self.data[i / BOOL_VECTOR_BITS_PER_CHAR];
        let mask = 1u8 << (i % BOOL_VECTOR_BITS_PER_CHAR);
        if b {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }

    /// C: `bool_vector_fill` — every bit to INIT, padding bits kept zero.
    pub fn fill(&mut self, init: bool) {
        let nbits = self.size;
        if nbits > 0 {
            let pattern: u8 = if init { 0xFF } else { 0 };
            let nbytes = bool_vector_bytes(nbits);
            let last_mask: u8 = !(0xFFu32 << ((nbits - 1) % BOOL_VECTOR_BITS_PER_CHAR + 1)) as u8;
            for b in &mut self.data[..nbytes - 1] {
                *b = pattern;
            }
            self.data[nbytes - 1] = pattern & last_mask;
        }
    }

    /// The bits as little-endian 64-bit words (C: `bits_word`), padding
    /// bits zero.
    pub fn words(&self) -> Vec<u64> {
        self.data
            .chunks(8)
            .map(|chunk| {
                let mut w = [0u8; 8];
                w[..chunk.len()].copy_from_slice(chunk);
                u64::from_le_bytes(w)
            })
            .collect()
    }

    /// C: `Fbool_vector_count_population`.
    pub fn count_population(&self) -> usize {
        self.data.iter().map(|b| b.count_ones() as usize).sum()
    }

    /// C: `Fbool_vector_count_consecutive` — the number of consecutive
    /// elements equal to B starting at index I (I may be the size).
    pub fn count_consecutive(&self, b: bool, i: usize) -> usize {
        let mut count = 0;
        let mut k = i;
        while k < self.size && self.bitref(k) == b {
            count += 1;
            k += 1;
        }
        count
    }

    /// C: the word loop of `bool_vector_binop_driver` for OP over A and B
    /// (same size), as the result's bytes.
    pub fn binop(a: &BoolVector, b: &BoolVector, op: BoolVectorOp) -> Vec<u8> {
        a.data
            .iter()
            .zip(b.data.iter())
            .map(|(&x, &y)| match op {
                BoolVectorOp::ExclusiveOr => x ^ y,
                BoolVectorOp::Union => x | y,
                BoolVectorOp::Intersection => x & y,
                BoolVectorOp::SetDifference => x & !y,
                BoolVectorOp::Subsetp => unreachable!("subsetp has no result bits"),
            })
            .collect()
    }

    /// C: the `bool_vector_subsetp` case — no bit of A outside B.
    pub fn subsetp(a: &BoolVector, b: &BoolVector) -> bool {
        a.data.iter().zip(b.data.iter()).all(|(&x, &y)| x & !y == 0)
    }

    /// C: `Fbool_vector_not`'s computation — the complement with the
    /// spare bits cleared.
    pub fn not_bits(a: &BoolVector) -> Vec<u8> {
        let mut out: Vec<u8> = a.data.iter().map(|&x| !x).collect();
        let nbits = a.size;
        if !nbits.is_multiple_of(BOOL_VECTOR_BITS_PER_CHAR) {
            let last = out.len() - 1;
            out[last] &= ((1u32 << (nbits % BOOL_VECTOR_BITS_PER_CHAR)) - 1) as u8;
        }
        out
    }

    /// C: `bool_vector_cmp`, src/fns.c — -1/0/1 for `value<`: the first
    /// differing bit decides (set in A → A is greater); a prefix sorts
    /// first.
    pub fn compare(a: &BoolVector, b: &BoolVector) -> i32 {
        let n = a.size.min(b.size);
        for i in 0..n {
            let (x, y) = (a.bitref(i), b.bitref(i));
            if x != y {
                return if x { 1 } else { -1 };
            }
        }
        match a.size.cmp(&b.size) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    }
}

impl Heap {
    /// Allocate a bool vector object.
    pub fn make_bool_vector(&mut self, bv: BoolVector) -> LispObject {
        self.account_alloc(size_of::<Vectorlike>() + bv.data.len());
        self.consed.vector_cells += 1;
        let idx = self.vectors.alloc(Vectorlike::BoolVector(bv));
        LispObject::from_vector_index(VectorIdx(idx))
    }

    /// C: `BOOL_VECTOR_P`.
    pub fn is_bool_vector(&self, obj: LispObject) -> bool {
        self.bool_vector(obj).is_some()
    }

    /// C: `XBOOL_VECTOR`.
    pub fn bool_vector(&self, obj: LispObject) -> Option<&BoolVector> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::BoolVector(b) => Some(b),
            _ => None,
        }
    }

    pub fn bool_vector_mut(&mut self, obj: LispObject) -> Option<&mut BoolVector> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get_mut(obj.vector_idx().0) {
            Vectorlike::BoolVector(b) => Some(b),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_and_bits() {
        let mut v = BoolVector::new(10);
        v.fill(true);
        assert_eq!(v.data, vec![0xFF, 0x03]);
        assert!(v.bitref(9));
        v.set(9, false);
        assert_eq!(v.data[1], 0x01);
        assert_eq!(v.count_population(), 9);
        assert_eq!(v.count_consecutive(true, 0), 9);
        assert_eq!(v.count_consecutive(false, 9), 1);
        assert_eq!(v.count_consecutive(true, 10), 0);
        assert_eq!(BoolVector::not_bits(&v), vec![0x00, 0x02]);
    }

    #[test]
    fn compare() {
        let mut a = BoolVector::new(3);
        let mut b = BoolVector::new(3);
        assert_eq!(BoolVector::compare(&a, &b), 0);
        a.set(1, true);
        assert_eq!(BoolVector::compare(&a, &b), 1);
        b.set(0, true);
        assert_eq!(BoolVector::compare(&a, &b), -1);
        let c = BoolVector::new(2);
        assert_eq!(BoolVector::compare(&c, &BoolVector::new(3)), -1);
    }
}
