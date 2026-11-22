//! C: the string section of src/fns.c — comparison (`compare-strings`,
//! `string-distance`, `string-version-lessp`, `string-collate-*`,
//! `value<`), multibyte/unibyte conversion, `string-search`,
//! `clear-string`, base64, `secure-hash`/`md5`, `object-intervals`, the
//! widget property functions — plus the portable character.c DEFUNs
//! (`unibyte-char-to-multibyte`, `multibyte-char-to-unibyte`,
//! `char-resolve-modifiers`).

use lisp_core::character::{
    ascii_char_p, byte8_to_char, char_byte8_head_p, char_byte8_p, char_resolve_modifier_mask,
    char_string, char_to_byte_safe, char_to_byte8, count_size_as_multibyte, make_char_multibyte,
    multibyte_chars_in_text, parse_str_as_multibyte, str_as_multibyte, str_as_unibyte,
    str_to_multibyte, string_char_and_length,
};
use lisp_core::*;
use num_traits::Signed;

use crate::digest;
use crate::filevercmp::filenvercmp;
use crate::interp::{EvalResult, Interp, Unwind};

/// C: `MIME_LINE_LENGTH`.
const MIME_LINE_LENGTH: usize = 76;

/// Characters of STRING in order. C: `fetch_string_char_advance` — a
/// unibyte string yields its bytes as character codes 0..=255.
fn string_chars(heap: &Heap, string: LispObject) -> Vec<u32> {
    let s = heap.string(string);
    if s.is_multibyte() {
        let bytes = s.bytes();
        let mut out = Vec::with_capacity(s.nchars());
        let mut i = 0;
        while i < bytes.len() {
            let (c, len) = string_char_and_length(&bytes[i..]);
            out.push(c);
            i += len;
        }
        out
    } else {
        s.bytes().iter().map(|&b| u32::from(b)).collect()
    }
}

/// C: `fetch_string_char_as_multibyte_advance` — like [`string_chars`]
/// but a unibyte string's non-ASCII bytes are byte8 characters.
fn string_chars_as_multibyte(heap: &Heap, string: LispObject) -> Vec<u32> {
    let s = heap.string(string);
    if s.is_multibyte() {
        string_chars(heap, string)
    } else {
        s.bytes()
            .iter()
            .map(|&b| make_char_multibyte(u32::from(b)))
            .collect()
    }
}

/// C: `string_byte_to_char`, src/fns.c.
fn string_byte_to_char(heap: &Heap, string: LispObject, byte_index: usize) -> usize {
    let s = heap.string(string);
    if s.is_multibyte() {
        multibyte_chars_in_text(&s.bytes()[..byte_index])
    } else {
        byte_index
    }
}

/// C: `string_ascii_p`.
fn string_ascii_p(heap: &Heap, string: LispObject) -> bool {
    heap.string(string).bytes().is_ascii()
}

/// C: `Fupcase` on a character, as far as the ASCII range: the Unicode
/// case tables (casefiddle.c + characters.el) arrive with Phase 4.
fn upcase_char(c: u32) -> u32 {
    if (b'a' as u32..=b'z' as u32).contains(&c) {
        c - 32
    } else {
        c
    }
}

impl Interp {
    /// C: `string_cmp`, src/fns.c — -1/0/1 by character codes, treating
    /// a unibyte string's bytes as characters 0..=255.
    pub fn string_cmp(&self, string1: LispObject, string2: LispObject) -> i32 {
        let (s1, s2) = (self.heap.string(string1), self.heap.string(string2));
        let n = s1.nchars().min(s2.nchars());
        let ascii_ish1 = !s1.is_multibyte() || s1.nchars() == s1.nbytes();
        let ascii_ish2 = !s2.is_multibyte() || s2.nchars() == s2.nbytes();
        if ascii_ish1 && ascii_ish2 {
            // Each argument is either unibyte or all-ASCII multibyte: we
            // can compare bytewise.
            let d = s1.bytes()[..n].cmp(&s2.bytes()[..n]);
            if d != std::cmp::Ordering::Equal {
                return if d == std::cmp::Ordering::Less { -1 } else { 1 };
            }
            return if n < s2.nchars() {
                -1
            } else {
                i32::from(n < s1.nchars())
            };
        }
        // All other cases reduce to comparing the character sequences.
        let c1 = string_chars(&self.heap, string1);
        let c2 = string_chars(&self.heap, string2);
        for i in 0..n {
            if c1[i] != c2[i] {
                return if c1[i] < c2[i] { -1 } else { 1 };
            }
        }
        if n < c2.len() {
            -1
        } else {
            i32::from(n < c1.len())
        }
    }

