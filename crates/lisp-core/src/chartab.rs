//! C: char-tables — `struct Lisp_Char_Table` / `struct Lisp_Sub_Char_Table`
//! (src/lisp.h) and the data operations of src/chartab.c.
//!
//! A char-table maps every character `0..=MAX_CHAR` to a Lisp value with
//! a four-level trie. The top table has 64 slots each covering 65536
//! characters; sub-char-tables of depth 1, 2 and 3 have 16, 32 and 128
//! slots covering 4096, 128 and 1 characters each. A slot holds either a
//! value for its whole block or a deeper sub-char-table. The `ascii`
//! slot caches the depth-3 sub-char-table for characters 0..127 (or the
//! value shared by all of them).
//!
//! The lookups and updates that never call Lisp (`char_table_ref`,
//! `char_table_set`, the range variants, copying, uniprop
//! decompression) live here as [`Heap`] methods; `map-char-table`,
//! `optimize-char-table` and the primitives are in the evaluator's
//! `chartab` module.

use crate::character::{MAX_CHAR, string_char_and_length};
use crate::heap::Heap;
use crate::object::{LispObject, VectorIdx};
use crate::symbol::{Qchar_code_property_table, Qnil};
use crate::vector::Vectorlike;

/// C: `enum CHARTAB_SIZE_BITS` — log2 of the slot count per level.
pub const CHARTAB_SIZE_BITS: [u32; 4] = [6, 4, 5, 7];

/// C: `chartab_size` — number of elements in a level-N table.
pub const CHARTAB_SIZE: [usize; 4] = [
    1 << CHARTAB_SIZE_BITS[0],
    1 << CHARTAB_SIZE_BITS[1],
    1 << CHARTAB_SIZE_BITS[2],
    1 << CHARTAB_SIZE_BITS[3],
];

/// C: `chartab_bits` — log2 of the characters one element of a level-N
/// table covers.
pub const CHARTAB_BITS: [u32; 4] = [
    CHARTAB_SIZE_BITS[1] + CHARTAB_SIZE_BITS[2] + CHARTAB_SIZE_BITS[3],
    CHARTAB_SIZE_BITS[2] + CHARTAB_SIZE_BITS[3],
    CHARTAB_SIZE_BITS[3],
    0,
];

/// C: `chartab_chars` — characters covered by one element of a level-N
/// table.
pub const CHARTAB_CHARS: [u32; 4] = [
    1 << CHARTAB_BITS[0],
    1 << CHARTAB_BITS[1],
    1 << CHARTAB_BITS[2],
    1 << CHARTAB_BITS[3],
];

/// C: `CHAR_TABLE_STANDARD_SLOTS` — defalt, parent, purpose, ascii and
/// the 64 top-level contents; the extra slots follow.
pub const CHAR_TABLE_STANDARD_SLOTS: usize = 4 + CHARTAB_SIZE[0];

/// C: `SUB_CHAR_TABLE_OFFSET` — index of the first Lisp slot when a
/// sub-char-table is viewed as a `struct Lisp_Vector`; slot 0 holds the
/// C `depth` and `min_char` ints.
pub const SUB_CHAR_TABLE_OFFSET: usize = 1;

/// C: `CHARTAB_IDX`.
#[inline]
pub fn chartab_idx(c: u32, depth: usize, min_char: u32) -> usize {
    ((c - min_char) >> CHARTAB_BITS[depth]) as usize
}

/// C: `struct Lisp_Char_Table`.
#[derive(Clone, Debug)]
pub struct CharTable {
    /// C: `defalt` — used whenever the value for a character is nil.
    pub defalt: LispObject,
    /// C: `parent` — another char-table to inherit from when the value
    /// (and `defalt`) is nil; nil for none.
    pub parent: LispObject,
    /// C: `purpose` — a symbol saying what the table is for.
    pub purpose: LispObject,
    /// C: `ascii` — the bottom sub-char-table for 0..127, or the value
    /// shared by all ASCII characters.
    pub ascii: LispObject,
    /// C: `contents[1 << CHARTAB_SIZE_BITS_0]`.
    pub contents: Vec<LispObject>,
    /// C: `extras[]` — the `char-table-extra-slots` of the purpose.
    pub extras: Vec<LispObject>,
}

