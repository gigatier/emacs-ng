//! C: src/alloc.c — the Lisp-visible constructors (`cons`, `list`,
//! `vector`, `make-vector`, `make-list`, `make-string`, `make-symbol`,
//! `record`, `make-record`, `purecopy`) and `garbage-collect`.

use lisp_core::character::char_string;
use lisp_core::*;

use crate::interp::{EvalResult, Interp};

fn f_cons(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.heap.cons(a[0], a[1]))
}

fn f_list(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.heap.list(a))
}

fn f_make_list(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let n = it.check_fixnat(a[0])?;
    let mut val = Qnil;
    for _ in 0..n {
        val = it.heap.cons(a[1], val);
    }
    Ok(val)
}

fn f_vector(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let v = it.heap.make_vector(a.len(), Qnil);
    for (i, &x) in a.iter().enumerate() {
        it.heap.vector_set(v, i, x);
    }
    Ok(v)
}

fn f_make_vector(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let n = it.check_fixnat(a[0])?;
    Ok(it.heap.make_vector(n as usize, a[1]))
}

/// C: `Fmake_string`.
fn f_make_string(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let n = it.check_fixnat(a[0])?;
    let c = it.check_character(a[1])?;
    let multibyte = !a[2].is_nil();
    let mut bytes = Vec::new();
    if c < 0x80 && !multibyte {
        bytes.resize(n as usize, c as u8);
        return Ok(it.heap.make_unibyte_string(&bytes));
    }
    if c < 0x80 {
        bytes.resize(n as usize, c as u8);
        return Ok(it.heap.make_multibyte_string(bytes, n as usize));
    }
    let mut one = Vec::new();
    char_string(c, &mut one);
    for _ in 0..n {
        bytes.extend_from_slice(&one);
    }
    Ok(it.heap.make_multibyte_string(bytes, n as usize))
}

fn f_make_symbol(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    it.check_string(a[0])?;
    Ok(it.heap.make_symbol(a[0]))
}

/// C: `Fmake_record`.
fn f_make_record(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    let n = it.check_fixnat(a[1])? as usize;
    let mut slots = Vec::with_capacity(n + 1);
    slots.push(a[0]);
    slots.resize(n + 1, a[2]);
    Ok(it.heap.make_record(slots))
}

/// C: `Frecord`.
fn f_record(it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(it.heap.make_record(a.to_vec()))
}

/// C: `Fpurecopy` — purespace is not modeled; the object is returned.
fn f_purecopy(_it: &mut Interp, a: &[LispObject]) -> EvalResult {
    Ok(a[0])
}

/// C: `Fgarbage_collect`. The return value has C's shape
/// `((TYPE SIZE USED FREE) ...)` with our arena counts; the sizes are
/// our slot sizes, so the numbers are not comparable to C's.
fn f_garbage_collect(it: &mut Interp, _a: &[LispObject]) -> EvalResult {
    // C: if (garbage_collection_inhibited) return Qnil;
    if it.gc_inhibited > 0 {
        return Ok(Qnil);
    }
    let stats = it.garbage_collect();
    let entries: [(&str, usize, usize, usize); 5] = [
        ("conses", 16, it.heap.live_conses(), stats.freed_conses),
        ("symbols", 48, it.heap.live_symbols(), stats.freed_symbols),
        ("strings", 32, it.heap.live_strings(), stats.freed_strings),
        ("vectors", 24, it.heap.live_vectors(), stats.freed_vectors),
        ("floats", 8, it.heap.live_floats(), stats.freed_floats),
    ];
    let mut items = Vec::new();
    for (name, size, used, free) in entries {
        let sym = it.heap.intern(name);
        let e = it.heap.list(&[
            sym,
            LispObject::from_fixnum(size as i64),
            LispObject::from_fixnum(used as i64),
            LispObject::from_fixnum(free as i64),
        ]);
        items.push(e);
    }
    Ok(it.heap.list(&items))
}

/// C: `syms_of_alloc` (ported subset).
pub fn syms_of_alloc(it: &mut Interp) {
    it.defvar_int(Qgc_cons_threshold, GC_DEFAULT_THRESHOLD);
    let pct = it.heap.make_float(0.1);
    it.defvar_lisp(Qgc_cons_percentage, pct);
    it.defvar_lisp(Qpurify_flag, Qnil);

    it.defsubr("cons", 2, 2, f_cons);
    it.defsubr("list", 0, MANY, f_list);
    it.defsubr("vector", 0, MANY, f_vector);
    it.defsubr("record", 1, MANY, f_record);
    it.defsubr("make-record", 3, 3, f_make_record);
    it.defsubr("make-list", 2, 2, f_make_list);
    it.defsubr("make-vector", 2, 2, f_make_vector);
    it.defsubr("make-string", 2, 3, f_make_string);
    it.defsubr("make-symbol", 1, 1, f_make_symbol);
    it.defsubr("purecopy", 1, 1, f_purecopy);
    it.defsubr("garbage-collect", 0, 0, f_garbage_collect);
}
