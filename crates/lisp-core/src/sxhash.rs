//! C: the `sxhash` family, src/fns.c — hash codes for the `eq`, `eql`
//! and `equal` tests, and the `hashfn_*` reductions to `hash_hash_t`.
//!
//! `XHASH` in C is the object's address bits. Here it is the arena
//! handle, so hash *values* for symbols, obarrays, subrs and hash tables
//! differ from a real Emacs (they differ between two Emacs runs too);
//! fixnums, floats, bignums, strings and structures built from them hash
//! identically, which the differential tests pin.

use num_traits::Signed;

use crate::heap::Heap;
use crate::obarray::{hash_string, reduce_emacs_uint_to_hash_hash, sxhash_combine};
use crate::object::{FIXNUM_BITS, LispObject, LispType};
use crate::vector::Vectorlike;

/// C: `SXHASH_MAX_DEPTH` — maximum depth up to which to dive into Lisp
/// structures.
const SXHASH_MAX_DEPTH: i32 = 3;

/// C: `SXHASH_MAX_LEN` — maximum length up to which to take list and
/// vector elements into account.
const SXHASH_MAX_LEN: usize = 7;

/// C: `PSEUDOVECTOR_FLAG`, src/lisp.h (`PTRDIFF_MAX - PTRDIFF_MAX / 2`).
pub const PSEUDOVECTOR_FLAG: u64 = 1 << 62;
/// C: `PSEUDOVECTOR_AREA_BITS`.
pub const PSEUDOVECTOR_AREA_BITS: u32 = 24;
/// C: `PVEC_CLOSURE` in `enum pvec_type`.
pub const PVEC_CLOSURE: u64 = 31;
/// C: `PVEC_CHAR_TABLE`.
pub const PVEC_CHAR_TABLE: u64 = 32;
/// C: `PVEC_RECORD`.
pub const PVEC_RECORD: u64 = 34;

/// C: `SXHASH_REDUCE` — hash X into the range `0..INTMASK`.
pub fn sxhash_reduce(x: u64) -> u64 {
    (x ^ (x >> (64 - FIXNUM_BITS))) & ((1u64 << FIXNUM_BITS) - 1)
}

/// C: `reduce_emacs_uint_to_fixnum` — the `sxhash-*` return value.
pub fn reduce_emacs_uint_to_fixnum(x: u64) -> LispObject {
    LispObject::from_ufixnum(sxhash_reduce(x))
}

/// C: `ASIZE` of a pseudovector whose slots are all Lisp objects:
/// `PSEUDOVECTOR_FLAG | (type << PSEUDOVECTOR_AREA_BITS) | nslots`.
fn pseudovector_asize(pvec_type: u64, nslots: usize) -> u64 {
    PSEUDOVECTOR_FLAG | (pvec_type << PSEUDOVECTOR_AREA_BITS) | nslots as u64
}

impl Heap {
    /// C: `sxhash_eq` — `XHASH (k) ^ XTYPE (k)` (XTYPE keeps `Lisp_Int0`
    /// and `Lisp_Int1` distinct here, as the C does).
    pub fn sxhash_eq(&self, key: LispObject) -> u64 {
        key.xhash() ^ key.type_tag()
    }

    /// C: `sxhash_eql` — floats and bignums by value, the rest by identity.
    pub fn sxhash_eql(&self, key: LispObject) -> u64 {
        if key.is_float() || self.bignum(key).is_some() {
            self.sxhash(key)
        } else {
            self.sxhash_eq(key)
        }
    }

    /// C: `sxhash` — a hash code consistent with `equal`.
    pub fn sxhash(&self, obj: LispObject) -> u64 {
        self.sxhash_obj(obj, 0)
    }

    /// C: `hashfn_eq`.
    pub fn hashfn_eq(&self, key: LispObject) -> u32 {
        reduce_emacs_uint_to_hash_hash(self.sxhash_eq(key))
    }

    /// C: `hashfn_eql`.
    pub fn hashfn_eql(&self, key: LispObject) -> u32 {
        reduce_emacs_uint_to_hash_hash(self.sxhash_eql(key))
    }

    /// C: `hashfn_equal`.
    pub fn hashfn_equal(&self, key: LispObject) -> u32 {
        reduce_emacs_uint_to_hash_hash(self.sxhash(key))
    }

