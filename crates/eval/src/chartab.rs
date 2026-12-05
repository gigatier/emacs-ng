//! C: src/chartab.c — the char-table primitives, `map-char-table`,
//! `optimize-char-table` and the Unicode character property (uniprop)
//! table helpers. The object layout and the lookups/updates that never
//! call Lisp are lisp-core's `chartab` module (`Heap::char_table_ref`,
//! `Heap::char_table_set`, ...).

use lisp_core::character::MAX_CHAR;
use lisp_core::*;

use crate::interp::{EvalResult, Interp, Unwind};

/// C: `uniprop_decoder_t` — decode a stored value of a uniprop table.
type UnipropDecoder = fn(&mut Interp, LispObject, LispObject) -> LispObject;
/// C: `uniprop_encoder_t` — encode a value for storing in a uniprop table.
type UnipropEncoder = fn(&mut Interp, LispObject, LispObject) -> EvalResult;

impl Interp {
    /// C: `CHECK_CHAR_TABLE`.
    pub fn check_char_table(&mut self, x: LispObject) -> Result<(), Unwind> {
        if self.heap.is_char_table(x) {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qchar_table_p, x))
        }
    }
}

crate::defsubr! {
    /// C: `Fmake_char_table`.
    S_MAKE_CHAR_TABLE = "make-char-table", min 1;
    fn f_make_char_table(it, purpose, init) -> EvalResult {
        it.check_symbol(purpose)?;
        let n = it.fget(purpose, Qchar_table_extra_slots)?;
        let n_extras = if n.is_nil() {
            0
        } else {
            let n_extras = it.check_fixnat(n)?;
            if n_extras > 10 {
                return Err(it.args_out_of_range(n, Qnil));
            }
            n_extras as usize
        };
        Ok(it.heap.make_char_table(purpose, init, n_extras))
    }
}

crate::defsubr! {
    /// C: `Fchar_table_subtype`.
    S_CHAR_TABLE_SUBTYPE = "char-table-subtype", min 1;
    fn f_char_table_subtype(it, char_table) -> EvalResult {
        it.check_char_table(char_table)?;
        Ok(it.heap.char_table(char_table).unwrap().purpose)
    }
}

crate::defsubr! {
    /// C: `Fchar_table_parent`.
    S_CHAR_TABLE_PARENT = "char-table-parent", min 1;
    fn f_char_table_parent(it, char_table) -> EvalResult {
        it.check_char_table(char_table)?;
        Ok(it.heap.char_table(char_table).unwrap().parent)
    }
}

crate::defsubr! {
    /// C: `Fset_char_table_parent`.
    S_SET_CHAR_TABLE_PARENT = "set-char-table-parent", min 2;
    fn f_set_char_table_parent(it, char_table, parent) -> EvalResult {
        it.check_char_table(char_table)?;
        if !parent.is_nil() {
            it.check_char_table(parent)?;
            let mut temp = parent;
            while !temp.is_nil() {
                if temp == char_table {
                    return Err(it.error("Attempt to make a chartable be its own parent"));
                }
                // C: XCHAR_TABLE (temp)->parent; a parent slot that is
                // not a char-table (read syntax can make one) ends the
                // walk instead of reading garbage.
                temp = match it.heap.char_table(temp) {
                    Some(t) => t.parent,
                    None => break,
                };
            }
        }
        it.heap.char_table_mut(char_table).unwrap().parent = parent;
        Ok(parent)
    }
}

crate::defsubr! {
    /// C: `Fchar_table_extra_slot`.
    S_CHAR_TABLE_EXTRA_SLOT = "char-table-extra-slot", min 2;
    fn f_char_table_extra_slot(it, char_table, n) -> EvalResult {
        it.check_char_table(char_table)?;
        let i = it.check_fixnum(n)?;
        let nextras = it.heap.char_table(char_table).unwrap().extras.len();
        if i < 0 || i as usize >= nextras {
            return Err(it.args_out_of_range(char_table, n));
        }
        Ok(it.heap.char_table(char_table).unwrap().extras[i as usize])
    }
}

