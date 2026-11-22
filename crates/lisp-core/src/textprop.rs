//! C: src/textprop.c, the string subset `format` and `propertize` need —
//! `add_text_properties_1` (with `add_properties`,
//! `interval_has_all_properties`, the interval splitting of
//! `split_interval_left/right`), `text_property_list`, `validate_plist`
//! — over the interval stand-in of `LispString::props` (sorted,
//! non-overlapping stretches with non-nil plists; the gaps are C's
//! default intervals).

use crate::heap::Heap;
use crate::object::LispObject;
use crate::symbol::Qnil;

/// The signals of the string text-property operations.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextPropError {
    /// C: `error ("Odd length text property list")`.
    OddLength,
    /// C: `args_out_of_range (begin, end)`.
    ArgsOutOfRange(LispObject, LispObject),
}

/// One interval of the full partition of a string.
type Interval = (usize, usize, LispObject);

impl Heap {
    /// C: `validate_plist`. A non-list is wrapped as `(LIST nil)`; a
    /// dotted tail after an even run is accepted (the C only counts
    /// pairs).
    pub fn validate_plist(&mut self, list: LispObject) -> Result<LispObject, TextPropError> {
        if list.is_nil() {
            return Ok(Qnil);
        }
        if list.is_cons() {
            let mut tail = list;
            loop {
                tail = self.cdr(tail);
                if !tail.is_cons() {
                    return Err(TextPropError::OddLength);
                }
                tail = self.cdr(tail);
                if !tail.is_cons() {
                    break;
                }
            }
            return Ok(list);
        }
        let tail = self.cons(Qnil, Qnil);
        Ok(self.cons(list, tail))
    }

    /// The string's intervals as C's full tree would present them: a
    /// partition of `[0, nchars)` where the stretches without properties
    /// carry a nil plist. Empty for a string that never had properties
    /// (C: `string_intervals == NULL`).
    pub fn full_intervals(&self, string: LispObject) -> Vec<Interval> {
        let s = self.string(string);
        let props = s.intervals();
        if props.is_empty() {
            return Vec::new();
        }
        let len = s.nchars();
        let mut out = Vec::with_capacity(props.len() * 2 + 1);
        let mut pos = 0;
        for &(b, e, p) in props {
            if pos < b {
                out.push((pos, b, Qnil));
            }
            out.push((b, e, p));
            pos = e;
        }
        if pos < len {
            out.push((pos, len, Qnil));
        }
        out
    }

    /// Store a partition back, dropping the default (nil-plist) stretches.
    fn store_intervals(&mut self, string: LispObject, intervals: Vec<Interval>) {
        let s = self.strings.get_mut(string.string_idx().0);
        s.props = intervals
            .into_iter()
            .filter(|&(_, _, p)| !p.is_nil())
            .collect();
    }

    /// The pairs of a validated plist.
    fn plist_pairs(&self, plist: LispObject) -> Vec<(LispObject, LispObject)> {
        let mut pairs = Vec::new();
        let mut tail = plist;
        while tail.is_cons() {
            let sym = self.car(tail);
            let rest = self.cdr(tail);
            let val = if rest.is_cons() { self.car(rest) } else { Qnil };
            pairs.push((sym, val));
            tail = if rest.is_cons() { self.cdr(rest) } else { Qnil };
        }
        pairs
    }

    /// C: `interval_has_all_properties` — every property of PLIST is in
    /// IPLIST with an `eq` value.
    fn interval_has_all_properties(&self, plist: LispObject, iplist: LispObject) -> bool {
        let have = self.plist_pairs(iplist);
        for (sym1, val1) in self.plist_pairs(plist) {
            match have.iter().find(|(s, _)| *s == sym1) {
                Some((_, v)) => {
                    if *v != val1 {
                        return false;
                    }
                }
                None => return false,
            }
        }
        true
    }

    /// C: `add_properties` with `TEXT_PROPERTY_REPLACE` — an existing
    /// property's value is replaced in place, a new property is prepended.
    /// Returns the interval's new plist and whether anything changed. (C
    /// mutates the interval's own copy of the plist; a fresh list is the
    /// same thing observably.)
    fn add_properties(&mut self, plist: LispObject, iplist: LispObject) -> (LispObject, bool) {
        let mut have = self.plist_pairs(iplist);
        let mut changed = false;
        for (sym1, val1) in self.plist_pairs(plist) {
            match have.iter_mut().find(|(s, _)| *s == sym1) {
                Some(entry) => {
                    if entry.1 != val1 {
                        entry.1 = val1;
                        changed = true;
                    }
                }
                None => {
                    have.insert(0, (sym1, val1));
                    changed = true;
                }
            }
        }
        if !changed {
            return (iplist, false);
        }
        let mut list = Qnil;
        for &(s, v) in have.iter().rev() {
            list = self.cons(v, list);
            list = self.cons(s, list);
        }
        (list, true)
    }