    /// C: `value_cmp`, src/fns.c — the standard value ordering.
    fn value_cmp(&mut self, a: LispObject, b: LispObject, maxdepth: i32) -> Result<i32, Unwind> {
        if maxdepth < 0 {
            return Err(self.error("Maximum depth exceeded in comparison"));
        }
        let mut a = a;
        let mut b = b;
        loop {
            // Shortcut for a common case.
            if a == b {
                return Ok(0);
            }
            match a.xtype() {
                LispType::Fixnum => {
                    let ia = a.xfixnum();
                    if let Some(ib) = b.as_fixnum() {
                        return Ok(if ia < ib { -1 } else { 1 }); // we know that a != b
                    }
                    if b.is_float() {
                        let fb = self.heap.float_value(b);
                        return Ok(if (ia as f64) < fb {
                            -1
                        } else {
                            i32::from(ia as f64 > fb)
                        });
                    }
                    if let Some(bb) = self.heap.bignum(b) {
                        return Ok(if bb.is_negative() { 1 } else { -1 });
                    }
                }
                LispType::Symbol => {
                    if b.is_symbol() {
                        let (na, nb) = (self.heap.symbol(a).name, self.heap.symbol(b).name);
                        return Ok(self.string_cmp(na, nb));
                    }
                    if b.is_cons() && a.is_nil() {
                        return Ok(-1);
                    }
                }
                LispType::String => {
                    if b.is_string() {
                        return Ok(self.string_cmp(a, b));
                    }
                }
                LispType::Cons => {
                    // C: FOR_EACH_TAIL (b) with A advanced alongside.
                    let mut it = TailIter::new(b);
                    let mut recurse: Option<(LispObject, LispObject)> = None;
                    while let Some(tail) = it.step(&self.heap) {
                        let (ca, cb) = (self.heap.car(a), self.heap.car(tail));
                        let cmp = self.value_cmp(ca, cb, maxdepth - 1)?;
                        if cmp != 0 {
                            return Ok(cmp);
                        }
                        a = self.heap.cdr(a);
                        if !a.is_cons() {
                            recurse = Some((a, self.heap.cdr(tail)));
                            break;
                        }
                    }
                    if let Some((na, nb)) = recurse {
                        a = na;
                        b = nb;
                        continue; // tail_recurse
                    }
                    if it.cycle {
                        return Err(self.circular_list(it.tail));
                    }
                    if it.tail.is_nil() {
                        return Ok(1);
                    }
                    // C: B has been advanced to the offending tail.
                    b = it.tail;
                }
                LispType::Vectorlike => {
                    if b.is_vectorlike() {
                        match (self.heap.vectorlike(a), self.heap.vectorlike(b)) {
                            (Vectorlike::Normal(_), Vectorlike::Normal(_))
                            | (Vectorlike::Record(_), Vectorlike::Record(_)) => {
                                let len_a = self.heap.pvsize(a).unwrap();
                                let len_b = self.heap.pvsize(b).unwrap();
                                for i in 0..len_a.min(len_b) {
                                    let (ea, eb) =
                                        (self.heap.vector_ref(a, i), self.heap.vector_ref(b, i));
                                    let cmp = self.value_cmp(ea, eb, maxdepth - 1)?;
                                    if cmp != 0 {
                                        return Ok(cmp);
                                    }
                                }
                                return Ok(if len_a < len_b {
                                    -1
                                } else {
                                    i32::from(len_a > len_b)
                                });
                            }
                            (Vectorlike::BoolVector(va), Vectorlike::BoolVector(vb)) => {
                                return Ok(BoolVector::compare(va, vb));
                            }
                            (Vectorlike::Marker(ma), Vectorlike::Marker(mb)) => {
                                // C: markers without a buffer sort first;
                                // then by buffer, then by position.
                                let (ma, mb) = (*ma, *mb);
                                let (ba, bb) = match (ma.buffer, mb.buffer) {
                                    (None, None) => return Ok(0),
                                    (None, Some(_)) => return Ok(-1),
                                    (Some(_), None) => return Ok(1),
                                    (Some(ba), Some(bb)) => (ba, bb),
                                };
                                let cmp = self.value_cmp(ba, bb, maxdepth - 1)?;
                                if cmp != 0 {
                                    return Ok(cmp);
                                }
                                return Ok(match ma.charpos.cmp(&mb.charpos) {
                                    std::cmp::Ordering::Less => -1,
                                    std::cmp::Ordering::Equal => 0,
                                    std::cmp::Ordering::Greater => 1,
                                });
                            }
                            (Vectorlike::Buffer(ba), Vectorlike::Buffer(bb)) => {
                                // Killed buffers lack names and sort
                                // before those alive.
                                let na = ba.bvar(BufferSlot::Name);
                                let nb = bb.bvar(BufferSlot::Name);
                                if na.is_nil() {
                                    return Ok(if nb.is_nil() { 0 } else { -1 });
                                }
                                if nb.is_nil() {
                                    return Ok(1);
                                }
                                a = na;
                                b = nb;
                                continue;
                            }
                            (Vectorlike::Bignum(ba), Vectorlike::Bignum(bb)) => {
                                return Ok(match ba.cmp(bb) {
                                    std::cmp::Ordering::Less => -1,
                                    std::cmp::Ordering::Equal => 0,
                                    std::cmp::Ordering::Greater => 1,
                                });
                            }
                            // Treat other (same-type) pseudovectors as
                            // unordered; mixed types are a mismatch.
                            (x, y) if std::mem::discriminant(x) == std::mem::discriminant(y) => {
                                return Ok(0);
                            }
                            _ => {}
                        }
                    } else if self.heap.bignum(a).is_some() {
                        return Ok(-self.value_cmp(b, a, maxdepth)?);
                    }
                }
                LispType::Float => {
                    let fa = self.heap.float_value(a);
                    if b.is_float() {
                        let fb = self.heap.float_value(b);
                        return Ok(if fa < fb { -1 } else { i32::from(fa > fb) });
                    }
                    if let Some(ib) = b.as_fixnum() {
                        let fb = ib as f64;
                        return Ok(if fa < fb { -1 } else { i32::from(fa > fb) });
                    }
                    if let Some(bb) = self.heap.bignum(b) {
                        if fa.is_nan() {
                            return Ok(0);
                        }
                        // C: -mpz_cmp_d (b, fa); GMP orders every integer
                        // below +inf and above -inf.
                        let cmp: i32 = if fa.is_infinite() {
                            if fa > 0.0 { -1 } else { 1 }
                        } else {
                            Self::bignum_cmp_double(bb, fa) as i32
                        };
                        return Ok(-cmp);
                    }
                }
            }
            return Err(self.xsignal2(Qtype_mismatch, a, b));
        }
    }