crate::defsubr! {
    /// C: `Fset_char_table_extra_slot`.
    S_SET_CHAR_TABLE_EXTRA_SLOT = "set-char-table-extra-slot", min 3;
    fn f_set_char_table_extra_slot(it, char_table, n, value) -> EvalResult {
        it.check_char_table(char_table)?;
        let i = it.check_fixnum(n)?;
        let nextras = it.heap.char_table(char_table).unwrap().extras.len();
        if i < 0 || i as usize >= nextras {
            return Err(it.args_out_of_range(char_table, n));
        }
        it.heap.char_table_mut(char_table).unwrap().extras[i as usize] = value;
        Ok(value)
    }
}

crate::defsubr! {
    /// C: `Fchar_table_range`.
    S_CHAR_TABLE_RANGE = "char-table-range", min 2;
    fn f_char_table_range(it, char_table, range) -> EvalResult {
        it.check_char_table(char_table)?;
        if range.is_nil() {
            Ok(it.heap.char_table(char_table).unwrap().defalt)
        } else if it.characterp(range) {
            Ok(it.heap.char_table_ref(char_table, range.xfixnum() as u32))
        } else if range.is_cons() {
            // C: CHECK_CHARACTER_CAR / CHECK_CHARACTER_CDR.
            let car = it.heap.car(range);
            let cdr = it.heap.cdr(range);
            let from = it.check_character(car)?;
            let to = it.check_character(cdr)?;
            let (mut f, mut t) = (i64::from(from), i64::from(to));
            Ok(it.heap.char_table_ref_and_range(char_table, from, &mut f, &mut t))
            // Not yet implemented (C): returning the shrunk range.
        } else {
            Err(it.error("Invalid RANGE argument to `char-table-range'"))
        }
    }
}

crate::defsubr! {
    /// C: `Fset_char_table_range`.
    S_SET_CHAR_TABLE_RANGE = "set-char-table-range", min 3;
    fn f_set_char_table_range(it, char_table, range, value) -> EvalResult {
        it.check_char_table(char_table)?;
        if range == Qt {
            let t = it.heap.char_table_mut(char_table).unwrap();
            t.ascii = value;
            for slot in t.contents.iter_mut() {
                *slot = value;
            }
        } else if range.is_nil() {
            it.heap.char_table_mut(char_table).unwrap().defalt = value;
        } else if it.characterp(range) {
            it.heap.char_table_set(char_table, range.xfixnum() as u32, value);
        } else if range.is_cons() {
            let car = it.heap.car(range);
            let cdr = it.heap.cdr(range);
            let from = it.check_character(car)?;
            let to = it.check_character(cdr)?;
            it.heap.char_table_set_range(char_table, from, to, value);
        } else {
            return Err(it.error("Invalid RANGE argument to `set-char-table-range'"));
        }
        Ok(value)
    }
}

/// C: `optimize_sub_char_table` — collapse TABLE to its single value when
/// every slot is equivalent under TEST (`equal` by default, `eq`
/// special-cased, else a Lisp function).
fn optimize_sub_char_table(it: &mut Interp, table: LispObject, test: LispObject) -> EvalResult {
    let depth = it.heap.sub_char_table(table).unwrap().depth;
    let mut elt = it.heap.sub_char_table(table).unwrap().contents[0];
    if it.heap.is_sub_char_table(elt) {
        elt = optimize_sub_char_table(it, elt, test)?;
        it.heap.sub_char_table_mut(table).unwrap().contents[0] = elt;
    }
    let mut optimizable = !it.heap.is_sub_char_table(elt);
    for i in 1..CHARTAB_SIZE[depth] {
        let mut this = it.heap.sub_char_table(table).unwrap().contents[i];
        if it.heap.is_sub_char_table(this) {
            this = optimize_sub_char_table(it, this, test)?;
            it.heap.sub_char_table_mut(table).unwrap().contents[i] = this;
        }
        if optimizable {
            let same = if test.is_nil() {
                // Defaults to `equal'.
                !it.fequal(this, elt)?.is_nil()
            } else if test == Qeq {
                // Optimize `eq' case.
                this == elt
            } else {
                // ELT and THIS live in Rust locals while TEST runs.
                !it.with_roots(&[elt, this], |it| it.call2(test, this, elt))?
                    .is_nil()
            };
            if !same {
                optimizable = false;
            }
        }
    }
    Ok(if optimizable { elt } else { table })
}