impl CharTable {
    /// C: `PVSIZE` — the slot count when viewed as a vector.
    pub fn nslots(&self) -> usize {
        CHAR_TABLE_STANDARD_SLOTS + self.extras.len()
    }

    /// C: `AREF (table, i)` on the `struct Lisp_Vector` view: defalt,
    /// parent, purpose, ascii, the contents, then the extras.
    pub fn slot(&self, i: usize) -> LispObject {
        match i {
            0 => self.defalt,
            1 => self.parent,
            2 => self.purpose,
            3 => self.ascii,
            _ if i < CHAR_TABLE_STANDARD_SLOTS => self.contents[i - 4],
            _ => self.extras[i - CHAR_TABLE_STANDARD_SLOTS],
        }
    }

    /// C: `ASET (table, i, v)` on the vector view.
    pub fn set_slot(&mut self, i: usize, v: LispObject) {
        match i {
            0 => self.defalt = v,
            1 => self.parent = v,
            2 => self.purpose = v,
            3 => self.ascii = v,
            _ if i < CHAR_TABLE_STANDARD_SLOTS => self.contents[i - 4] = v,
            _ => self.extras[i - CHAR_TABLE_STANDARD_SLOTS] = v,
        }
    }
}

/// C: `struct Lisp_Sub_Char_Table`.
#[derive(Clone, Debug)]
pub struct SubCharTable {
    /// C: `depth` — 1, 2 or 3.
    pub depth: usize,
    /// C: `min_char` — the first character this table covers.
    pub min_char: u32,
    /// C: `contents[]` — `CHARTAB_SIZE[depth]` slots.
    pub contents: Vec<LispObject>,
}

impl SubCharTable {
    /// C: `PVSIZE` — the slot count when viewed as a vector, counting the
    /// non-Lisp depth/min_char word at index 0.
    pub fn nslots(&self) -> usize {
        SUB_CHAR_TABLE_OFFSET + self.contents.len()
    }
}

impl Heap {
    /// C: `Fmake_char_table` after the argument checks — `make_vector
    /// (size, init)` retagged, so *every* slot (defalt, ascii, contents,
    /// extras) starts as INIT; then `parent` is nil and `purpose` is set.
    pub fn make_char_table(
        &mut self,
        purpose: LispObject,
        init: LispObject,
        n_extras: usize,
    ) -> LispObject {
        let table = CharTable {
            defalt: init,
            parent: Qnil,
            purpose,
            ascii: init,
            contents: vec![init; CHARTAB_SIZE[0]],
            extras: vec![init; n_extras],
        };
        self.alloc_char_table(table)
    }

    /// C: `char_table_from_rev_list`, src/lread.c — a char-table from its
    /// vector view (`#^[...]`); SLOTS has at least
    /// `CHAR_TABLE_STANDARD_SLOTS` elements (the reader checks).
    pub fn make_char_table_from_slots(&mut self, slots: &[LispObject]) -> LispObject {
        debug_assert!(slots.len() >= CHAR_TABLE_STANDARD_SLOTS);
        let table = CharTable {
            defalt: slots[0],
            parent: slots[1],
            purpose: slots[2],
            ascii: slots[3],
            contents: slots[4..CHAR_TABLE_STANDARD_SLOTS].to_vec(),
            extras: slots[CHAR_TABLE_STANDARD_SLOTS..].to_vec(),
        };
        self.alloc_char_table(table)
    }

    fn alloc_char_table(&mut self, table: CharTable) -> LispObject {
        let size = table.nslots();
        self.account_alloc(size_of::<Vectorlike>() + size * size_of::<LispObject>());
        self.consed.vector_cells += size as u64;
        let idx = self.vectors.alloc(Vectorlike::CharTable(Box::new(table)));
        LispObject::from_vector_index(VectorIdx(idx))
    }