    /// C: `string_to_multibyte`, src/fns.c.
    pub fn string_to_multibyte(&mut self, string: LispObject) -> LispObject {
        let s = self.heap.string(string);
        if s.is_multibyte() {
            return string;
        }
        let bytes = s.bytes().to_vec();
        let nchars = bytes.len();
        let nbytes = count_size_as_multibyte(&bytes);
        // If all the chars are ASCII, they won't need any more bytes once
        // converted.
        if nbytes == nchars {
            return self.heap.make_multibyte_string(bytes, nbytes);
        }
        let out = str_to_multibyte(&bytes);
        self.heap.make_multibyte_string(out, nchars)
    }

    /// C: `string_make_unibyte`, src/fns.c (`copy_text` from multibyte:
    /// non-ASCII characters keep their low 8 bits).
    pub fn string_make_unibyte(&mut self, string: LispObject) -> LispObject {
        if !self.heap.string(string).is_multibyte() {
            return string;
        }
        let out: Vec<u8> = string_chars(&self.heap, string)
            .into_iter()
            .map(|c| {
                if ascii_char_p(c) {
                    c as u8
                } else {
                    (c & 0xFF) as u8
                }
            })
            .collect();
        self.heap.make_unibyte_string(&out)
    }

    /// C: `extract_data_from_object` for a string, src/fns.c: the bytes
    /// `secure-hash` digests. A multibyte string is encoded with
    /// CODING_SYSTEM (nil: the preferred one, utf-8 here); until coding
    /// systems arrive (Phase 7) every accepted system is the UTF-8
    /// family, whose encoding of our internal text is the text itself
    /// with raw-byte characters as single bytes.
    fn extract_data_from_string(
        &mut self,
        object: LispObject,
        start: LispObject,
        end: LispObject,
        coding_system: LispObject,
        noerror: LispObject,
    ) -> Result<Vec<u8>, Unwind> {
        let multibyte = self.heap.string(object).is_multibyte();
        let mut coding_system = coding_system;
        if coding_system.is_nil() {
            // Decide the coding-system to encode the data with.
            coding_system = if multibyte { Qutf_8 } else { Qraw_text };
        }
        if !self.coding_system_p(coding_system) {
            // Invalid coding system.
            if !noerror.is_nil() {
                coding_system = Qraw_text;
            } else {
                return Err(self.xsignal1(Qcoding_system_error, coding_system));
            }
        }
        let _ = coding_system;
        let encoded: Vec<u8> = if multibyte {
            str_as_unibyte(self.heap.string(object).bytes())
        } else {
            self.heap.string(object).bytes().to_vec()
        };
        let size = encoded.len();
        let (start_char, end_char) = self.validate_subarray(object, start, end, size)?;
        Ok(encoded[start_char..end_char].to_vec())
    }

    /// C: `Fcoding_system_p`, src/coding.c — the systems recognized until
    /// Phase 7 (nil counts, as in C).
    fn coding_system_p(&self, cs: LispObject) -> bool {
        if cs.is_nil() {
            return true;
        }
        if !cs.is_symbol() {
            return false;
        }
        let name = self.heap.string(self.heap.symbol(cs).name).bytes();
        matches!(
            name,
            b"utf-8"
                | b"utf-8-unix"
                | b"utf-8-dos"
                | b"utf-8-mac"
                | b"utf-8-emacs"
                | b"utf-8-emacs-unix"
                | b"prefer-utf-8"
                | b"raw-text"
                | b"raw-text-unix"
                | b"no-conversion"
                | b"binary"
                | b"undecided"
                | b"undecided-unix"
                | b"emacs-internal"
                | b"utf-8-auto"
                | b"us-ascii"
        )
    }

    /// C: `secure_hash`, src/fns.c (the C signature has these seven
    /// parameters).
    #[allow(clippy::too_many_arguments)]
    fn secure_hash(
        &mut self,
        algorithm: LispObject,
        object: LispObject,
        start: LispObject,
        end: LispObject,
        coding_system: LispObject,
        noerror: LispObject,
        binary: LispObject,
    ) -> EvalResult {
        self.check_symbol(algorithm)?;
        if !object.is_string() {
            // C: the tail of extract_data_from_object (buffers arrive
            // with Phase 3; `iv-auto` needs GnuTLS).
            let arg = if object.is_nil() {
                self.heap.make_string("nil")
            } else {
                object
            };
            return Err(self.signal_error("Invalid object argument", arg));
        }
        let input = self.extract_data_from_string(object, start, end, coding_system, noerror)?;
        let digest: Vec<u8> = if algorithm == Qmd5 {
            digest::md5_buffer(&input).to_vec()
        } else if algorithm == Qsha1 {
            digest::sha1_buffer(&input).to_vec()
        } else if algorithm == Qsha224 {
            digest::sha224_buffer(&input).to_vec()
        } else if algorithm == Qsha256 {
            digest::sha256_buffer(&input).to_vec()
        } else if algorithm == Qsha384 {
            digest::sha384_buffer(&input).to_vec()
        } else if algorithm == Qsha512 {
            digest::sha512_buffer(&input).to_vec()
        } else {
            let name =
                String::from_utf8_lossy(self.heap.string(self.heap.symbol(algorithm).name).bytes())
                    .into_owned();
            return Err(self.error_fmt("Invalid algorithm arg: %s", &[&name]));
        };
        if binary.is_nil() {
            Ok(self
                .heap
                .make_unibyte_string(&digest::hexbuf_digest(&digest)))
        } else {
            Ok(self.heap.make_unibyte_string(&digest))
        }
    }
}

fn bool_to_lisp(b: bool) -> LispObject {
    if b { Qt } else { Qnil }
}