crate::defsubr! {
    /// C: `Foptimize_char_table`.
    S_OPTIMIZE_CHAR_TABLE = "optimize-char-table", min 1;
    fn f_optimize_char_table(it, char_table, test) -> EvalResult {
        it.check_char_table(char_table)?;
        for i in 0..CHARTAB_SIZE[0] {
            let elt = it.heap.char_table(char_table).unwrap().contents[i];
            if it.heap.is_sub_char_table(elt) {
                let opt = optimize_sub_char_table(it, elt, test)?;
                it.heap.char_table_mut(char_table).unwrap().contents[i] = opt;
            }
        }
        // Reset the `ascii' cache, in case it got optimized away.
        let ascii = it.heap.char_table_ascii(char_table);
        it.heap.char_table_mut(char_table).unwrap().ascii = ascii;
        Ok(Qnil)
    }
}

/// C: `map_sub_char_table` (the Lisp FUNCTION flavor; the `c_function`
/// flavor arrives with its first C caller). Calls FUNCTION for each
/// character or group of characters of TABLE (the top table or a
/// sub-char-table) that share a value. RANGE is the `(FROM . TO)` cons
/// being mapped — the *same* cons is passed to FUNCTION and mutated
/// afterwards, as in C. VAL is the value of FROM, TOP the top table.
/// Returns the value of the last character covered by TABLE.
fn map_sub_char_table(
    it: &mut Interp,
    function: LispObject,
    table: LispObject,
    val: LispObject,
    range: LispObject,
    top: LispObject,
) -> EvalResult {
    let mut from = it.heap.car(range).xfixnum();
    let to = it.heap.cdr(range).xfixnum();
    let is_uniprop = it.heap.uniprop_table_p(top);
    let decoder = uniprop_get_decoder_if(it, top);
    let (depth, min_char, mut max_char) = match it.heap.sub_char_table(table) {
        Some(t) => (
            t.depth,
            i64::from(t.min_char),
            i64::from(t.min_char) + i64::from(CHARTAB_CHARS[t.depth - 1]) - 1,
        ),
        None => (0, 0, i64::from(MAX_CHAR)),
    };
    let chars_in_block = i64::from(CHARTAB_CHARS[depth]);
    if to < max_char {
        max_char = to;
    }
    // Set I to the index of the first element to check.
    let mut i = if from <= min_char {
        0
    } else {
        ((from - min_char) / chars_in_block) as usize
    };
    let mut val = val;
    let mut c = min_char + chars_in_block * i as i64;
    while c <= max_char {
        let mut this = if depth == 0 {
            it.heap.char_table(table).unwrap().contents[i]
        } else {
            it.heap.sub_char_table(table).unwrap().contents[i]
        };
        let nextc = c + chars_in_block;
        if is_uniprop && depth > 0 && it.heap.uniprop_compressed_form_p(this) {
            this = it.heap.uniprop_table_uncompress(table, i);
        }
        if it.heap.is_sub_char_table(this) {
            if to >= nextc {
                it.heap.set_cdr(range, LispObject::from_fixnum(nextc - 1));
            }
            val = map_sub_char_table(it, function, this, val, range, top)?;
        } else {
            if this.is_nil() {
                this = it.heap.char_table(top).unwrap().defalt;
            }
            if val != this {
                let mut different_value = true;
                if val.is_nil() {
                    let parent = it.heap.char_table(top).unwrap().parent;
                    if it.heap.is_char_table(parent) {
                        // This is to get a value of FROM in PARENT
                        // without checking the parent of PARENT.
                        let temp = it.heap.char_table(parent).unwrap().parent;
                        it.heap.char_table_mut(parent).unwrap().parent = Qnil;
                        val = it.heap.char_table_ref(parent, from as u32);
                        it.heap.char_table_mut(parent).unwrap().parent = temp;
                        it.heap.set_cdr(range, LispObject::from_fixnum(c - 1));
                        val = map_sub_char_table(it, function, parent, val, range, parent)?;
                        if val == this {
                            different_value = false;
                        }
                    }
                }
                if !val.is_nil() && different_value {
                    it.heap.set_cdr(range, LispObject::from_fixnum(c - 1));
                    let decoded = match decoder {
                        Some(d) => d(it, top, val),
                        None => val,
                    };
                    let (rcar, rcdr) = (it.heap.car(range), it.heap.cdr(range));
                    let key = if rcar == rcdr { rcar } else { range };
                    // VAL and THIS live in Rust locals while FUNCTION runs.
                    it.with_roots(&[val, this], |it| it.call2(function, key, decoded))?;
                }
                val = this;
                from = c;
                it.heap.set_car(range, LispObject::from_fixnum(c));
            }
        }
        it.heap.set_cdr(range, LispObject::from_fixnum(to));
        i += 1;
        c += chars_in_block;
    }
    Ok(val)
}

