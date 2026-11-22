//! C: src/alloc.c — the Lisp-visible constructors (`cons`, `list`,
//! `vector`, `make-vector`, `make-list`, `make-string`, `make-symbol`,
//! `record`, `make-record`, `purecopy`) and `garbage-collect`.

use lisp_core::character::char_string;
use lisp_core::*;

use crate::interp::{EvalResult, Interp};

crate::defsubr! {
    S_CONS = "cons", min 2;
    fn f_cons(it, car, cdr) -> EvalResult {
        Ok(it.heap.cons(car, cdr))
    }
}

crate::defsubr! {
    S_LIST = "list", min 0;
    fn f_list(it, &rest a) -> EvalResult {
        Ok(it.heap.list(a))
    }
}

crate::defsubr! {
    S_MAKE_LIST = "make-list", min 2;
    fn f_make_list(it, length, init) -> EvalResult {
        let n = it.check_fixnat(length)?;
        let mut val = Qnil;
        for _ in 0..n {
            val = it.heap.cons(init, val);
        }
        Ok(val)
    }
}

crate::defsubr! {
    S_VECTOR = "vector", min 0;
    fn f_vector(it, &rest a) -> EvalResult {
        let v = it.heap.make_vector(a.len(), Qnil);
        for (i, &x) in a.iter().enumerate() {
            it.heap.vector_set(v, i, x);
        }
        Ok(v)
    }
}

crate::defsubr! {
    S_MAKE_VECTOR = "make-vector", min 2;
    fn f_make_vector(it, length, init) -> EvalResult {
        let n = it.check_fixnat(length)?;
        Ok(it.heap.make_vector(n as usize, init))
    }
}

