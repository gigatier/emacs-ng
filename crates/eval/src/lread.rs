//! C: src/lread.c — the Lisp-visible reader entry points (`read`,
//! `read-from-string`), obarray primitives (`intern`, `intern-soft`,
//! `unintern`, `mapatoms`, `obarray-make`, `obarrayp`), and a minimal
//! `load` (files only, UTF-8, `.el` suffix, `load-path` search, the
//! `lexical-binding` cookie). Coding systems and `.elc` arrive with
//! Phase 7.

use lisp_core::*;
use reader::ReadError;

use crate::interp::{EvalResult, Interp, Unwind};

impl Interp {
    /// Turn a reader failure into the Lisp signal C would have raised.
    pub fn read_error_to_unwind(&mut self, e: ReadError) -> Unwind {
        match e {
            ReadError::EndOfFile => self.xsignal0(Qend_of_file),
            ReadError::InvalidSyntax(s) => {
                let str = self.heap.make_string(&s);
                self.xsignal1(Qinvalid_read_syntax, str)
            }
            ReadError::Error(s) => self.error(&s),
            ReadError::Signal(symbol, data) => self.xsignal(symbol, data),
        }
    }

    /// Complete what the reader could not do without an evaluator: a
    /// `#s(hash-table test USER ...)` literal's pairs were stored frozen
    /// (see `HashTable::frozen`); insert them through the user test now,
    /// so that no frozen table is ever visible to Lisp. C's reader calls
    /// `Fputhash` directly, which runs the same Lisp functions at the same
    /// point. Walks the freshly read object graph (cycles via `#N=` are
    /// handled by the visited set); OBJ is rooted during the walk.
    pub fn thaw_read_object(&mut self, obj: LispObject) -> Result<(), Unwind> {
        // Fast exit: a form with no vectorlike in it cannot hold a table.
        if obj.is_fixnum() || obj.is_symbol() || obj.is_float() {
            return Ok(());
        }
        self.with_root(obj, |it| it.thaw_read_object_1(obj))
    }

    fn thaw_read_object_1(&mut self, obj: LispObject) -> Result<(), Unwind> {
        let mut seen: std::collections::HashSet<LispObject> = std::collections::HashSet::new();
        let mut stack = vec![obj];
        while let Some(o) = stack.pop() {
            match o.xtype() {
                LispType::Cons => {
                    if !seen.insert(o) {
                        continue;
                    }
                    stack.push(self.heap.cdr(o));
                    stack.push(self.heap.car(o));
                }
                LispType::String => {
                    if !seen.insert(o) {
                        continue;
                    }
                    for &(_, _, plist) in self.heap.string(o).intervals() {
                        stack.push(plist);
                    }
                }
                LispType::Vectorlike => {
                    if !seen.insert(o) {
                        continue;
                    }
                    if let Some(n) = self.heap.pvsize(o) {
                        for i in 0..n {
                            stack.push(self.heap.vector_ref(o, i));
                        }
                    } else if self.heap.hash_table(o).is_some() {
                        // Thaw first (check_hash_table does it), then
                        // walk the entries for nested tables.
                        self.check_hash_table(o)?;
                        let h = self.heap.hash_table(o).unwrap();
                        for i in 0..h.size() {
                            if h.entry_used(i) {
                                stack.push(h.key(i as HashIdx));
                                stack.push(h.value(i as HashIdx));
                            }
                        }
                    }
                }
                LispType::Fixnum | LispType::Symbol | LispType::Float => {}
            }
        }
        Ok(())
    }

    /// C: `Fread_from_string` — read one form from STRING starting at
    /// char START (END is accepted but only nil / the string end is
    /// supported for now). Returns `(OBJECT . FINAL-INDEX)`.
    pub fn read_from_string(
        &mut self,
        string: LispObject,
        start: LispObject,
        end: LispObject,
    ) -> EvalResult {
        self.check_string(string)?;
        let nchars = self.heap.string(string).nchars();
        let (s, e) = self.validate_subarray(string, start, end, nchars)?;
        let sb = self.string_char_to_byte(string, s);
        let eb = self.string_char_to_byte(string, e);
        let bytes = self.heap.string(string).bytes()[sb..eb].to_vec();
        // The reader works on Rust strs; a unibyte string with raw bytes
        // is read as its raw-byte characters like C.
        let src = internal_to_string(&bytes);
        let r = reader::read_from_string(&mut self.heap, &src);
        match r {
            Ok((obj, consumed_bytes)) => {
                self.thaw_read_object(obj)?;
                let consumed_chars =
                    internal_prefix_chars(&src.as_bytes()[..consumed_bytes], &bytes);
                let idx = LispObject::from_fixnum((s + consumed_chars) as i64);
                Ok(self.heap.cons(obj, idx))
            }
            Err(e) => Err(self.read_error_to_unwind(e)),
        }
    }