/// C: `map_char_table` (Lisp FUNCTION flavor) — call FUNCTION for each
/// character or group of characters of TABLE that share a non-nil value,
/// consulting the parent chain where TABLE has nil.
pub fn map_char_table(
    it: &mut Interp,
    function: LispObject,
    table: LispObject,
) -> Result<(), Unwind> {
    let decoder = uniprop_get_decoder_if(it, table);
    let range = it.heap.cons(
        LispObject::from_fixnum(0),
        LispObject::from_fixnum(i64::from(MAX_CHAR)),
    );
    it.with_root(range, |it| {
        let mut val = it.heap.char_table(table).unwrap().ascii;
        if let Some(s) = it.heap.sub_char_table(val) {
            val = s.contents[0];
        }
        val = map_sub_char_table(it, function, table, val, range, table)?;
        // If VAL is nil and TABLE has a parent, we must consult the
        // parent recursively.
        let mut table = table;
        loop {
            if !val.is_nil() {
                break;
            }
            let parent = it.heap.char_table(table).unwrap().parent;
            if !it.heap.is_char_table(parent) {
                break;
            }
            let from = it.heap.car(range).xfixnum();
            // This is to get a value of FROM in PARENT without checking
            // the parent of PARENT.
            let temp = it.heap.char_table(parent).unwrap().parent;
            it.heap.char_table_mut(parent).unwrap().parent = Qnil;
            val = it.heap.char_table_ref(parent, from as u32);
            it.heap.char_table_mut(parent).unwrap().parent = temp;
            val = map_sub_char_table(it, function, parent, val, range, parent)?;
            table = parent;
        }
        if !val.is_nil() {
            // C: the decoder of the original table, applied with TABLE
            // (by now possibly a parent) as its table argument.
            let decoded = match decoder {
                Some(d) => d(it, table, val),
                None => val,
            };
            let (rcar, rcdr) = (it.heap.car(range), it.heap.cdr(range));
            let key = if rcar == rcdr { rcar } else { range };
            it.with_root(val, |it| it.call2(function, key, decoded))?;
        }
        Ok(())
    })
}

crate::defsubr! {
    /// C: `Fmap_char_table`.
    S_MAP_CHAR_TABLE = "map-char-table", min 2;
    fn f_map_char_table(it, function, char_table) -> EvalResult {
        it.check_char_table(char_table)?;
        map_char_table(it, function, char_table)?;
        Ok(Qnil)
    }
}

// ----------------------------------------------------------------------
// Unicode character property tables.
// ----------------------------------------------------------------------

/// C: `uniprop_decode_value_run_length` — the stored fixnum indexes the
/// value vector in extra slot 4. C applies `XFIXNUM` to any value: for
/// nil that reads as 0 (nil is Lisp object 0), so an unset entry decodes
/// to the vector's first element; other non-fixnums are left alone.
fn uniprop_decode_value_run_length(
    it: &mut Interp,
    table: LispObject,
    value: LispObject,
) -> LispObject {
    let valvec = it.heap.char_table(table).unwrap().extras[4];
    if it.heap.is_plain_vector(valvec) {
        let n = if value.is_nil() {
            Some(0)
        } else {
            value.as_fixnum()
        };
        if let Some(n) = n {
            let size = it.heap.pvsize(valvec).unwrap();
            if n >= 0 && (n as usize) < size {
                return it.heap.vector_ref(valvec, n as usize);
            }
        }
    }
    value
}

/// C: `uniprop_decoder[]`.
const UNIPROP_DECODERS: [UnipropDecoder; 1] = [uniprop_decode_value_run_length];