crate::defsubr! {
    /// C: `Fstring_distance` — Levenshtein distance.
    S_STRING_DISTANCE = "string-distance", min 2;
    fn f_string_distance(it, string1, string2, bytecompare) -> EvalResult {
        it.check_string(string1)?;
        it.check_string(string2)?;
        let use_byte_compare = !bytecompare.is_nil()
            || (!it.heap.string(string1).is_multibyte() && !it.heap.string(string2).is_multibyte());
        let (s1, s2): (Vec<u32>, Vec<u32>) = if use_byte_compare {
            (
                it.heap
                    .string(string1)
                    .bytes()
                    .iter()
                    .map(|&b| u32::from(b))
                    .collect(),
                it.heap
                    .string(string2)
                    .bytes()
                    .iter()
                    .map(|&b| u32::from(b))
                    .collect(),
            )
        } else {
            (
                string_chars(&it.heap, string1),
                string_chars(&it.heap, string2),
            )
        };
        let (len1, len2) = (s1.len(), s2.len());
        let mut column: Vec<usize> = (0..=len1).collect();
        for x in 1..=len2 {
            column[0] = x;
            let mut lastdiag = x - 1;
            for y in 1..=len1 {
                let olddiag = column[y];
                let cost = usize::from(s1[y - 1] != s2[x - 1]);
                column[y] = (column[y] + 1).min(column[y - 1] + 1).min(lastdiag + cost);
                lastdiag = olddiag;
            }
        }
        Ok(LispObject::from_fixnum(column[len1] as i64))
    }
}

crate::defsubr! {
    /// C: `Fcompare_strings`.
    S_COMPARE_STRINGS = "compare-strings", min 6;
    fn f_compare_strings(it, arg0, arg1, arg2, arg3, arg4, arg5, arg6) -> EvalResult {
        let (str1, start1, end1, str2, start2, end2, ignore_case) =
            (arg0, arg1, arg2, arg3, arg4, arg5, arg6);
        it.check_string(str1)?;
        it.check_string(str2)?;
        let n1 = it.heap.string(str1).nchars();
        let n2 = it.heap.string(str2).nchars();
        // For backward compatibility, silently bring too-large positive end
        // values into range.
        let end1 = match end1.as_fixnum() {
            Some(e) if (n1 as i64) < e => LispObject::from_fixnum(n1 as i64),
            _ => end1,
        };
        let end2 = match end2.as_fixnum() {
            Some(e) if (n2 as i64) < e => LispObject::from_fixnum(n2 as i64),
            _ => end2,
        };
        let (from1, to1) = it.validate_subarray(str1, start1, end1, n1)?;
        let (from2, to2) = it.validate_subarray(str2, start2, end2, n2)?;
        let c1s = string_chars_as_multibyte(&it.heap, str1);
        let c2s = string_chars_as_multibyte(&it.heap, str2);
        let (mut i1, mut i2) = (from1, from2);
        while i1 < to1 && i2 < to2 {
            // When we find a mismatch, we must compare the characters, not
            // just the bytes.
            let mut c1 = c1s[i1];
            let mut c2 = c2s[i2];
            i1 += 1;
            i2 += 1;
            if c1 == c2 {
                continue;
            }
            if !ignore_case.is_nil() {
                c1 = upcase_char(c1);
                c2 = upcase_char(c2);
            }
            if c1 == c2 {
                continue;
            }
            // Note that I1 has already been incremented past the character
            // that we are comparing; hence we don't add or subtract 1 here.
            let n = (i1 - from1) as i64;
            return Ok(LispObject::from_fixnum(if c1 < c2 { -n } else { n }));
        }
        if i1 < to1 {
            return Ok(LispObject::from_fixnum((i1 - from1) as i64 + 1));
        }
        if i2 < to2 {
            return Ok(LispObject::from_fixnum(-((i1 - from1) as i64) - 1));
        }
        Ok(Qt)
    }
}

/// Symbols stand for their names. C: the `SYMBOLP → SYMBOL_NAME` prologue.
fn string_or_symbol_name(it: &mut Interp, x: LispObject) -> Result<LispObject, Unwind> {
    let s = if x.is_symbol() {
        it.heap.symbol(x).name
    } else {
        x
    };
    it.check_string(s)?;
    Ok(s)
}

crate::defsubr! {
    /// C: `Fstring_version_lessp`.
    S_STRING_VERSION_LESSP = "string-version-lessp", min 2;
    fn f_string_version_lessp(it, string1, string2) -> EvalResult {
        let s1 = string_or_symbol_name(it, string1)?;
        let s2 = string_or_symbol_name(it, string2)?;
        let cmp = filenvercmp(it.heap.string(s1).bytes(), it.heap.string(s2).bytes());
        Ok(bool_to_lisp(cmp < 0))
    }
}

crate::defsubr! {
    /// C: `Fstring_collate_lessp` as built without `__STDC_ISO_10646__`
    /// (Darwin's libc does not define it, so this is the configuration of
    /// the reference Emacs on this platform): `string-lessp`, with LOCALE and
    /// IGNORE-CASE ignored. On glibc Emacs would call `str_collate`
    /// (`wcscoll`) instead; that variant is not ported.
    S_STRING_COLLATE_LESSP = "string-collate-lessp", min 2;
    fn f_string_collate_lessp(it, s1, s2, _locale, _ignore_case) -> EvalResult {
        it.string_lessp(s1, s2)
    }
}

crate::defsubr! {
    /// C: `Fstring_collate_equalp` in the same configuration: `string-equal`.
    S_STRING_COLLATE_EQUALP = "string-collate-equalp", min 2;
    fn f_string_collate_equalp(it, s1, s2, _locale, _ignore_case) -> EvalResult {
        it.string_equal(s1, s2)
    }
}