    /// C: `read_internal_start` + `read0` with a buffer stream: read one
    /// form from point, leaving point after it (C: `readchar` /
    /// `unreadchar` move `BUF_PT`). A dead buffer or no text before the
    /// end of the accessible region signals `end-of-file`.
    pub fn read_from_buffer(&mut self, buffer: LispObject) -> EvalResult {
        let (pt, pt_byte, zv, zv_byte, multibyte, bytes) = {
            let b = self.heap.buffer(buffer).expect("buffer");
            if !b.is_live() {
                return Err(self.xsignal0(Qend_of_file));
            }
            (
                b.pt,
                b.pt_byte,
                b.zv,
                b.zv_byte,
                b.multibyte(),
                b.text.copy_bytes(b.pt_byte, b.zv_byte),
            )
        };
        let src = internal_to_string(&bytes);
        match reader::read_from_string(&mut self.heap, &src) {
            Ok((obj, consumed_bytes)) => {
                self.thaw_read_object(obj)?;
                let consumed = &src.as_bytes()[..consumed_bytes];
                let nchars = lisp_core::character::multibyte_chars_in_text(consumed);
                let (new_pt, new_pt_byte) = if multibyte {
                    (pt + nchars, pt_byte + consumed_bytes)
                } else {
                    (pt + nchars, pt_byte + nchars)
                };
                if let Some(b) = self.heap.buffer_mut(buffer) {
                    b.pt = new_pt.min(zv);
                    b.pt_byte = new_pt_byte.min(zv_byte);
                }
                Ok(obj)
            }
            Err(e) => {
                // C consumed the characters it looked at; at end of file
                // that is everything up to ZV.
                if matches!(e, reader::ReadError::EndOfFile)
                    && let Some(b) = self.heap.buffer_mut(buffer)
                {
                    b.pt = zv;
                    b.pt_byte = zv_byte;
                }
                Err(self.read_error_to_unwind(e))
            }
        }
    }