/// C: `uniprop_get_decoder` — the decoder named by extra slot 1, if any.
fn uniprop_get_decoder(it: &Interp, table: LispObject) -> Option<UnipropDecoder> {
    let i = it.heap.char_table(table).unwrap().extras[1].as_fixnum()?;
    if i < 0 || i as usize >= UNIPROP_DECODERS.len() {
        return None;
    }
    Some(UNIPROP_DECODERS[i as usize])
}

/// C: `UNIPROP_GET_DECODER` — the decoder when TABLE is a uniprop table.
fn uniprop_get_decoder_if(it: &Interp, table: LispObject) -> Option<UnipropDecoder> {
    if it.heap.uniprop_table_p(table) {
        uniprop_get_decoder(it, table)
    } else {
        None
    }
}

/// C: `uniprop_encode_value_character`.
fn uniprop_encode_value_character(
    it: &mut Interp,
    _table: LispObject,
    value: LispObject,
) -> EvalResult {
    if !value.is_nil() && !it.characterp(value) {
        return Err(it.wrong_type_argument(Qintegerp, value));
    }
    Ok(value)
}

/// The value vector of a uniprop table (extra slot 4) as a Rust vector;
/// empty when it is not a vector (C indexes it unchecked).
fn uniprop_value_table(it: &Interp, table: LispObject) -> Vec<LispObject> {
    let valvec = it.heap.char_table(table).unwrap().extras[4];
    match it.heap.pvsize(valvec) {
        Some(n) if it.heap.is_plain_vector(valvec) => {
            (0..n).map(|i| it.heap.vector_ref(valvec, i)).collect()
        }
        _ => Vec::new(),
    }
}

/// C: `uniprop_encode_value_run_length` — the index of VALUE in the
/// value vector.
fn uniprop_encode_value_run_length(
    it: &mut Interp,
    table: LispObject,
    value: LispObject,
) -> EvalResult {
    let value_table = uniprop_value_table(it, table);
    match value_table.iter().position(|&v| v == value) {
        Some(i) => Ok(LispObject::from_fixnum(i as i64)),
        None => {
            let pred = it.heap.make_string("Unicode property value");
            Err(it.wrong_type_argument(pred, value))
        }
    }
}

/// C: `uniprop_encode_value_numeric` — the index of VALUE in the value
/// vector, appending it when absent. (C appends the index it just
/// computed rather than VALUE; so do we.)
fn uniprop_encode_value_numeric(
    it: &mut Interp,
    table: LispObject,
    value: LispObject,
) -> EvalResult {
    it.check_fixnum(value)?;
    let value_table = uniprop_value_table(it, table);
    let size = value_table.len();
    let i = value_table.iter().position(|&v| v == value).unwrap_or(size);
    let value = LispObject::from_fixnum(i as i64);
    if i == size {
        let old = it.heap.char_table(table).unwrap().extras[4];
        let one = it.heap.make_vector(1, value);
        let new = it.with_root(one, |it| it.concat_to_vector(&[old, one]))?;
        it.heap.char_table_mut(table).unwrap().extras[4] = new;
    }
    Ok(LispObject::from_fixnum(i as i64))
}

/// C: `uniprop_encoder[]`.
const UNIPROP_ENCODERS: [UnipropEncoder; 3] = [
    uniprop_encode_value_character,
    uniprop_encode_value_run_length,
    uniprop_encode_value_numeric,
];

/// C: `uniprop_get_encoder` — the encoder named by extra slot 2, if any.
fn uniprop_get_encoder(it: &Interp, table: LispObject) -> Option<UnipropEncoder> {
    let i = it.heap.char_table(table).unwrap().extras[2].as_fixnum()?;
    if i < 0 || i as usize >= UNIPROP_ENCODERS.len() {
        return None;
    }
    Some(UNIPROP_ENCODERS[i as usize])
}