    /// C: `make_sub_char_table` — a DEPTH-level table from MIN_CHAR with
    /// every slot DEFALT.
    pub fn make_sub_char_table(
        &mut self,
        depth: usize,
        min_char: u32,
        defalt: LispObject,
    ) -> LispObject {
        let contents = vec![defalt; CHARTAB_SIZE[depth]];
        self.make_sub_char_table_from(depth, min_char, contents)
    }

    /// C: `make_uninit_sub_char_table` followed by filling the contents
    /// (`sub_char_table_from_rev_list`, src/lread.c). CONTENTS has
    /// `CHARTAB_SIZE[depth]` elements.
    pub fn make_sub_char_table_from(
        &mut self,
        depth: usize,
        min_char: u32,
        contents: Vec<LispObject>,
    ) -> LispObject {
        debug_assert!((1..=3).contains(&depth));
        debug_assert_eq!(contents.len(), CHARTAB_SIZE[depth]);
        let size = SUB_CHAR_TABLE_OFFSET + contents.len();
        self.account_alloc(size_of::<Vectorlike>() + size * size_of::<LispObject>());
        self.consed.vector_cells += size as u64;
        let idx = self.vectors.alloc(Vectorlike::SubCharTable(SubCharTable {
            depth,
            min_char,
            contents,
        }));
        LispObject::from_vector_index(VectorIdx(idx))
    }

    /// C: `CHAR_TABLE_P`.
    pub fn is_char_table(&self, obj: LispObject) -> bool {
        self.char_table(obj).is_some()
    }

    /// C: `SUB_CHAR_TABLE_P`.
    pub fn is_sub_char_table(&self, obj: LispObject) -> bool {
        self.sub_char_table(obj).is_some()
    }

