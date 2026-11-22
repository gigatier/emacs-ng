//! C: src/print.c — the Lisp-visible printers (`prin1`, `princ`,
//! `print`, `terpri`, `prin1-to-string`, `error-message-string`,
//! `external-debugging-output`) on top of the Phase 1 printer.
//!
//! Output streams: `t`/nil mean `standard-output` (stdout in batch),
//! `external-debugging-output` means stderr, and a function is called
//! with each character. Buffers and markers arrive with Phase 3.

use lisp_core::character::string_char_and_length;
use lisp_core::*;
use reader::{PrintFlags, prin1_to_bytes, princ_to_bytes};

use crate::interp::{EvalResult, Interp, Unwind};

impl Interp {
    /// The print.c flag variables as the printer wants them.
    pub fn print_flags(&self) -> PrintFlags {
        let opt_int = |v: LispObject| v.as_fixnum();
        PrintFlags {
            quoted: !self.var(Qprint_quoted).is_nil(),
            gensym: !self.var(Qprint_gensym).is_nil(),
            level: opt_int(self.var(Qprint_level)),
            length: opt_int(self.var(Qprint_length)),
            escape_newlines: !self.var(Qprint_escape_newlines).is_nil(),
            escape_nonascii: !self.var(Qprint_escape_nonascii).is_nil(),
            escape_control_characters: !self.var(Qprint_escape_control_characters).is_nil(),
        }
    }

    /// Resolve PRINTCHARFUN like `PRINTPREPARE`: nil → `standard-output`;
    /// `t` → stdout; else the object itself.
    fn resolve_stream(&self, printcharfun: LispObject) -> LispObject {
        let p = if printcharfun.is_nil() {
            self.var(Qstandard_output)
        } else {
            printcharfun
        };
        if p.is_nil() { Qt } else { p }
    }

    /// Emit BYTES (internal multibyte encoding) to STREAM.
    pub fn write_to_stream(
        &mut self,
        stream: LispObject,
        bytes: &[u8],
    ) -> Result<(), crate::interp::Unwind> {
        let stream = self.resolve_stream(stream);
        if stream == Qt {
            self.write_out(bytes);
            return Ok(());
        }
        if stream == Qexternal_debugging_output {
            self.flush_out();
            use std::io::Write;
            let _ = std::io::stderr().write_all(bytes);
            return Ok(());
        }
        if stream.is_symbol() || self.functionp(stream) || stream.is_cons() {
            // C: call PRINTCHARFUN with each character.
            let mut i = 0;
            while i < bytes.len() {
                let (c, len) = string_char_and_length(&bytes[i..]);
                i += len;
                self.call1(stream, LispObject::from_fixnum(c as i64))?;
            }
            return Ok(());
        }
        Err(self.error("Printing to buffers and markers is not available yet (Phase 3)"))
    }

    /// C: `Fprin1`.
    pub fn prin1(&mut self, object: LispObject, printcharfun: LispObject) -> EvalResult {
        let bytes = self.with_prin1_buffer(|it| {
            let flags = it.print_flags();
            prin1_to_bytes(&it.heap, object, &flags)
        });
        self.write_to_stream(printcharfun, &bytes)?;
        Ok(object)
    }

    /// C: `Fprinc`.
    pub fn princ(&mut self, object: LispObject, printcharfun: LispObject) -> EvalResult {
        let bytes = self.with_prin1_buffer(|it| {
            let flags = it.print_flags();
            princ_to_bytes(&it.heap, object, &flags)
        });
        self.write_to_stream(printcharfun, &bytes)?;
        Ok(object)
    }