/// C: `uniprop_table` — the char-table for Unicode property PROP from
/// `char-code-property-alist`, or nil. A table given as a file name is
/// loaded in C (`load` arrives with Phase 7); until then it reads as a
/// failed load, i.e. nil.
pub fn uniprop_table(it: &mut Interp, prop: LispObject) -> EvalResult {
    let alist = it.var(Qchar_code_property_alist);
    let val = it.fassq(prop, alist)?;
    if !val.is_cons() {
        return Ok(Qnil);
    }
    let table = it.heap.cdr(val);
    if table.is_string() {
        return Ok(Qnil);
    }
    if !it.heap.is_char_table(table) || !it.heap.uniprop_table_p(table) {
        return Ok(Qnil);
    }
    let decoder = it.heap.char_table(table).unwrap().extras[1];
    let bad = match decoder.as_fixnum() {
        Some(i) => i < 0 || i as usize >= UNIPROP_DECODERS.len(),
        None => !decoder.is_nil(),
    };
    if bad {
        return Ok(Qnil);
    }
    // Prepare ASCII values in advance for CHAR_TABLE_REF.
    let ascii = it.heap.char_table_ascii(table);
    it.heap.char_table_mut(table).unwrap().ascii = ascii;
    Ok(table)
}

crate::defsubr! {
    /// C: `Funicode_property_table_internal`.
    S_UNICODE_PROPERTY_TABLE_INTERNAL = "unicode-property-table-internal", min 1;
    fn f_unicode_property_table_internal(it, prop) -> EvalResult {
        let table = uniprop_table(it, prop)?;
        if it.heap.is_char_table(table) {
            return Ok(table);
        }
        let alist = it.var(Qchar_code_property_alist);
        let cell = it.fassq(prop, alist)?;
        it.fcdr(cell)
    }
}

/// C: `get_unicode_property`.
fn get_unicode_property(it: &mut Interp, char_table: LispObject, ch: u32) -> LispObject {
    let val = it.heap.char_table_ref(char_table, ch);
    match uniprop_get_decoder(it, char_table) {
        Some(d) => d(it, char_table, val),
        None => val,
    }
}

crate::defsubr! {
    /// C: `Fget_unicode_property_internal`.
    S_GET_UNICODE_PROPERTY_INTERNAL = "get-unicode-property-internal", min 2;
    fn f_get_unicode_property_internal(it, char_table, ch) -> EvalResult {
        it.check_char_table(char_table)?;
        let c = it.check_character(ch)?;
        if !it.heap.uniprop_table_p(char_table) {
            return Err(it.error("Invalid Unicode property table"));
        }
        Ok(get_unicode_property(it, char_table, c))
    }
}

crate::defsubr! {
    /// C: `Fput_unicode_property_internal`.
    S_PUT_UNICODE_PROPERTY_INTERNAL = "put-unicode-property-internal", min 3;
    fn f_put_unicode_property_internal(it, char_table, ch, value) -> EvalResult {
        it.check_char_table(char_table)?;
        let c = it.check_character(ch)?;
        if !it.heap.uniprop_table_p(char_table) {
            return Err(it.error("Invalid Unicode property table"));
        }
        let value = match uniprop_get_encoder(it, char_table) {
            Some(e) => e(it, char_table, value)?,
            None => value,
        };
        it.heap.char_table_set(char_table, c, value);
        Ok(Qnil)
    }
}

/// C: `syms_of_chartab`.
pub fn syms_of_chartab(it: &mut Interp) {
    it.register_subrs(&[
        S_MAKE_CHAR_TABLE,
        S_CHAR_TABLE_PARENT,
        S_CHAR_TABLE_SUBTYPE,
        S_SET_CHAR_TABLE_PARENT,
        S_CHAR_TABLE_EXTRA_SLOT,
        S_SET_CHAR_TABLE_EXTRA_SLOT,
        S_CHAR_TABLE_RANGE,
        S_SET_CHAR_TABLE_RANGE,
        S_OPTIMIZE_CHAR_TABLE,
        S_MAP_CHAR_TABLE,
        S_UNICODE_PROPERTY_TABLE_INTERNAL,
        S_GET_UNICODE_PROPERTY_INTERNAL,
        S_PUT_UNICODE_PROPERTY_INTERNAL,
    ]);
    // Each element has the form (PROP . TABLE). PROP is a symbol
    // representing a character property. TABLE is a char-table containing
    // the property value for each character. TABLE may be a name of file
    // to load to build a char-table. This variable should be modified
    // only through `define-char-code-property'.
    it.defvar_lisp(Qchar_code_property_alist, Qnil);
}