crate::defsubr! {
    /// C: `Fstring_make_multibyte`.
    S_STRING_MAKE_MULTIBYTE = "string-make-multibyte", min 1;
    fn f_string_make_multibyte(it, string) -> EvalResult {
        it.check_string(string)?;
        let s = it.heap.string(string);
        if s.is_multibyte() {
            return Ok(string);
        }
        let bytes = s.bytes().to_vec();
        let nchars = bytes.len();
        if count_size_as_multibyte(&bytes) == nchars {
            return Ok(string);
        }
        let out = str_to_multibyte(&bytes);
        Ok(it.heap.make_multibyte_string(out, nchars))
    }
}

crate::defsubr! {
    /// C: `Fstring_make_unibyte`.
    S_STRING_MAKE_UNIBYTE = "string-make-unibyte", min 1;
    fn f_string_make_unibyte(it, string) -> EvalResult {
        it.check_string(string)?;
        Ok(it.string_make_unibyte(string))
    }
}

crate::defsubr! {
    /// C: `Fstring_as_unibyte`.
    S_STRING_AS_UNIBYTE = "string-as-unibyte", min 1;
    fn f_string_as_unibyte(it, string) -> EvalResult {
        it.check_string(string)?;
        if it.heap.string(string).is_multibyte() {
            let bytes = str_as_unibyte(it.heap.string(string).bytes());
            return Ok(it.heap.make_unibyte_string(&bytes));
        }
        Ok(string)
    }
}

crate::defsubr! {
    /// C: `Fstring_as_multibyte`.
    S_STRING_AS_MULTIBYTE = "string-as-multibyte", min 1;
    fn f_string_as_multibyte(it, string) -> EvalResult {
        it.check_string(string)?;
        if !it.heap.string(string).is_multibyte() {
            let bytes = it.heap.string(string).bytes().to_vec();
            let (nchars, nbytes) = parse_str_as_multibyte(&bytes);
            let (out, chars) = if nbytes != bytes.len() {
                str_as_multibyte(&bytes)
            } else {
                (bytes, nchars)
            };
            debug_assert_eq!(chars, nchars);
            return Ok(it.heap.make_multibyte_string(out, nchars));
        }
        Ok(string)
    }
}

crate::defsubr! {
    /// C: `Fstring_to_multibyte`.
    S_STRING_TO_MULTIBYTE = "string-to-multibyte", min 1;
    fn f_string_to_multibyte(it, string) -> EvalResult {
        it.check_string(string)?;
        Ok(it.string_to_multibyte(string))
    }
}

crate::defsubr! {
    /// C: `Fstring_to_unibyte`.
    S_STRING_TO_UNIBYTE = "string-to-unibyte", min 1;
    fn f_string_to_unibyte(it, string) -> EvalResult {
        it.check_string(string)?;
        if !it.heap.string(string).is_multibyte() {
            return Ok(string);
        }
        let src = it.heap.string(string).bytes().to_vec();
        let mut out = Vec::with_capacity(it.heap.string(string).nchars());
        let mut i = 0;
        let mut idx = 0usize;
        while i < src.len() {
            let b = src[i];
            if b <= 0x7f {
                out.push(b);
                i += 1;
            } else if char_byte8_head_p(b) {
                out.push(0x80 | ((b & 1) << 6) | (src[i + 1] & 0x3f));
                i += 2;
            } else {
                let msg = format!("Cannot convert character at index {idx} to unibyte");
                return Err(it.error(&msg));
            }
            idx += 1;
        }
        Ok(it.heap.make_unibyte_string(&out))
    }
}

crate::defsubr! {
    /// C: `Fclear_string` — zero the contents; the string becomes unibyte
    /// with one character per byte. For an empty multibyte string C's
    /// `STRING_SET_UNIBYTE` substitutes the shared empty unibyte string for
    /// its local variable instead of touching the object, so the object
    /// stays multibyte — reproduced.
    S_CLEAR_STRING = "clear-string", min 1;
    fn f_clear_string(it, string) -> EvalResult {
        it.check_string(string)?;
        let len = it.heap.string(string).nbytes();
        if len != 0 {
            it.heap
                .string_set_contents(string, vec![0u8; len], len, false);
        }
        Ok(Qnil)
    }
}

crate::defsubr! {
    /// C: `Fvaluelt`.
    S_VALUELT = "value<", min 2;
    fn f_valuelt(it, arg0, b) -> EvalResult {
        let maxdepth = 200; // FIXME (C): arbitrary value
        Ok(bool_to_lisp(it.value_cmp(arg0, b, maxdepth)? < 0))
    }
}

crate::defsubr! {
    /// C: `Fwidget_put`.
    S_WIDGET_PUT = "widget-put", min 3;
    fn f_widget_put(it, widget, property, value) -> EvalResult {
        it.check_cons(widget)?;
        let plist = it.heap.cdr(widget);
        let new = it.plist_put(plist, property, value)?;
        it.heap.set_cdr(widget, new);
        Ok(value)
    }
}

crate::defsubr! {
    /// C: `Fwidget_get`.
    S_WIDGET_GET = "widget-get", min 2;
    fn f_widget_get(it, widget, property) -> EvalResult {
        let mut widget = widget;
        loop {
            if widget.is_nil() {
                return Ok(Qnil);
            }
            it.check_cons(widget)?;
            let plist = it.heap.cdr(widget);
            let tmp = it.plist_member(plist, property)?;
            if tmp.is_cons() {
                let tmp = it.heap.cdr(tmp);
                return it.fcar(tmp);
            }
            let tmp = it.heap.car(widget);
            if tmp.is_nil() {
                return Ok(Qnil);
            }
            widget = it.fget(tmp, Qwidget_type)?;
        }
    }
}