    /// C: `Fload` (minimal). Returns t when loaded, nil when NOERROR
    /// and the file is missing.
    pub fn load(
        &mut self,
        file: LispObject,
        noerror: LispObject,
        _nomessage: LispObject,
        nosuffix: LispObject,
        must_suffix: LispObject,
    ) -> EvalResult {
        self.check_string(file)?;
        let name = String::from_utf8_lossy(self.heap.string(file).bytes()).into_owned();
        let Some(path) = self.locate_load_file(&name, !nosuffix.is_nil(), !must_suffix.is_nil())
        else {
            if !noerror.is_nil() {
                return Ok(Qnil);
            }
            let msg = self.heap.make_string("Cannot open load file");
            let why = self.heap.make_string("No such file or directory");
            let fm = self.heap.intern("file-missing");
            let data = self.heap.list(&[msg, why, file]);
            return Err(self.xsignal(fm, data));
        };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                let msg = self.heap.make_string("Cannot open load file");
                let why = self.heap.make_string(&e.to_string());
                let data = self.heap.list(&[msg, why, file]);
                return Err(self.xsignal(Qfile_error, data));
            }
        };
        let src = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => {
                return Err(self.error(&format!(
                    "{}: file is not UTF-8 (coding systems arrive with Phase 7)",
                    path.display()
                )));
            }
        };
        let lexical = lexical_binding_cookie(&src);
        let path_str = self.heap.make_string(&path.to_string_lossy());

        self.with_unwind(|it| {
            it.specbind(Qload_file_name, path_str)?;
            let ltfn = it.heap.intern("load-true-file-name");
            it.specbind(ltfn, path_str)?;
            it.specbind(Qload_in_progress, Qt)?;
            it.specbind(Qlexical_binding, if lexical { Qt } else { Qnil })?;
            it.readevalloop(&src, lexical)
        })?;
        Ok(Qt)
    }

    /// C: `readevalloop` — read and evaluate every form of SRC.
    pub fn readevalloop(&mut self, src: &str, lexical: bool) -> EvalResult {
        let env = if lexical { self.heap.list(&[Qt]) } else { Qnil };
        self.with_unwind(|it| {
            it.specbind(Qinternal_interpreter_environment, env)?;
            let mut pos = 0usize;
            loop {
                let next = reader::read_next_form(&mut it.heap, src, pos);
                match next {
                    Ok(None) => break,
                    Ok(Some((form, new_pos))) => {
                        pos = new_pos;
                        it.thaw_read_object(form)?;
                        it.eval_sub(form)?;
                    }
                    Err(e) => return Err(it.read_error_to_unwind(e)),
                }
            }
            Ok(Qt)
        })
    }

    /// Search `load-path` (then the name as given) for FILE with the
    /// `.el` suffix (and the bare name unless MUST_SUFFIX).
    fn locate_load_file(
        &self,
        name: &str,
        nosuffix: bool,
        must_suffix: bool,
    ) -> Option<std::path::PathBuf> {
        let mut suffixes: Vec<&str> = Vec::new();
        if !nosuffix {
            suffixes.push(".el");
        }
        if !must_suffix || nosuffix {
            suffixes.push("");
        }
        let mut dirs: Vec<std::path::PathBuf> = Vec::new();
        let p = std::path::Path::new(name);
        if p.is_absolute() {
            dirs.push(std::path::PathBuf::new());
        } else {
            let lp = self.heap.intern_soft("load-path");
            let mut tail = if lp.is_nil() {
                Qnil
            } else {
                self.heap.symbol(lp).value
            };
            while tail.is_cons() {
                let d = self.heap.car(tail);
                if d.is_string() {
                    dirs.push(std::path::PathBuf::from(
                        String::from_utf8_lossy(self.heap.string(d).bytes()).into_owned(),
                    ));
                } else if d.is_nil() {
                    dirs.push(std::path::PathBuf::from("."));
                }
                tail = self.heap.cdr(tail);
            }
            dirs.push(std::path::PathBuf::from("."));
        }
        for dir in dirs {
            for suf in &suffixes {
                let candidate = dir.join(format!("{name}{suf}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

/// Bytes in the internal multibyte encoding → a Rust `String` for the
/// reader (raw-byte chars keep their overlong form, which the reader's
/// `string_char_and_length` decodes back).
fn internal_to_string(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            // Unibyte text with raw bytes: encode each byte >= 0x80 as a
            // raw-byte character so the reader sees the same characters
            // C's unibyte readcharfun would deliver.
            let mut out = Vec::with_capacity(bytes.len() * 2);
            for &b in bytes {
                if b < 0x80 {
                    out.push(b);
                } else {
                    lisp_core::character::char_string(
                        lisp_core::character::byte8_to_char(b),
                        &mut out,
                    );
                }
            }
            // The overlong forms are not valid UTF-8 for `String`; the
            // reader takes `&str` only, so fall back to lossy decoding.
            String::from_utf8_lossy(&out).into_owned()
        }
    }
}

/// Number of characters of ORIGINAL corresponding to a CONSUMED prefix
/// of its reader text.
fn internal_prefix_chars(consumed: &[u8], original: &[u8]) -> usize {
    let _ = original;
    lisp_core::character::multibyte_chars_in_text(consumed)
}

/// C: `lexical_binding_from_file` / `lisp_file_lexically_bound_p` — the
/// `-*- lexical-binding: t -*-` cookie on the first line.
fn lexical_binding_cookie(src: &str) -> bool {
    let first = src.lines().next().unwrap_or("");
    let Some(start) = first.find("-*-") else {
        return false;
    };
    let rest = &first[start + 3..];
    let Some(end) = rest.find("-*-") else {
        return false;
    };
    let spec = &rest[..end];
    for part in spec.split(';') {
        let mut kv = part.splitn(2, ':');
        let k = kv.next().unwrap_or("").trim();
        let v = kv.next().unwrap_or("").trim();
        if k == "lexical-binding" {
            return v != "nil" && !v.is_empty();
        }
    }
    false
}

crate::defsubr! {
    S_READ_FROM_STRING = "read-from-string", min 1;
    fn f_read_from_string(it, string, start, end) -> EvalResult {
        it.read_from_string(string, start, end)
    }
}

crate::defsubr! {
    /// C: `Fread` — string and buffer streams (markers, functions and stdin
    /// are later slices).
    S_READ = "read", min 0;
    fn f_read(it, arg0) -> EvalResult {
        let mut stream = arg0;
        if stream.is_nil() {
            stream = it.var(Qstandard_input);
        }
        if stream.is_string() {
            let r = it.read_from_string(stream, Qnil, Qnil)?;
            return Ok(it.heap.car(r));
        }
        if it.heap.is_buffer(stream) {
            return it.read_from_buffer(stream);
        }
        Err(it.error(
            "`read' from this stream is not available yet (markers/functions: Phase 3; stdin: Phase 7)",
        ))
    }
}

fn check_obarray(it: &mut Interp, obarray: LispObject) -> Result<LispObject, Unwind> {
    if obarray.is_nil() {
        let oa = it.var(Qobarray);
        if it.heap.is_obarray(oa) {
            return Ok(oa);
        }
        return Ok(it.heap.initial_obarray());
    }
    if it.heap.is_obarray(obarray) {
        return Ok(obarray);
    }
    // C: check_obarray also accepts (and converts) legacy vectors; those
    // are not supported here.
    let p = it.heap.intern("obarrayp");
    Err(it.wrong_type_argument(p, obarray))
}

crate::defsubr! {
    S_INTERN = "intern", min 1;
    fn f_intern(it, string, arg1) -> EvalResult {
        let obarray = check_obarray(it, arg1)?;
        it.check_string(string)?;
        let (bytes, nchars, multibyte) = {
            let s = it.heap.string(string);
            (s.bytes().to_vec(), s.nchars(), s.is_multibyte())
        };
        Ok(it.heap.intern_bytes_in(obarray, &bytes, nchars, multibyte))
    }
}

crate::defsubr! {
    S_INTERN_SOFT = "intern-soft", min 1;
    fn f_intern_soft(it, name, arg1) -> EvalResult {
        let obarray = check_obarray(it, arg1)?;
        let string = if name.is_symbol() {
            it.heap.symbol(name).name
        } else {
            it.check_string(name)?;
            name
        };
        let (bytes, nchars) = {
            let s = it.heap.string(string);
            (s.bytes().to_vec(), s.nchars())
        };
        match it.heap.oblookup_in(obarray, &bytes, nchars) {
            ObLookup::Found { symbol, .. } => {
                if name.is_symbol() && symbol != name {
                    Ok(Qnil)
                } else {
                    Ok(symbol)
                }
            }
            ObLookup::NotFound { .. } => Ok(Qnil),
        }
    }
}

crate::defsubr! {
    S_UNINTERN = "unintern", min 2;
    fn f_unintern(it, name, arg1) -> EvalResult {
        let obarray = check_obarray(it, arg1)?;
        if !name.is_symbol() {
            it.check_string(name)?;
        }
        Ok(if it.heap.unintern(name, obarray) {
            Qt
        } else {
            Qnil
        })
    }
}

crate::defsubr! {
    S_MAPATOMS = "mapatoms", min 1;
    fn f_mapatoms(it, function, arg1) -> EvalResult {
        let obarray = check_obarray(it, arg1)?;
        let symbols = it.heap.obarray_symbols(obarray);
        for s in symbols {
            it.call1(function, s)?;
        }
        Ok(Qnil)
    }
}

crate::defsubr! {
    S_OBARRAY_MAKE = "obarray-make", min 0;
    fn f_obarray_make(it, size) -> EvalResult {
        let bits = if size.is_nil() {
            OBARRAY_DEFAULT_BITS
        } else {
            let n = it.check_fixnat(size)?;
            // C: elogb (n) + 1, capped at obarray_max_bits.
            let mut bits = if n <= 1 {
                1
            } else {
                64 - (n as u64).leading_zeros()
            };
            if bits > OBARRAY_MAX_BITS {
                bits = OBARRAY_MAX_BITS;
            }
            bits
        };
        Ok(it.heap.make_obarray(bits))
    }
}

crate::defsubr! {
    S_OBARRAYP = "obarrayp", min 1;
    fn f_obarrayp(it, object) -> EvalResult {
        Ok(if it.heap.is_obarray(object) { Qt } else { Qnil })
    }
}

crate::defsubr! {
    S_INTERNAL_OBARRAY_BUCKETS = "internal--obarray-buckets", min 1;
    fn f_internal_obarray_buckets(it, arg0) -> EvalResult {
        let obarray = check_obarray(it, arg0)?;
        let buckets = it.heap.obarray_buckets(obarray);
        let mut lists = Vec::with_capacity(buckets.len());
        for b in buckets {
            lists.push(it.heap.list(&b));
        }
        Ok(it.heap.list(&lists))
    }
}

crate::defsubr! {
    S_LOAD = "load", min 1;
    fn f_load(it, file, noerror, nomessage, nosuffix, must_suffix) -> EvalResult {
        it.load(file, noerror, nomessage, nosuffix, must_suffix)
    }
}

/// C: `syms_of_lread` (ported subset).
pub fn syms_of_lread(it: &mut Interp) {
    let oa = it.heap.initial_obarray();
    it.defvar_lisp(Qobarray, oa);
    let v = it.heap.intern("load-path");
    it.defvar_lisp(v, Qnil);
    it.defvar_lisp(Qload_file_name, Qnil);
    let v = it.heap.intern("load-true-file-name");
    it.defvar_lisp(v, Qnil);
    it.defvar_lisp(Qload_in_progress, Qnil);
    it.defvar_lisp(Qload_history, Qnil);
    it.defvar_lisp(Qcurrent_load_list, Qnil);
    syms_of_lread_2(it);
    let v = it.heap.intern("standard-input");
    it.defvar_lisp(v, Qt);
    let v = it.heap.intern("values");
    it.defvar_lisp(v, Qnil);
    let v = it.heap.intern("load-suffixes");
    let el = it.heap.make_string(".el");
    let l = it.heap.list(&[el]);
    it.defvar_lisp(v, l);
    // file-missing (fileio.c) for `load`.
    let fm = it.heap.intern("file-missing");
    let fe_conds = it.plist_get(it.heap.symbol(Qfile_error).plist, Qerror_conditions);
    let conds = it.heap.cons(fm, fe_conds);
    let _ = it.fput(fm, Qerror_conditions, conds);
    let msg = it.heap.make_string("File is missing");
    let _ = it.fput(fm, Qerror_message, msg);

    it.register_subrs(&[
        S_READ,
        S_READ_FROM_STRING,
        S_INTERN,
        S_INTERN_SOFT,
        S_UNINTERN,
        S_MAPATOMS,
        S_OBARRAY_MAKE,
        S_OBARRAYP,
        S_INTERNAL_OBARRAY_BUCKETS,
        S_LOAD,
    ]);
}

crate::defsubr! {
    /// C: `Fobarray_clear`.
    S_OBARRAY_CLEAR = "obarray-clear", min 1;
    fn f_obarray_clear(it, arg0) -> EvalResult {
        let obarray = check_obarray(it, arg0)?;
        it.heap.obarray_clear(obarray);
        Ok(Qnil)
    }
}

crate::defsubr! {
    /// C: `Fget_load_suffixes` — `load-suffixes` crossed with
    /// `load-file-rep-suffixes`.
    S_GET_LOAD_SUFFIXES = "get-load-suffixes", min 0;
    fn f_get_load_suffixes(it) -> EvalResult {
        let mut lst = Qnil;
        let mut suffixes = it.var(Qload_suffixes);
        let mut sit = TailIter::new(suffixes);
        while let Some(tail) = sit.step(&it.heap) {
            let suffix = it.heap.car(tail);
            let exts = it.var(Qload_file_rep_suffixes);
            let mut eit = TailIter::new(exts);
            while let Some(etail) = eit.step(&it.heap) {
                let ext = it.heap.car(etail);
                let joined = it.concat_to_string(&[suffix, ext])?;
                lst = it.heap.cons(joined, lst);
            }
            it.for_each_tail_end(&eit, exts)?;
            suffixes = tail;
        }
        it.for_each_tail_end(&sit, suffixes)?;
        it.fnreverse(lst)
    }
}

/// C: the remaining `syms_of_lread` DEFUNs and variables.
pub fn syms_of_lread_2(it: &mut Interp) {
    // C: Vload_suffixes = list2 (".elc", ".el") — this build has no
    // dynamic modules, so no module suffixes are prepended.
    let elc = it.heap.make_string(".elc");
    let el = it.heap.make_string(".el");
    let suffixes = it.heap.list(&[elc, el]);
    it.defvar_lisp(Qload_suffixes, suffixes);
    // C: Vload_file_rep_suffixes = list1 (empty_unibyte_string).
    let empty = it.heap.make_unibyte_string(b"");
    let reps = it.heap.list(&[empty]);
    it.defvar_lisp(Qload_file_rep_suffixes, reps);
    it.register_subrs(&[S_OBARRAY_CLEAR, S_GET_LOAD_SUFFIXES]);
}