    /// C: `XCHAR_TABLE`.
    pub fn char_table(&self, obj: LispObject) -> Option<&CharTable> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::CharTable(t) => Some(t),
            _ => None,
        }
    }

    pub fn char_table_mut(&mut self, obj: LispObject) -> Option<&mut CharTable> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get_mut(obj.vector_idx().0) {
            Vectorlike::CharTable(t) => Some(t),
            _ => None,
        }
    }

    /// C: `XSUB_CHAR_TABLE`.
    pub fn sub_char_table(&self, obj: LispObject) -> Option<&SubCharTable> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::SubCharTable(t) => Some(t),
            _ => None,
        }
    }

    pub fn sub_char_table_mut(&mut self, obj: LispObject) -> Option<&mut SubCharTable> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get_mut(obj.vector_idx().0) {
            Vectorlike::SubCharTable(t) => Some(t),
            _ => None,
        }
    }

    fn ct(&self, table: LispObject) -> &CharTable {
        self.char_table(table).expect("not a char-table")
    }

    fn ct_mut(&mut self, table: LispObject) -> &mut CharTable {
        self.char_table_mut(table).expect("not a char-table")
    }

    fn sct(&self, table: LispObject) -> &SubCharTable {
        self.sub_char_table(table).expect("not a sub-char-table")
    }

    fn sct_mut(&mut self, table: LispObject) -> &mut SubCharTable {
        self.sub_char_table_mut(table)
            .expect("not a sub-char-table")
    }

    /// C: `UNIPROP_TABLE_P` — a Unicode character property table: purpose
    /// `char-code-property-table` with exactly 5 extra slots.
    pub fn uniprop_table_p(&self, table: LispObject) -> bool {
        let t = self.ct(table);
        t.purpose == Qchar_code_property_table && t.extras.len() == 5
    }

    /// C: `UNIPROP_COMPRESSED_FORM_P` — a string whose first byte is 1
    /// (simple table) or 2 (run-length table) stands for the values of
    /// 128 consecutive characters.
    pub fn uniprop_compressed_form_p(&self, obj: LispObject) -> bool {
        if !obj.is_string() {
            return false;
        }
        let s = self.string(obj);
        s.nchars() > 0 && matches!(s.bytes()[0], 1 | 2)
    }

    /// C: `char_table_ascii` — the value (or depth-3 sub-char-table) for
    /// the ASCII block, decompressing a uniprop table's compressed form.
    pub fn char_table_ascii(&mut self, table: LispObject) -> LispObject {
        let sub = self.ct(table).contents[0];
        let Some(s1) = self.sub_char_table(sub) else {
            return sub;
        };
        let sub = s1.contents[0];
        let Some(s2) = self.sub_char_table(sub) else {
            return sub;
        };
        let val = s2.contents[0];
        if self.uniprop_table_p(table) && self.uniprop_compressed_form_p(val) {
            return self.uniprop_table_uncompress(sub, 0);
        }
        val
    }

    /// C: `copy_sub_char_table` — a deep copy.
    fn copy_sub_char_table(&mut self, table: LispObject) -> LispObject {
        let (depth, min_char, contents) = {
            let t = self.sct(table);
            (t.depth, t.min_char, t.contents.clone())
        };
        let copy = self.make_sub_char_table(depth, min_char, Qnil);
        // Recursively copy any sub char-tables.
        for (i, val) in contents.into_iter().enumerate() {
            let v = if self.is_sub_char_table(val) {
                self.copy_sub_char_table(val)
            } else {
                val
            };
            self.sct_mut(copy).contents[i] = v;
        }
        copy
    }

    /// C: `copy_char_table` (`copy-sequence` on a char-table): the
    /// defalt, parent and purpose are shared, the contents deep-copied,
    /// the `ascii` cache recomputed, then the extras copied — in that
    /// order, as in C.
    pub fn copy_char_table(&mut self, table: LispObject) -> LispObject {
        let (defalt, parent, purpose, contents, extras) = {
            let t = self.ct(table);
            (
                t.defalt,
                t.parent,
                t.purpose,
                t.contents.clone(),
                t.extras.clone(),
            )
        };
        let copy = self.make_char_table(purpose, Qnil, extras.len());
        {
            let c = self.ct_mut(copy);
            c.defalt = defalt;
            c.parent = parent;
        }
        for (i, val) in contents.into_iter().enumerate() {
            let v = if self.is_sub_char_table(val) {
                self.copy_sub_char_table(val)
            } else {
                val
            };
            self.ct_mut(copy).contents[i] = v;
        }
        let ascii = self.char_table_ascii(copy);
        self.ct_mut(copy).ascii = ascii;
        for (i, e) in extras.into_iter().enumerate() {
            self.ct_mut(copy).extras[i] = e;
        }
        copy
    }

    /// C: `sub_char_table_ref`.
    fn sub_char_table_ref(&mut self, table: LispObject, c: u32, is_uniprop: bool) -> LispObject {
        let (depth, min_char) = {
            let t = self.sct(table);
            (t.depth, t.min_char)
        };
        let idx = chartab_idx(c, depth, min_char);
        let mut val = self.sct(table).contents[idx];
        if is_uniprop && self.uniprop_compressed_form_p(val) {
            val = self.uniprop_table_uncompress(table, idx);
        }
        if self.is_sub_char_table(val) {
            val = self.sub_char_table_ref(val, c, is_uniprop);
        }
        val
    }

    /// C: `char_table_ref` / `CHAR_TABLE_REF` — the value for C,
    /// consulting `defalt` and then the parent chain when nil.
    pub fn char_table_ref(&mut self, table: LispObject, c: u32) -> LispObject {
        let mut val;
        if c < 0x80 {
            val = self.ct(table).ascii;
            if let Some(s) = self.sub_char_table(val) {
                val = s.contents[c as usize];
            }
        } else {
            val = self.ct(table).contents[chartab_idx(c, 0, 0)];
            if self.is_sub_char_table(val) {
                let is_uniprop = self.uniprop_table_p(table);
                val = self.sub_char_table_ref(val, c, is_uniprop);
            }
        }
        if val.is_nil() {
            let (defalt, parent) = {
                let t = self.ct(table);
                (t.defalt, t.parent)
            };
            val = defalt;
            if val.is_nil() && self.is_char_table(parent) {
                val = self.char_table_ref(parent, c);
            }
        }
        val
    }

    /// C: `char_table_ref_simple`. IS_SUBTABLE says whether TABLE is a
    /// sub-char-table (else the top table, whose slots are never in the
    /// compressed form: C would read a `struct Lisp_Sub_Char_Table`
    /// header out of a `struct Lisp_Char_Table` there).
    #[allow(clippy::too_many_arguments)]
    fn char_table_ref_simple(
        &mut self,
        table: LispObject,
        idx: usize,
        c: u32,
        from: &mut i64,
        to: &mut i64,
        defalt: LispObject,
        is_uniprop: bool,
        is_subtable: bool,
    ) -> LispObject {
        let mut val = if is_subtable {
            self.sct(table).contents[idx]
        } else {
            self.ct(table).contents[idx]
        };
        if is_uniprop && is_subtable && self.uniprop_compressed_form_p(val) {
            val = self.uniprop_table_uncompress(table, idx);
        }
        if self.is_sub_char_table(val) {
            val = self.sub_char_table_ref_and_range(val, c, from, to, defalt, is_uniprop);
        } else if val.is_nil() {
            val = defalt;
        }
        val
    }

    /// C: `sub_char_table_ref_and_range`.
    fn sub_char_table_ref_and_range(
        &mut self,
        table: LispObject,
        c: u32,
        from: &mut i64,
        to: &mut i64,
        defalt: LispObject,
        is_uniprop: bool,
    ) -> LispObject {
        let (depth, min_char) = {
            let t = self.sct(table);
            (t.depth, t.min_char)
        };
        let chars = i64::from(CHARTAB_CHARS[depth]);
        let min_char = i64::from(min_char);
        let chartab_idx = chartab_idx(c, depth, min_char as u32);
        let val =
            self.char_table_ref_simple(table, chartab_idx, c, from, to, defalt, is_uniprop, true);

        let mut idx = chartab_idx;
        while idx > 0 && *from < min_char + idx as i64 * chars {
            let c = (min_char + idx as i64 * chars - 1) as u32;
            idx -= 1;
            let this_val =
                self.char_table_ref_simple(table, idx, c, from, to, defalt, is_uniprop, true);
            if this_val != val {
                *from = i64::from(c) + 1;
                break;
            }
        }
        let mut chartab_idx = chartab_idx;
        loop {
            let c = (chartab_idx as i64 + 1) * chars;
            if c >= i64::from(CHARTAB_CHARS[depth - 1]) {
                break;
            }
            let c = c + min_char;
            if c > *to {
                break;
            }
            chartab_idx += 1;
            let this_val = self.char_table_ref_simple(
                table,
                chartab_idx,
                c as u32,
                from,
                to,
                defalt,
                is_uniprop,
                true,
            );
            if this_val != val {
                *to = c - 1;
                break;
            }
        }
        val
    }

    /// C: `char_table_ref_and_range` — the value for C in TABLE, shrinking
    /// [FROM, TO] to the characters around C that share that value (a
    /// negative bound means 0 / `MAX_CHAR`). The parent is *not*
    /// consulted; nil values read as `defalt`.
    pub fn char_table_ref_and_range(
        &mut self,
        table: LispObject,
        c: u32,
        from: &mut i64,
        to: &mut i64,
    ) -> LispObject {
        let chartab_idx0 = chartab_idx(c, 0, 0);
        let is_uniprop = self.uniprop_table_p(table);
        if *from < 0 {
            *from = 0;
        }
        if *to < 0 {
            *to = i64::from(MAX_CHAR);
        }
        let defalt = self.ct(table).defalt;
        let chars0 = i64::from(CHARTAB_CHARS[0]);
        let val =
            self.char_table_ref_simple(table, chartab_idx0, c, from, to, defalt, is_uniprop, false);

        let mut idx = chartab_idx0;
        while *from < idx as i64 * chars0 {
            let c = (idx as i64 * chars0 - 1) as u32;
            idx -= 1;
            let this_val =
                self.char_table_ref_simple(table, idx, c, from, to, defalt, is_uniprop, false);
            if this_val != val {
                *from = i64::from(c) + 1;
                break;
            }
        }
        let mut chartab_idx = chartab_idx0;
        while *to >= (chartab_idx as i64 + 1) * chars0 {
            chartab_idx += 1;
            let c = (chartab_idx as i64 * chars0) as u32;
            let this_val = self.char_table_ref_simple(
                table,
                chartab_idx,
                c,
                from,
                to,
                defalt,
                is_uniprop,
                false,
            );
            if this_val != val {
                *to = i64::from(c) - 1;
                break;
            }
        }
        val
    }

    /// C: `sub_char_table_set`.
    fn sub_char_table_set(&mut self, table: LispObject, c: u32, val: LispObject, is_uniprop: bool) {
        let (depth, min_char) = {
            let t = self.sct(table);
            (t.depth, t.min_char)
        };
        let i = chartab_idx(c, depth, min_char);
        if depth == 3 {
            self.sct_mut(table).contents[i] = val;
        } else {
            let mut sub = self.sct(table).contents[i];
            if !self.is_sub_char_table(sub) {
                if is_uniprop && self.uniprop_compressed_form_p(sub) {
                    sub = self.uniprop_table_uncompress(table, i);
                } else {
                    sub = self.make_sub_char_table(
                        depth + 1,
                        min_char + i as u32 * CHARTAB_CHARS[depth],
                        sub,
                    );
                    self.sct_mut(table).contents[i] = sub;
                }
            }
            self.sub_char_table_set(sub, c, val, is_uniprop);
        }
    }

    /// C: `char_table_set` / `CHAR_TABLE_SET` — set the value for C,
    /// creating sub-char-tables as needed and refreshing the `ascii`
    /// cache.
    pub fn char_table_set(&mut self, table: LispObject, c: u32, val: LispObject) {
        let ascii = self.ct(table).ascii;
        if c < 0x80 && self.is_sub_char_table(ascii) {
            self.sct_mut(ascii).contents[c as usize] = val;
        } else {
            let i = chartab_idx(c, 0, 0);
            let mut sub = self.ct(table).contents[i];
            if !self.is_sub_char_table(sub) {
                sub = self.make_sub_char_table(1, i as u32 * CHARTAB_CHARS[0], sub);
                self.ct_mut(table).contents[i] = sub;
            }
            let is_uniprop = self.uniprop_table_p(table);
            self.sub_char_table_set(sub, c, val, is_uniprop);
            if c < 0x80 {
                let a = self.char_table_ascii(table);
                self.ct_mut(table).ascii = a;
            }
        }
    }

    /// C: `sub_char_table_set_range`.
    fn sub_char_table_set_range(
        &mut self,
        table: LispObject,
        from: u32,
        to: u32,
        val: LispObject,
        is_uniprop: bool,
    ) {
        let (depth, min_char) = {
            let t = self.sct(table);
            (t.depth, t.min_char)
        };
        let chars_in_block = CHARTAB_CHARS[depth];
        let lim = CHARTAB_SIZE[depth];
        let from = from.max(min_char);
        let mut i = chartab_idx(from, depth, min_char);
        let mut c = min_char + chars_in_block * i as u32;
        while i < lim {
            if c > to {
                break;
            }
            if from <= c && c + chars_in_block - 1 <= to {
                self.sct_mut(table).contents[i] = val;
            } else {
                let mut sub = self.sct(table).contents[i];
                if !self.is_sub_char_table(sub) {
                    if is_uniprop && self.uniprop_compressed_form_p(sub) {
                        sub = self.uniprop_table_uncompress(table, i);
                    } else {
                        sub = self.make_sub_char_table(depth + 1, c, sub);
                        self.sct_mut(table).contents[i] = sub;
                    }
                }
                self.sub_char_table_set_range(sub, from, to, val, is_uniprop);
            }
            i += 1;
            c += chars_in_block;
        }
    }

    /// C: `char_table_set_range` — set [FROM, TO] to VAL. Nothing happens
    /// for FROM > TO (except FROM == TO, a single character).
    pub fn char_table_set_range(&mut self, table: LispObject, from: u32, to: u32, val: LispObject) {
        if from == to {
            self.char_table_set(table, from, val);
            return;
        }
        let is_uniprop = self.uniprop_table_p(table);
        let lim = chartab_idx(to, 0, 0);
        let mut i = chartab_idx(from, 0, 0);
        let mut c = i as u32 * CHARTAB_CHARS[0];
        while i <= lim {
            if c > to {
                break;
            }
            if from <= c && c + CHARTAB_CHARS[0] - 1 <= to {
                self.ct_mut(table).contents[i] = val;
            } else {
                let mut sub = self.ct(table).contents[i];
                if !self.is_sub_char_table(sub) {
                    sub = self.make_sub_char_table(1, i as u32 * CHARTAB_CHARS[0], sub);
                    self.ct_mut(table).contents[i] = sub;
                }
                self.sub_char_table_set_range(sub, from, to, val, is_uniprop);
            }
            i += 1;
            c += CHARTAB_CHARS[0];
        }
        if from < 0x80 {
            let a = self.char_table_ascii(table);
            self.ct_mut(table).ascii = a;
        }
    }

    /// C: `uniprop_table_uncompress` — replace the compressed string at
    /// IDX of the depth-2 sub-char-table TABLE with a depth-3
    /// sub-char-table holding the decoded values, and return it. Format
    /// byte 1 is a "simple table" (start index, then one value per
    /// character; 0 means nil), byte 2 a "run-length table" (value, then
    /// an optional count + 128).
    pub fn uniprop_table_uncompress(&mut self, table: LispObject, idx: usize) -> LispObject {
        let (val, min_char) = {
            let t = self.sct(table);
            (t.contents[idx], t.min_char + CHARTAB_CHARS[2] * idx as u32)
        };
        let sub = self.make_sub_char_table(3, min_char, Qnil);
        self.sct_mut(table).contents[idx] = sub;
        let bytes = self.string(val).bytes().to_vec();
        let pend = bytes.len();
        let mut p = 0;
        // C: string_char_advance over SDATA, whether or not the string is
        // multibyte; a truncated trailing sequence reads as its head byte.
        let advance = |p: &mut usize| -> u32 {
            let rest = &bytes[*p..];
            let need = crate::character::bytes_by_char_head(rest[0]);
            if need > rest.len() {
                *p = pend;
                return u32::from(rest[0]);
            }
            let (c, len) = string_char_and_length(rest);
            *p += len;
            c
        };
        let limit = CHARTAB_SIZE[3];
        if bytes[0] == 1 {
            // SIMPLE TABLE
            p += 1;
            let mut idx = if p < pend {
                advance(&mut p) as usize
            } else {
                0
            };
            while p < pend && idx < limit {
                let v = advance(&mut p);
                self.sct_mut(sub).contents[idx] = if v > 0 {
                    LispObject::from_fixnum(i64::from(v))
                } else {
                    Qnil
                };
                idx += 1;
            }
        } else if bytes[0] == 2 {
            // RUN-LENGTH TABLE
            p += 1;
            let mut idx = 0;
            while p < pend {
                let v = advance(&mut p);
                let mut count = 1;
                if p < pend {
                    let save = p;
                    let cnt = advance(&mut p);
                    if cnt < 128 {
                        p = save;
                    } else {
                        count = cnt - 128;
                    }
                }
                while count > 0 && idx < limit {
                    self.sct_mut(sub).contents[idx] = LispObject::from_fixnum(i64::from(v));
                    idx += 1;
                    count -= 1;
                }
            }
        }
        sub
    }
}