crate::defsubr! {
    /// C: `Fwidget_apply`.
    S_WIDGET_APPLY = "widget-apply", min 2;
    fn f_widget_apply(it, &rest a) -> EvalResult {
        let (widget, property) = (a[0], a[1]);
        let propval = f_widget_get(it, &[widget, property])?;
        let mut args = vec![propval, widget];
        args.extend_from_slice(&a[2..]);
        it.funcall(&args)
    }
}

/// C: `base64_value_to_char`.
const BASE64_VALUE_TO_CHAR: [&[u8; 64]; 2] = [
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
];

/// C: `base64_char_to_value` — -1 ignorable, 0 invalid, else 1 + value.
fn base64_char_to_value(base64url: bool, c: u8) -> i8 {
    match c {
        b'\t' | b'\n' | 0x0c | b'\r' | b' ' => -1,
        b'A'..=b'Z' => (c - b'A') as i8 + 1,
        b'a'..=b'z' => (c - b'a') as i8 + 27,
        b'0'..=b'9' => (c - b'0') as i8 + 53,
        b'+' if !base64url => 63,
        b'/' if !base64url => 64,
        b'-' if base64url => 63,
        b'_' if base64url => 64,
        _ => 0,
    }
}

/// C: `base64_encode_1` — `None` when a non-byte multibyte character is
/// found (C returns -1).
fn base64_encode_1(
    from: &[u8],
    line_break: bool,
    pad: bool,
    base64url: bool,
    multibyte: bool,
) -> Option<Vec<u8>> {
    let table = BASE64_VALUE_TO_CHAR[usize::from(base64url)];
    let mut e = Vec::with_capacity(from.len() + from.len() / 3 + 8);
    let mut counter = 0;
    let mut i = 0;
    let length = from.len();
    // Fetch the next byte of data; a multibyte text yields raw bytes for
    // byte8 characters and fails on any other non-ASCII character.
    let next = |i: &mut usize| -> Option<u32> {
        if multibyte {
            let (mut c, bytes) = string_char_and_length(&from[*i..]);
            if char_byte8_p(c) {
                c = u32::from(char_to_byte8(c));
            } else if c >= 128 {
                return None;
            }
            *i += bytes;
            Some(c)
        } else {
            let c = u32::from(from[*i]);
            *i += 1;
            Some(c)
        }
    };
    while i < length {
        let c = next(&mut i)?;
        // Wrap line every 76 characters.
        if line_break {
            if counter < MIME_LINE_LENGTH / 4 {
                counter += 1;
            } else {
                e.push(b'\n');
                counter = 1;
            }
        }
        // Process first byte of a triplet.
        e.push(table[(0x3f & (c >> 2)) as usize]);
        let mut value = (0x03 & c) << 4;
        // Process second byte of a triplet.
        if i == length {
            e.push(table[value as usize]);
            if pad {
                e.push(b'=');
                e.push(b'=');
            }
            break;
        }
        let c = next(&mut i)?;
        e.push(table[(value | (0x0f & (c >> 4))) as usize]);
        value = (0x0f & c) << 2;
        // Process third byte of a triplet.
        if i == length {
            e.push(table[value as usize]);
            if pad {
                e.push(b'=');
            }
            break;
        }
        let c = next(&mut i)?;
        e.push(table[(value | (0x03 & (c >> 6))) as usize]);
        e.push(table[(0x3f & c) as usize]);
    }
    Some(e)
}

/// C: `base64_encode_string_1`.
fn base64_encode_string_1(
    it: &mut Interp,
    string: LispObject,
    line_break: bool,
    pad: bool,
    base64url: bool,
) -> EvalResult {
    it.check_string(string)?;
    let s = it.heap.string(string);
    let encoded = base64_encode_1(s.bytes(), line_break, pad, base64url, s.is_multibyte());
    match encoded {
        Some(bytes) => Ok(it.heap.make_unibyte_string(&bytes)),
        // The encoding wasn't possible.
        None => Err(it.error("Multibyte character in data for base64 encoding")),
    }
}

crate::defsubr! {
    /// C: `Fbase64_encode_string`.
    S_BASE64_ENCODE_STRING = "base64-encode-string", min 1;
    fn f_base64_encode_string(it, string, no_line_break) -> EvalResult {
        base64_encode_string_1(it, string, no_line_break.is_nil(), true, false)
    }
}

crate::defsubr! {
    /// C: `Fbase64url_encode_string`.
    S_BASE64URL_ENCODE_STRING = "base64url-encode-string", min 1;
    fn f_base64url_encode_string(it, string, no_pad) -> EvalResult {
        base64_encode_string_1(it, string, false, no_pad.is_nil(), true)
    }
}