crate::defsubr! {
    /// C: `Fmake_string`.
    S_MAKE_STRING = "make-string", min 2;
    fn f_make_string(it, length, init, arg2) -> EvalResult {
        let n = it.check_fixnat(length)?;
        let c = it.check_character(init)?;
        let multibyte = !arg2.is_nil();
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
}

crate::defsubr! {
    S_MAKE_SYMBOL = "make-symbol", min 1;
    fn f_make_symbol(it, name) -> EvalResult {
        it.check_string(name)?;
        Ok(it.heap.make_symbol(name))
    }
}

crate::defsubr! {
    /// C: `Fmake_record`.
    S_MAKE_RECORD = "make-record", min 3;
    fn f_make_record(it, type_, arg1, init) -> EvalResult {
        let n = it.check_fixnat(arg1)? as usize;
        let mut slots = Vec::with_capacity(n + 1);
        slots.push(type_);
        slots.resize(n + 1, init);
        Ok(it.heap.make_record(slots))
    }
}

crate::defsubr! {
    /// C: `Frecord`.
    S_RECORD = "record", min 1;
    fn f_record(it, &rest a) -> EvalResult {
        Ok(it.heap.make_record(a.to_vec()))
    }
}

crate::defsubr! {
    /// C: `Fpurecopy` — purespace is not modeled; the object is returned.
    S_PURECOPY = "purecopy", min 1;
    fn f_purecopy(_it, obj) -> EvalResult {
        Ok(obj)
    }
}

crate::defsubr! {
    /// C: `Fgarbage_collect`. The return value has C's shape
    /// `((TYPE SIZE USED FREE) ...)` with our arena counts; the sizes are
    /// our slot sizes, so the numbers are not comparable to C's.
    S_GARBAGE_COLLECT = "garbage-collect", min 0;
    fn f_garbage_collect(it) -> EvalResult {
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
}

/// C: `syms_of_alloc` (ported subset).
pub fn syms_of_alloc(it: &mut Interp) {
    it.defvar_int(Qgc_cons_threshold, GC_DEFAULT_THRESHOLD);
    let pct = it.heap.make_float(0.1);
    it.defvar_lisp(Qgc_cons_percentage, pct);
    it.defvar_lisp(Qpurify_flag, Qnil);

    it.register_subrs(&[S_CONS]);
    syms_of_alloc_2(it);
    it.register_subrs(&[
        S_LIST,
        S_VECTOR,
        S_RECORD,
        S_MAKE_RECORD,
        S_MAKE_LIST,
        S_MAKE_VECTOR,
        S_MAKE_STRING,
        S_MAKE_SYMBOL,
        S_PURECOPY,
        S_GARBAGE_COLLECT,
    ]);
}

crate::defsubr! {
    /// C: `Fmake_byte_code`.
    S_MAKE_BYTE_CODE = "make-byte-code", min 4;
    fn f_make_byte_code(it, &rest a) -> EvalResult {
        use crate::eval::{CLOSURE_ARGLIST, CLOSURE_CODE, CLOSURE_CONSTANTS, CLOSURE_STACK_DEPTH};
        let arglist = a[CLOSURE_ARGLIST];
        let code = a[CLOSURE_CODE];
        let valid = (arglist.is_fixnum() || arglist.is_cons() || arglist.is_nil())
            && code.is_string()
            && !it.heap.string(code).is_multibyte()
            && it.heap.is_plain_vector(a[CLOSURE_CONSTANTS])
            && a[CLOSURE_STACK_DEPTH].as_fixnum().is_some_and(|n| n >= 0);
        if !valid {
            return Err(it.error("Invalid byte-code object"));
        }
        // C: Fvector (nargs, args) + XSETPVECTYPE (PVEC_CLOSURE).
        Ok(it.heap.make_closure(a.to_vec()))
    }
}

crate::defsubr! {
    /// C: `Fmake_closure` — a copy of PROTOTYPE whose constant vector starts
    /// with CLOSURE-VARS.
    S_MAKE_CLOSURE = "make-closure", min 1;
    fn f_make_closure(it, &rest a) -> EvalResult {
        use crate::eval::CLOSURE_CONSTANTS;
        let protofun = a[0];
        if !it.heap.is_closure(protofun) {
            return Err(it.wrong_type_argument(Qbyte_code_function_p, protofun));
        }
        // Create a copy of the constant vector, filling it with the closure
        // variables in the beginning. (The overwritten part should just
        // contain placeholder values.)
        let proto_constvec = it.heap.vector_ref(protofun, CLOSURE_CONSTANTS);
        let constsize = it.heap.pvsize(proto_constvec).unwrap_or(0);
        let nvars = a.len() - 1;
        if nvars > constsize {
            return Err(it.error("Closure vars do not fit in constvec"));
        }
        let constvec = it.heap.make_vector(constsize, Qnil);
        for i in 0..constsize {
            let v = if i < nvars {
                a[1 + i]
            } else {
                it.heap.vector_ref(proto_constvec, i)
            };
            it.heap.vector_set(constvec, i, v);
        }
        // Return a copy of the prototype function with the new constant vector.
        let protosize = it.heap.pvsize(protofun).unwrap();
        let mut slots: Vec<LispObject> = (0..protosize)
            .map(|i| it.heap.vector_ref(protofun, i))
            .collect();
        slots[CLOSURE_CONSTANTS] = constvec;
        Ok(it.heap.make_closure(slots))
    }
}

crate::defsubr! {
    /// C: `Fgarbage_collect_maybe`.
    S_GARBAGE_COLLECT_MAYBE = "garbage-collect-maybe", min 1;
    fn f_garbage_collect_maybe(it, factor) -> EvalResult {
        let fact = it.check_fixnat(factor)?;
        let gc_threshold = it.heap.gc_cons_threshold;
        let since_gc = gc_threshold - it.heap.consing_until_gc;
        if fact >= 1 && since_gc > gc_threshold / fact {
            it.garbage_collect();
            Ok(Qt)
        } else {
            Ok(Qnil)
        }
    }
}

crate::defsubr! {
    /// C: `Fmemory_use_counts` — `(CONSES FLOATS VECTOR-CELLS SYMBOLS
    /// STRING-CHARS INTERVALS STRINGS)` consed so far. Our counts are
    /// our allocator's, not C's.
    S_MEMORY_USE_COUNTS = "memory-use-counts", min 0;
    fn f_memory_use_counts(it) -> EvalResult {
        let c = it.heap.consed;
        let items: Vec<LispObject> = [
            c.cons_cells,
            c.floats,
            c.vector_cells,
            c.symbols,
            c.string_chars,
            c.intervals,
            c.strings,
        ]
        .iter()
        .map(|&n| it.heap.make_int(n as i128))
        .collect();
        Ok(it.heap.list(&items))
    }
}

/// C: the remaining `syms_of_alloc` DEFUNs.
pub fn syms_of_alloc_2(it: &mut Interp) {
    it.register_subrs(&[
        S_MAKE_BYTE_CODE,
        S_MAKE_CLOSURE,
        S_GARBAGE_COLLECT_MAYBE,
        S_MEMORY_USE_COUNTS,
    ]);
}