    /// C: `Fprin1_to_string` as a Rust string (lossy for raw bytes); for
    /// error messages built in Rust.
    pub fn prin1_to_string_lossy(&mut self, object: LispObject) -> String {
        let bytes = self.with_prin1_buffer(|it| {
            let flags = it.print_flags();
            prin1_to_bytes(&it.heap, object, &flags)
        });
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// C: `Fprin1_to_string (obj, Qt, Qnil)` — princ-style — as a Rust
    /// string.
    pub fn princ_to_string_lossy(&mut self, object: LispObject) -> String {
        let bytes = self.with_prin1_buffer(|it| {
            let flags = it.print_flags();
            princ_to_bytes(&it.heap, object, &flags)
        });
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// C: `print_error_message`, src/print.c — append the human-readable
    /// form of the error object DATA to OUT.
    pub fn print_error_message(
        &mut self,
        data: LispObject,
        out: &mut Vec<u8>,
        context: Option<&str>,
    ) -> Result<(), crate::interp::Unwind> {
        if let Some(c) = context {
            out.extend_from_slice(c.as_bytes());
        }
        let errname = self.fcar(data)?;
        let mut data = data;
        let (errmsg, file_error);
        if errname == Qerror {
            data = self.fcdr(data)?;
            if !data.is_cons() {
                data = Qnil;
            }
            errmsg = self.fcar(data)?;
            file_error = Qnil;
        } else {
            let error_conditions = self.fget(errname, Qerror_conditions)?;
            let mut msg = self.fget(errname, Qerror_message)?;
            // C: during loadup `substitute-command-keys' might not be
            // available; call it when it is (it curves the quotes).
            let sck = self.heap.intern("substitute-command-keys");
            if !self.heap.symbol(sck).function.is_nil() {
                msg = self.call1(sck, msg)?;
            }
            errmsg = msg;
            file_error = self.fmemq(Qfile_error, error_conditions)?;
        }
        // Print an error message including the error symbol's name.
        let mut tail = if data.is_cons() {
            self.heap.cdr(data)
        } else {
            Qnil
        };
        let mut errmsg = errmsg;
        // For file-error, make error message by concatenating all the
        // data items. They are all strings.
        if !file_error.is_nil() && tail.is_cons() {
            errmsg = self.heap.car(tail);
            tail = self.heap.cdr(tail);
        }
        let flags = self.print_flags();
        let mut sep: Option<&str> = Some(": ");
        if !errmsg.is_string() {
            out.extend_from_slice(b"peculiar error");
        } else if self.heap.string(errmsg).nchars() > 0 {
            out.extend_from_slice(&princ_to_bytes(&self.heap, errmsg, &flags));
        } else {
            sep = None;
        }
        let mut it = lisp_core::TailIter::new(tail);
        while let Some(t) = it.step(&self.heap) {
            if let Some(s) = sep {
                out.extend_from_slice(s.as_bytes());
            }
            sep = Some(", ");
            let obj = self.heap.car(t);
            if !file_error.is_nil() || errname == Qend_of_file || errname == Quser_error {
                out.extend_from_slice(&princ_to_bytes(&self.heap, obj, &flags));
            } else {
                out.extend_from_slice(&prin1_to_bytes(&self.heap, obj, &flags));
            }
        }
        if it.cycle {
            return Err(self.circular_list(it.tail));
        }
        Ok(())
    }

    /// C: `Ferror_message_string`.
    pub fn error_message_string(&mut self, obj: LispObject) -> EvalResult {
        // If OBJ is (error STRING), just return STRING.
        if obj.is_cons() && self.heap.car(obj) == Qerror {
            let d = self.heap.cdr(obj);
            if d.is_cons() && self.heap.car(d).is_string() && self.heap.cdr(d).is_nil() {
                return Ok(self.heap.car(d));
            }
        }
        let mut out = Vec::new();
        self.print_error_message(obj, &mut out, None)?;
        Ok(self.make_string_from_internal(&out))
    }

    /// Build a Lisp string from bytes in the internal multibyte encoding
    /// (what the printer emits): multibyte iff any non-ASCII byte.
    pub fn make_string_from_internal(&mut self, bytes: &[u8]) -> LispObject {
        if bytes.is_ascii() {
            self.heap.make_unibyte_string(bytes)
        } else {
            let nchars = lisp_core::character::multibyte_chars_in_text(bytes);
            self.heap.make_multibyte_string(bytes.to_vec(), nchars)
        }
    }
}

crate::defsubr! {
    S_PRIN1 = "prin1", min 1;
    fn f_prin1(it, object, printcharfun, overrides) -> EvalResult {
        // OVERRIDES (overrides) — print-variable overrides — are not supported yet.
        it.prin1(object, printcharfun)
    }
}
crate::defsubr! {
    S_PRINC = "princ", min 1;
    fn f_princ(it, object, printcharfun) -> EvalResult {
        it.princ(object, printcharfun)
    }
}
crate::defsubr! {
    S_PRINT = "print", min 1;
    fn f_print(it, object, printcharfun) -> EvalResult {
        it.write_to_stream(printcharfun, b"\n")?;
        it.prin1(object, printcharfun)?;
        it.write_to_stream(printcharfun, b"\n")?;
        Ok(object)
    }
}
crate::defsubr! {
    /// C: `Fterpri` — ENSURE is meaningful only for buffers.
    S_TERPRI = "terpri", min 0;
    fn f_terpri(it, printcharfun, _ensure) -> EvalResult {
        it.write_to_stream(printcharfun, b"\n")?;
        Ok(Qt)
    }
}
crate::defsubr! {
    /// C: `Fprin1_to_string` — prints with `Vprin1_to_string_buffer` current.
    S_PRIN1_TO_STRING = "prin1-to-string", min 1;
    fn f_prin1_to_string(it, object, noescape, _overrides) -> EvalResult {
        let bytes = it.with_prin1_buffer(|it| {
            let flags = it.print_flags();
            if noescape.is_nil() {
                prin1_to_bytes(&it.heap, object, &flags)
            } else {
                princ_to_bytes(&it.heap, object, &flags)
            }
        });
        Ok(it.make_string_from_internal(&bytes))
    }
}
crate::defsubr! {
    S_ERROR_MESSAGE_STRING = "error-message-string", min 1;
    fn f_error_message_string(it, obj) -> EvalResult {
        it.error_message_string(obj)
    }
}
/// C: `printchar`'s `CHAR_STRING (ch, str)` on an `int` argument taken
/// from a fixnum: the value is truncated to 32 bits, modifier bits are
/// resolved (`char_string`), and a code above `MAX_CHAR` signals
/// "Invalid character: %x".
fn fixnum_char_bytes(it: &mut Interp, character: LispObject) -> Result<Vec<u8>, Unwind> {
    use lisp_core::character::{
        CHAR_MODIFIER_MASK, MAX_CHAR, char_resolve_modifier_mask, char_string,
    };
    let n = it.check_fixnum(character)?;
    let mut c = n as i32 as u32;
    if c & CHAR_MODIFIER_MASK != 0 {
        c = char_resolve_modifier_mask(i64::from(c)) as u32;
        // If C still has any modifier bits, just ignore it.
        c &= !CHAR_MODIFIER_MASK;
    }
    if c > MAX_CHAR {
        let msg = format!("Invalid character: {c:x}");
        return Err(it.error(&msg));
    }
    let mut bytes = Vec::new();
    char_string(c, &mut bytes);
    Ok(bytes)
}

crate::defsubr! {
    /// C: `Fexternal_debugging_output` — write CHARACTER to stderr.
    S_EXTERNAL_DEBUGGING_OUTPUT = "external-debugging-output", min 1;
    fn f_external_debugging_output(it, character) -> EvalResult {
        let bytes = fixnum_char_bytes(it, character)?;
        it.write_to_stream(Qexternal_debugging_output, &bytes)?;
        Ok(character)
    }
}

/// C: `syms_of_print` (ported subset).
pub fn syms_of_print(it: &mut Interp) {
    syms_of_print_2(it);
    it.defvar_lisp(Qstandard_output, Qt);
    it.defvar_lisp(Qprint_length, Qnil);
    it.defvar_lisp(Qprint_level, Qnil);
    it.defvar_bool(Qprint_escape_newlines, false);
    it.defvar_bool(Qprint_escape_control_characters, false);
    it.defvar_bool(Qprint_escape_nonascii, false);
    it.defvar_lisp(Qprint_quoted, Qt);
    it.defvar_lisp(Qprint_gensym, Qnil);
    it.defvar_lisp(Qprint_circle, Qnil);
    let v = it.heap.intern("print-escape-multibyte");
    it.defvar_bool(v, false);
    let v = it.heap.intern("float-output-format");
    it.defvar_lisp(v, Qnil);
    let v = it.heap.intern("print-symbols-bare");
    it.defvar_bool(v, false);

    it.register_subrs(&[
        S_PRIN1,
        S_PRINC,
        S_PRINT,
        S_TERPRI,
        S_PRIN1_TO_STRING,
        S_ERROR_MESSAGE_STRING,
        S_EXTERNAL_DEBUGGING_OUTPUT,
    ]);
}

crate::defsubr! {
    /// C: `Fwrite_char` — output CHARACTER to PRINTCHARFUN.
    S_WRITE_CHAR = "write-char", min 1;
    fn f_write_char(it, character, printcharfun) -> EvalResult {
        let bytes = fixnum_char_bytes(it, character)?;
        it.write_to_stream(printcharfun, &bytes)?;
        Ok(character)
    }
}

crate::defsubr! {
    /// C: `Fflush_standard_output`.
    S_FLUSH_STANDARD_OUTPUT = "flush-standard-output", min 0;
    fn f_flush_standard_output(it) -> EvalResult {
        it.flush_out();
        Ok(Qnil)
    }
}

/// C: the remaining `syms_of_print` DEFUNs.
pub fn syms_of_print_2(it: &mut Interp) {
    it.register_subrs(&[S_WRITE_CHAR, S_FLUSH_STANDARD_OUTPUT]);
}