    /// C: `add_text_properties_1` for a string, `TEXT_PROPERTY_REPLACE`.
    /// Returns whether the string was modified (C: `Qt`/`Qnil`).
    pub fn add_text_properties(
        &mut self,
        string: LispObject,
        start: LispObject,
        end: LispObject,
        properties: LispObject,
    ) -> Result<bool, TextPropError> {
        let properties = self.validate_plist(properties)?;
        if properties.is_nil() {
            return Ok(false);
        }
        // C: validate_interval_range (hard).
        let (begin0, end0) = (start, end);
        let (Some(mut s), Some(mut e)) = (start.as_fixnum(), end.as_fixnum()) else {
            return Err(TextPropError::ArgsOutOfRange(begin0, end0));
        };
        if s == e {
            return Ok(false);
        }
        if s > e {
            std::mem::swap(&mut s, &mut e);
        }
        let len = self.string(string).nchars() as i64;
        if !(0 <= s && s <= e && e <= len) {
            return Err(TextPropError::ArgsOutOfRange(begin0, end0));
        }
        if len == 0 {
            return Ok(false);
        }
        let (s, e) = (s as usize, e as usize);
        let mut ivs = self.full_intervals(string);
        if ivs.is_empty() {
            // C: create_root_interval.
            ivs.push((0, len as usize, Qnil));
        }
        let mut k = ivs
            .iter()
            .position(|&(b, en, _)| b <= s && s < en)
            .expect("in range");
        let mut remaining = e - s;
        let mut modified = false;

        // If this interval already has the properties, we can skip it.
        if self.interval_has_all_properties(properties, ivs[k].2) {
            let mut got = ivs[k].1 - s;
            loop {
                if got >= remaining {
                    return Ok(false);
                }
                remaining -= got;
                k += 1;
                got = ivs[k].1 - ivs[k].0;
                if !self.interval_has_all_properties(properties, ivs[k].2) {
                    break;
                }
            }
        } else if ivs[k].0 != s {
            // If we're not starting on an interval boundary, we have to
            // split this interval. (C: split_interval_right + copy_properties.)
            let (b, en, p) = ivs[k];
            ivs[k] = (b, s, p);
            ivs.insert(k + 1, (s, en, p));
            k += 1;
        }

        // We are at the beginning of interval K, with REMAINING chars to scan.
        loop {
            let (b, en, p) = ivs[k];
            let ilen = en - b;
            if ilen >= remaining {
                if self.interval_has_all_properties(properties, p) {
                    self.store_intervals(string, ivs);
                    return Ok(modified);
                }
                if ilen == remaining {
                    let (np, _) = self.add_properties(properties, p);
                    ivs[k].2 = np;
                    self.store_intervals(string, ivs);
                    return Ok(true);
                }
                // K doesn't have the properties, and goes past the change
                // limit. (C: split_interval_left + copy_properties.)
                ivs[k] = (b, b + remaining, p);
                ivs.insert(k + 1, (b + remaining, en, p));
                let (np, _) = self.add_properties(properties, p);
                ivs[k].2 = np;
                self.store_intervals(string, ivs);
                return Ok(true);
            }
            remaining -= ilen;
            let (np, changed) = self.add_properties(properties, p);
            ivs[k].2 = np;
            modified |= changed;
            k += 1;
        }
    }

    /// C: `text_property_list (object, start, end, Qnil)` for a string:
    /// `(BEG END PLIST)` triples, clipped to the range, for every
    /// interval with a non-nil plist, in increasing order (C conses them
    /// in reverse and callers `Fnreverse`).
    pub fn text_property_list(
        &self,
        string: LispObject,
        start: usize,
        end: usize,
    ) -> Vec<Interval> {
        let mut result = Vec::new();
        for (b, en, p) in self.full_intervals(string) {
            if en <= start || b >= end {
                continue;
            }
            if !p.is_nil() {
                result.push((b.max(start), en.min(end), p));
            }
        }
        result
    }
}
