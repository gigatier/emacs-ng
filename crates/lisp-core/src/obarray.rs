//! C: `struct Lisp_Obarray` (src/lisp.h) and the obarray hash functions.
//!
//! The interning operations themselves (`oblookup`, `intern_sym`,
//! `grow_obarray`, `unintern`) live on [`crate::heap::Heap`] because they
//! traverse the symbol and string arenas; this module holds the data type
//! and the pure hash pipeline.

use crate::object::LispObject;

/// C: `obarray_default_bits`, src/lread.c.
pub const OBARRAY_DEFAULT_BITS: u32 = 3;

/// C: `obarray_max_bits`, src/lread.c:
/// `min (8 * sizeof (int), 8 * sizeof (ptrdiff_t) - word_size_log2) - 1`
/// = min(32, 64 - 6) - 1 = 31 on 64-bit.
pub const OBARRAY_MAX_BITS: u32 = 31;

/// Bits used for the *initial* obarray. C: `make_obarray (15)` in
/// `init_obarray_once`, src/lread.c.
pub(crate) const INITIAL_OBARRAY_BITS: u32 = 15;

/// C: `struct Lisp_Obarray`, src/lisp.h.
#[derive(Debug)]
pub struct Obarray {
    /// 2**size_bits entries, each either a (bare) symbol or the fixnum 0;
    /// bucket members chain through `Symbol::next`.
    pub(crate) buckets: Vec<LispObject>,
    /// C: `size_bits` — log2 of the bucket count.
    pub(crate) size_bits: u32,
    /// C: `count` — number of interned symbols.
    pub(crate) count: usize,
}

impl Obarray {
    /// C: `make_obarray`, src/lread.c.
    pub(crate) fn with_bits(bits: u32) -> Self {
        Obarray {
            buckets: vec![LispObject::from_fixnum(0); 1usize << bits],
            size_bits: bits,
            count: 0,
        }
    }

    /// C: `obarray_size`, src/lisp.h.
    pub fn size(&self) -> usize {
        1usize << self.size_bits
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// C: `obarray_index`, src/lread.c — bucket of a name's bytes.
    pub(crate) fn index_for(&self, name_bytes: &[u8]) -> usize {
        knuth_hash(
            reduce_emacs_uint_to_hash_hash(hash_string(name_bytes)),
            self.size_bits,
        )
    }
}

/// C: `hash_string`, src/fns.c.
///
/// Word-at-a-time string hash. The C version reads `EMACS_UINT`s with
/// `memcpy`, i.e. host byte order; every supported target here is
/// little-endian, and we fix little-endian explicitly so the result is
/// deterministic and matches the GNU Emacs oracle binary on this machine
/// (validated by the differential obarray tests).
pub(crate) fn hash_string(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    let mut hash = len as u64;
    if len >= 8 {
        // C: at most 8 word-sized steps across the string...
        let step = usize::max(8, len >> 3);
        let mut p = 0;
        while p + 8 <= len {
            let c = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
            p += step;
            hash = sxhash_combine(hash, c);
        }
        // ...plus the final word, where strings most often differ
        // (possibly re-hashing some bytes).
        let c = u64::from_le_bytes(bytes[len - 8..].try_into().unwrap());
        hash = sxhash_combine(hash, c);
    } else {
        // C: strings shorter than a word use smaller loads.
        let mut p = 0;
        let mut tail: u64 = 0;
        if len - p >= 4 {
            tail =
                (tail << 32) + u64::from(u32::from_le_bytes(bytes[p..p + 4].try_into().unwrap()));
            p += 4;
        }
        if len - p >= 2 {
            tail =
                (tail << 16) + u64::from(u16::from_le_bytes(bytes[p..p + 2].try_into().unwrap()));
            p += 2;
        }
        if p < len {
            tail = (tail << 8) + u64::from(bytes[p]);
        }
        hash = sxhash_combine(hash, tail);
    }
    hash
}

/// C: `sxhash_combine`, src/lisp.h:
/// `(x << 4) + (x >> (EMACS_INT_WIDTH - 4)) + y` on `EMACS_UINT`.
pub fn sxhash_combine(x: u64, y: u64) -> u64 {
    (x << 4).wrapping_add(x >> 60).wrapping_add(y)
}

/// C: `reduce_emacs_uint_to_hash_hash`, src/lisp.h
/// (`hash_hash_t` is `unsigned int`).
pub fn reduce_emacs_uint_to_hash_hash(x: u64) -> u32 {
    (x ^ (x >> 32)) as u32
}

/// C: `knuth_hash`, src/lisp.h — multiplicative hashing reducing to
/// `bits` wide.
pub(crate) fn knuth_hash(hash: u32, bits: u32) -> usize {
    let alpha: u32 = 2654435769; // 2**32 / phi
    let product = hash.wrapping_mul(alpha);
    // C converts to a wider type "so that the shift works when BITS == 0".
    ((u64::from(product)) >> (32 - bits)) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knuth_hash_handles_zero_bits() {
        assert_eq!(knuth_hash(0xdeadbeef, 0), 0);
    }

    #[test]
    fn index_is_always_in_range() {
        for bits in [0u32, 1, 3, 15] {
            let oa = Obarray::with_bits(bits);
            for name in [
                "",
                "a",
                "ab",
                "abc",
                "abcd",
                "abcdefg",
                "exactly8",
                "ninebytes",
                "a-much-longer-symbol-name-indeed",
                "λ",
                "héllo-wörld",
            ] {
                assert!(oa.index_for(name.as_bytes()) < oa.size());
            }
        }
    }

    #[test]
    fn hash_distinguishes_tails() {
        // The final-word reread exists because strings often differ at the
        // end; sanity-check that such pairs do hash differently.
        assert_ne!(
            hash_string(b"prefix-prefix-prefix-a"),
            hash_string(b"prefix-prefix-prefix-b"),
        );
    }
}