    /// C: `sxhash_obj`.
    fn sxhash_obj(&self, obj: LispObject, depth: i32) -> u64 {
        if depth > SXHASH_MAX_DEPTH {
            return 0;
        }
        match obj.xtype() {
            LispType::Fixnum => obj.xufixnum(),
            // C: XHASH (obj) — see the module docs.
            LispType::Symbol => obj.xhash(),
            LispType::String => hash_string(self.string(obj).bytes()),
            LispType::Vectorlike => match self.vectorlike(obj) {
                // According to the CL HyperSpec, two arrays are equal
                // only if they are 'eq', except for strings and
                // bit-vectors. In Emacs, this works differently. We have
                // to compare element by element. Same for pseudovectors
                // that internal_equal examines the Lisp contents of.
                Vectorlike::Normal(v) => self.sxhash_vector(v, v.len() as u64, depth),
                Vectorlike::Closure(v) => {
                    self.sxhash_vector(v, pseudovector_asize(PVEC_CLOSURE, v.len()), depth)
                }
                Vectorlike::Record(v) => {
                    self.sxhash_vector(v, pseudovector_asize(PVEC_RECORD, v.len()), depth)
                }
                Vectorlike::CharTable(t) => {
                    let slots: Vec<LispObject> = (0..t.nslots()).map(|i| t.slot(i)).collect();
                    self.sxhash_vector(
                        &slots,
                        pseudovector_asize(PVEC_CHAR_TABLE, slots.len()),
                        depth,
                    )
                }
                // 'sxhash_vector' can't be applied to a sub-char-table
                // and it's probably not worth looking into them anyway!
                Vectorlike::SubCharTable(_) => 42,
                Vectorlike::Bignum(b) => {
                    // C: sxhash_bignum — the sign, then each limb.
                    let mut hash: u64 = u64::from(b.is_negative());
                    for limb in b.magnitude().to_u64_digits() {
                        hash = sxhash_combine(hash, limb);
                    }
                    hash
                }
                Vectorlike::BoolVector(bv) => {
                    // C: sxhash_bool_vector — the size, then up to
                    // SXHASH_MAX_LEN data words.
                    let mut hash = bv.size as u64;
                    for w in bv.words().into_iter().take(SXHASH_MAX_LEN) {
                        hash = sxhash_combine(hash, w);
                    }
                    hash
                }
                Vectorlike::Marker(m) => {
                    // C: sxhash_combine ((intptr_t) buffer, bytepos) — a
                    // null buffer contributes 0.
                    let bytepos = if m.buffer.is_none() {
                        0
                    } else {
                        m.bytepos.0 as u64
                    };
                    let buf = m.buffer.map_or(0, |b| b.xhash());
                    sxhash_combine(buf, bytepos)
                }
                // Others are 'equal' if they are 'eq', so take their
                // address as hash.
                Vectorlike::Obarray(_)
                | Vectorlike::Subr(_)
                | Vectorlike::HashTable(_)
                | Vectorlike::Buffer(_) => obj.xhash(),
            },
            LispType::Cons => self.sxhash_list(obj, depth),
            // C: sxhash_float — sxhash_combine over the double's words;
            // one 64-bit word, so the hash is the bit pattern itself.
            LispType::Float => sxhash_combine(0, self.float_value(obj).to_bits()),
        }
    }

    /// C: `sxhash_list`.
    fn sxhash_list(&self, list: LispObject, depth: i32) -> u64 {
        let mut hash: u64 = 0;
        let mut list = list;
        if depth < SXHASH_MAX_DEPTH {
            let mut i = 0;
            while list.is_cons() && i < SXHASH_MAX_LEN {
                let hash2 = self.sxhash_obj(self.car(list), depth + 1);
                hash = sxhash_combine(hash, hash2);
                list = self.cdr(list);
                i += 1;
            }
        }
        if !list.is_nil() {
            let hash2 = self.sxhash_obj(list, depth + 1);
            hash = sxhash_combine(hash, hash2);
        }
        hash
    }

    /// C: `sxhash_vector` — ASIZE is the raw size header (with the
    /// pseudovector bits for closures and records), the element count is
    /// `PVSIZE` for pseudovectors.
    fn sxhash_vector(&self, slots: &[LispObject], asize: u64, depth: i32) -> u64 {
        let mut hash = asize;
        let n = SXHASH_MAX_LEN.min(if asize & PSEUDOVECTOR_FLAG != 0 {
            slots.len()
        } else {
            asize as usize
        });
        for &slot in &slots[..n] {
            let hash2 = self.sxhash_obj(slot, depth + 1);
            hash = sxhash_combine(hash, hash2);
        }
        hash
    }
}