/// C: `base64_decode_1` — `None` on invalid data (C returns -1). For a
/// unibyte result MULTIBYTE is false; the bytes are then raw.
fn base64_decode_1(
    from: &[u8],
    base64url: bool,
    multibyte: bool,
    ignore_invalid: bool,
) -> Option<(Vec<u8>, usize)> {
    let mut e: Vec<u8> = Vec::with_capacity(from.len());
    let mut nchars = 0usize;
    let mut f = 0usize;
    let flim = from.len();
    let emit = |e: &mut Vec<u8>, c: u8| {
        if multibyte && c & 0x80 != 0 {
            char_string(byte8_to_char(c), e);
        } else {
            e.push(c);
        }
    };
    loop {
        // Process first byte of a quadruplet.
        let mut v1: i8;
        let mut c: u8;
        loop {
            if f == flim {
                return Some((e, nchars));
            }
            c = from[f];
            f += 1;
            v1 = base64_char_to_value(base64url, c);
            if !(v1 < 0 || (v1 == 0 && ignore_invalid)) {
                break;
            }
        }
        if v1 == 0 {
            return None;
        }
        let mut value: u32 = ((v1 - 1) as u32) << 18;
        // Process second byte of a quadruplet.
        loop {
            if f == flim {
                return None;
            }
            c = from[f];
            f += 1;
            v1 = base64_char_to_value(base64url, c);
            if !(v1 < 0 || (v1 == 0 && ignore_invalid)) {
                break;
            }
        }
        if v1 == 0 {
            return None;
        }
        value += ((v1 - 1) as u32) << 12;
        emit(&mut e, ((value >> 16) & 0xff) as u8);
        nchars += 1;
        // Process third byte of a quadruplet.
        loop {
            if f == flim {
                if !base64url && !ignore_invalid {
                    return None;
                }
                return Some((e, nchars));
            }
            c = from[f];
            f += 1;
            v1 = base64_char_to_value(base64url, c);
            if !(v1 < 0 || (v1 == 0 && ignore_invalid)) {
                break;
            }
        }
        if c == b'=' {
            loop {
                if f == flim {
                    return None;
                }
                c = from[f];
                f += 1;
                if base64_char_to_value(base64url, c) >= 0 {
                    break;
                }
            }
            if c != b'=' {
                return None;
            }
            continue;
        }
        if v1 == 0 {
            return None;
        }
        value += ((v1 - 1) as u32) << 6;
        emit(&mut e, ((value >> 8) & 0xff) as u8);
        nchars += 1;
        // Process fourth byte of a quadruplet.
        loop {
            if f == flim {
                if !base64url && !ignore_invalid {
                    return None;
                }
                return Some((e, nchars));
            }
            c = from[f];
            f += 1;
            v1 = base64_char_to_value(base64url, c);
            if !(v1 < 0 || (v1 == 0 && ignore_invalid)) {
                break;
            }
        }
        if c == b'=' {
            continue;
        }
        if v1 == 0 {
            return None;
        }
        value += (v1 - 1) as u32;
        emit(&mut e, (value & 0xff) as u8);
        nchars += 1;
    }
}

crate::defsubr! {
    /// C: `Fbase64_decode_string`.
    S_BASE64_DECODE_STRING = "base64-decode-string", min 1;
    fn f_base64_decode_string(it, string, base64url, ignore_invalid) -> EvalResult {
        it.check_string(string)?;
        let decoded = base64_decode_1(
            it.heap.string(string).bytes(),
            !base64url.is_nil(),
            false,
            !ignore_invalid.is_nil(),
        );
        match decoded {
            // The decoded result should be unibyte.
            Some((bytes, _)) => Ok(it.heap.make_unibyte_string(&bytes)),
            None => Err(it.error("Invalid base64 data")),
        }
    }
}

crate::defsubr! {
    /// C: `Fsecure_hash_algorithms`.
    S_SECURE_HASH_ALGORITHMS = "secure-hash-algorithms", min 0;
    fn f_secure_hash_algorithms(it) -> EvalResult {
        Ok(it
            .heap
            .list(&[Qmd5, Qsha1, Qsha224, Qsha256, Qsha384, Qsha512]))
    }
}

crate::defsubr! {
    /// C: `Fmd5`.
    S_MD5 = "md5", min 1;
    fn f_md5(it, object, start, end, coding_system, noerror) -> EvalResult {
        it.secure_hash(Qmd5, object, start, end, coding_system, noerror, Qnil)
    }
}

crate::defsubr! {
    /// C: `Fsecure_hash`.
    S_SECURE_HASH = "secure-hash", min 2;
    fn f_secure_hash(it, algorithm, object, start, end, binary) -> EvalResult {
        it.secure_hash(algorithm, object, start, end, Qnil, Qnil, binary)
    }
}

/// Byte offset of the first occurrence of NEEDLE in HAYSTACK (C: `memmem`).
fn memmem(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

crate::defsubr! {
    /// C: `Fstring_search`.
    S_STRING_SEARCH = "string-search", min 2;
    fn f_string_search(it, needle, haystack, start_pos) -> EvalResult {
        it.check_string(needle)?;
        it.check_string(haystack)?;
        let hay_chars = it.heap.string(haystack).nchars();
        let mut start = 0usize;
        let mut start_byte = 0usize;
        if !start_pos.is_nil() {
            let s = it.check_fixnum(start_pos)?;
            if s < 0 || s > hay_chars as i64 {
                return Err(it.xsignal1(Qargs_out_of_range, start_pos));
            }
            start = s as usize;
            start_byte = it.string_char_to_byte(haystack, start);
        }
        // If NEEDLE is longer than (the remaining length of) haystack, then
        // we can't have a match, and return early.
        if it.heap.string(needle).nchars() > hay_chars - start {
            return Ok(Qnil);
        }
        let hay_mb = it.heap.string(haystack).is_multibyte();
        let hay_ascii = it.heap.string(haystack).nchars() == it.heap.string(haystack).nbytes();
        let needle_mb = it.heap.string(needle).is_multibyte();
        let needle_ascii_len = it.heap.string(needle).nchars() == it.heap.string(needle).nbytes();
        let haybytes = it.heap.string(haystack).bytes()[start_byte..].to_vec();
        // We can do a direct byte-string search if both strings have the
        // same multibyteness, or if the needle consists of ASCII characters
        // only.
        let res: Option<usize> = if hay_mb {
            if needle_mb || hay_ascii || string_ascii_p(&it.heap, needle) {
                if needle_mb && hay_ascii && !needle_ascii_len {
                    // Multibyte non-ASCII needle, multibyte ASCII haystack:
                    // impossible.
                    return Ok(Qnil);
                }
                memmem(&haybytes, it.heap.string(needle).bytes())
            } else {
                // unibyte non-ASCII needle
                let multi_needle = it.string_to_multibyte(needle);
                memmem(&haybytes, it.heap.string(multi_needle).bytes())
            }
        } else if !needle_mb || needle_ascii_len {
            memmem(&haybytes, it.heap.string(needle).bytes())
        } else {
            // unibyte haystack, multibyte non-ASCII needle: the only
            // possible way we can find it is if it contains "raw bytes" (and
            // no other non-ASCII chars.)
            let nb = it.heap.string(needle).bytes().to_vec();
            let mut i = 0;
            while i < nb.len() {
                let c = nb[i];
                if char_byte8_head_p(c) {
                    i += 1; // Skip raw byte.
                } else if !c.is_ascii() {
                    return Ok(Qnil); // Found a char that can't be in the haystack.
                }
                i += 1;
            }
            // "Raw bytes" (aka eighth-bit) are represented differently in
            // multibyte and unibyte strings.
            let uni_needle = f_string_to_unibyte(it, &[needle])?;
            memmem(&haybytes, it.heap.string(uni_needle).bytes())
        };
        match res {
            None => Ok(Qnil),
            Some(off) => {
                let pos = string_byte_to_char(&it.heap, haystack, start_byte + off);
                Ok(LispObject::from_fixnum(pos as i64))
            }
        }
    }
}

crate::defsubr! {
    /// C: `Fobject_intervals` for strings (buffers arrive with Phase 3): a
    /// list of `(BEG END PLIST)` per interval, including the default
    /// (nil-plist) intervals between propertied stretches, as `traverse_intervals`
    /// visits them; nil for a string that never had properties.
    S_OBJECT_INTERVALS = "object-intervals", min 1;
    fn f_object_intervals(it, object) -> EvalResult {
        if !object.is_string() {
            return Err(it.wrong_type_argument(Qbuffer_or_string_p, object));
        }
        let props = it.heap.string(object).intervals().to_vec();
        if props.is_empty() {
            return Ok(Qnil);
        }
        let len = it.heap.string(object).nchars();
        let mut items = Vec::new();
        let mut pos = 0usize;
        let mut push = |it: &mut Interp, b: usize, e: usize, p: LispObject| {
            let entry = it.heap.list(&[
                LispObject::from_fixnum(b as i64),
                LispObject::from_fixnum(e as i64),
                p,
            ]);
            items.push(entry);
        };
        for &(b, e, p) in &props {
            if pos < b {
                push(it, pos, b, Qnil);
            }
            push(it, b, e, p);
            pos = e;
        }
        if pos < len {
            push(it, pos, len, Qnil);
        }
        Ok(it.heap.list(&items))
    }
}

crate::defsubr! {
    /// C: `Funibyte_char_to_multibyte`, src/character.c.
    S_UNIBYTE_CHAR_TO_MULTIBYTE = "unibyte-char-to-multibyte", min 1;
    fn f_unibyte_char_to_multibyte(it, ch) -> EvalResult {
        let c = it.check_character(ch)?;
        if c >= 0x100 {
            let msg = format!("Not a unibyte character: {c}");
            return Err(it.error(&msg));
        }
        Ok(LispObject::from_fixnum(i64::from(make_char_multibyte(c))))
    }
}

crate::defsubr! {
    /// C: `Fmultibyte_char_to_unibyte`, src/character.c.
    S_MULTIBYTE_CHAR_TO_UNIBYTE = "multibyte-char-to-unibyte", min 1;
    fn f_multibyte_char_to_unibyte(it, ch) -> EvalResult {
        let cm = it.check_character(ch)?;
        if cm < 256 {
            // Can't distinguish a byte read from a unibyte buffer from a
            // latin1 char, so let's let it slide.
            return Ok(ch);
        }
        Ok(LispObject::from_fixnum(i64::from(char_to_byte_safe(cm))))
    }
}

crate::defsubr! {
    /// C: `Fchar_resolve_modifiers`, src/character.c.
    S_CHAR_RESOLVE_MODIFIERS = "char-resolve-modifiers", min 1;
    fn f_char_resolve_modifiers(it, character) -> EvalResult {
        let c = it.check_fixnum(character)?;
        Ok(LispObject::from_fixnum(char_resolve_modifier_mask(c)))
    }
}

/// C: the string part of `syms_of_fns` + `syms_of_character`.
pub fn syms_of_strfns(it: &mut Interp) {
    it.register_subrs(&[
        S_STRING_DISTANCE,
        S_COMPARE_STRINGS,
        S_STRING_VERSION_LESSP,
        S_STRING_COLLATE_LESSP,
        S_STRING_COLLATE_EQUALP,
        S_STRING_MAKE_MULTIBYTE,
        S_STRING_MAKE_UNIBYTE,
        S_STRING_AS_UNIBYTE,
        S_STRING_AS_MULTIBYTE,
        S_STRING_TO_MULTIBYTE,
        S_STRING_TO_UNIBYTE,
        S_CLEAR_STRING,
        S_VALUELT,
        S_WIDGET_PUT,
        S_WIDGET_GET,
        S_WIDGET_APPLY,
        S_BASE64_ENCODE_STRING,
        S_BASE64URL_ENCODE_STRING,
        S_BASE64_DECODE_STRING,
        S_SECURE_HASH_ALGORITHMS,
        S_MD5,
        S_SECURE_HASH,
        S_STRING_SEARCH,
        S_OBJECT_INTERVALS,
        S_UNIBYTE_CHAR_TO_MULTIBYTE,
        S_MULTIBYTE_CHAR_TO_UNIBYTE,
        S_CHAR_RESOLVE_MODIFIERS,
    ]);
}
