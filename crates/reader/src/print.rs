//! C: src/print.c — `print_object` with the explicit print stack,
//! pinned at emacs-30.2.
//!
//! Output is a byte vector representing what batch Emacs sends to a
//! UTF-8 stdout: ordinary characters as (extended) UTF-8, raw byte8
//! characters as their raw byte.

use lisp_core::character::{
    MAX_5_BYTE_CHAR, byte8_to_char, char_string, char_to_byte8, string_char_and_length,
};
use lisp_core::{
    Heap, Interned, LispObject, LispType, Qbackquote, Qcomma, Qcomma_at, Qeql, Qfunction, Qquote,
    Vectorlike,
};

use crate::float::float_to_string;

/// The print.c flag variables with their batch-Emacs defaults.
/// C: DEFVARs in `syms_of_print`.
#[derive(Clone, Debug)]
pub struct PrintFlags {
    /// C: `print-quoted` (default t).
    pub quoted: bool,
    /// C: `print-gensym` (default nil).
    pub gensym: bool,
    /// C: `print-level` (default nil).
    pub level: Option<i64>,
    /// C: `print-length` (default nil).
    pub length: Option<i64>,
    /// C: `print-escape-newlines` (default nil).
    pub escape_newlines: bool,
    /// C: `print-escape-nonascii` (default nil).
    pub escape_nonascii: bool,
    /// C: `print-escape-control-characters` (default nil).
    pub escape_control_characters: bool,
}

impl Default for PrintFlags {
    fn default() -> Self {
        PrintFlags {
            quoted: true,
            gensym: false,
            level: None,
            length: None,
            escape_newlines: false,
            escape_nonascii: false,
            escape_control_characters: false,
        }
    }
}

/// C: `prin1-to-string` — print with escaping.
pub fn prin1_to_bytes(heap: &Heap, obj: LispObject, flags: &PrintFlags) -> Vec<u8> {
    let mut p = Printer::new(heap, flags);
    p.print_object(obj, true);
    p.out
}

/// `prin1_to_bytes` as a Rust string (panics on raw-byte output;
/// convenience for tests).
pub fn prin1_to_string(heap: &Heap, obj: LispObject, flags: &PrintFlags) -> String {
    String::from_utf8(prin1_to_bytes(heap, obj, flags)).expect("output contains raw bytes")
}

/// C: `princ` — print without escaping.
pub fn princ_to_bytes(heap: &Heap, obj: LispObject, flags: &PrintFlags) -> Vec<u8> {
    let mut p = Printer::new(heap, flags);
    p.print_object(obj, false);
    p.out
}

/// C: `PRINT_CIRCLE` — depth bound of the `being_printed` array.
const PRINT_CIRCLE: usize = 200;

/// C: `struct print_stack_entry`, src/print.c. All fields are `Copy`;
/// continuations are popped, processed, and pushed back when they
/// continue (equivalent to C mutating the top in place).
#[derive(Clone, Copy)]
enum PE {
    /// C: `PE_list`.
    List {
        last: LispObject,
        maxlen: i64,
        tortoise: LispObject,
        n: u64,
        m: u64,
        tortoise_idx: i64,
    },
    /// C: `PE_rbrac`.
    Rbrac,
    /// C: `PE_vector` — also used for records (`#s(`…`)`) and closures
    /// (`#[`…`]`), which differ only in their brackets.
    Vector {
        obj: LispObject,
        idx: usize,
        size: usize,
        truncated: bool,
        close: &'static str,
    },
    /// C: `PE_hash` — print the rest of a hash table's `data (...)`.
    Hash {
        obj: LispObject,
        /// Number of objects (keys and values) to print.
        nobjs: usize,
        /// Table slot of the next key (or the current value).
        idx: usize,
        /// Objects printed so far; even → a key is next, odd → a value.
        printed: usize,
        truncated: bool,
    },
}

struct Printer<'h> {
    heap: &'h Heap,
    flags: &'h PrintFlags,
    out: Vec<u8>,
    /// C: `print_depth` / `being_printed`.
    depth: usize,
    being_printed: [LispObject; PRINT_CIRCLE],
    /// C: `new_backquote_output`.
    new_backquote_output: i32,
    stack: Vec<PE>,
}

impl<'h> Printer<'h> {
    fn new(heap: &'h Heap, flags: &'h PrintFlags) -> Self {
        Printer {
            heap,
            flags,
            out: Vec::new(),
            depth: 0,
            being_printed: [LispObject::NIL; PRINT_CIRCLE],
            new_backquote_output: 0,
            stack: Vec::new(),
        }
    }

    /// C: `printchar` — emit one character. Batch Emacs's utf-8 stdout
    /// writes byte8 characters in their *internal* overlong 2-byte form
    /// (0xC0/0xC1 + continuation), verified against the oracle — so this
    /// is exactly `char_string` for every character.
    fn printchar(&mut self, c: u32) {
        char_string(c, &mut self.out);
    }

    fn print_str(&mut self, s: &str) {
        self.out.extend_from_slice(s.as_bytes());
    }

    /// C: `octalout`, src/print.c.
    fn octalout(&mut self, c: u8, next_is_octal_digit: bool) {
        let mut digits: u32 = if c > 0o77 || next_is_octal_digit {
            3
        } else if c > 0o7 {
            2
        } else {
            1
        };
        self.out.push(b'\\');
        while digits != 0 {
            digits -= 1;
            self.out.push(b'0' + ((c >> (3 * digits)) & 7));
        }
    }

    /// C: `print_object`, src/print.c (escapeflag = prin1 vs princ).
    fn print_object(&mut self, start: LispObject, escapeflag: bool) {
        let base_sp = self.stack.len();
        let mut obj = start;

        'print_obj: loop {
            // C: circularity detection without print-circle: scan the
            // ancestor stack (`being_printed[0..print_depth]`).
            if self.depth >= PRINT_CIRCLE {
                // C: error(); becomes a Lisp signal in Phase 2.
                panic!("Apparently circular structure being printed");
            }
            let mut backref = None;
            for i in 0..self.depth {
                if self.being_printed[i] == obj {
                    backref = Some(i);
                    break;
                }
            }

            if let Some(i) = backref {
                self.print_str(&format!("#{i}"));
                // goto next_obj (no depth change)
            } else {
                self.being_printed[self.depth] = obj;
                self.depth += 1;

                match obj.xtype() {
                    LispType::Fixnum => {
                        self.print_str(&obj.xfixnum().to_string());
                        self.depth -= 1;
                    }

                    LispType::Float => {
                        let s = float_to_string(self.heap.float_value(obj));
                        self.print_str(&s);
                        self.depth -= 1;
                    }

                    LispType::String => {
                        self.print_lisp_string(obj, escapeflag);
                        self.depth -= 1;
                    }

                    LispType::Symbol => {
                        self.print_symbol(obj, escapeflag);
                        self.depth -= 1;
                    }

                    LispType::Cons => {
                        // If deeper than spec'd depth, print placeholder.
                        if self.flags.level.is_some_and(|lvl| self.depth as i64 > lvl) {
                            self.print_str("...");
                            self.depth -= 1;
                        } else if self.quoted_form(obj, Qquote) {
                            self.printchar('\'' as u32);
                            obj = self.cadr(obj);
                            self.depth -= 1; // C: tail recursion
                            continue 'print_obj;
                        } else if self.quoted_form(obj, Qfunction) {
                            self.print_str("#'");
                            obj = self.cadr(obj);
                            self.depth -= 1; // C: tail recursion
                            continue 'print_obj;
                        } else if self.quoted_form(obj, Qbackquote) {
                            self.printchar('`' as u32);
                            self.new_backquote_output += 1;
                            let inner = self.cadr(obj);
                            self.print_object(inner, escapeflag);
                            self.new_backquote_output -= 1;
                            self.depth -= 1;
                        } else if (self.quoted_form(obj, Qcomma)
                            || self.quoted_form(obj, Qcomma_at))
                            && self.new_backquote_output > 0
                        {
                            let head = self.heap.car(obj);
                            self.print_object(head, false);
                            self.new_backquote_output -= 1;
                            let inner = self.cadr(obj);
                            self.print_object(inner, escapeflag);
                            self.new_backquote_output += 1;
                            self.depth -= 1;
                        } else {
                            self.printchar('(' as u32);
                            // Negative print-length is treated like nil.
                            let maxlen = match self.flags.length {
                                Some(l) if l >= 0 => l,
                                _ => i64::MAX,
                            };
                            if maxlen == 0 {
                                self.print_str("...)");
                                self.depth -= 1;
                            } else {
                                // Frame keeps its +1 depth until popped.
                                self.stack.push(PE::List {
                                    last: obj,
                                    maxlen,
                                    tortoise: obj,
                                    n: 2,
                                    m: 2,
                                    tortoise_idx: 0,
                                });
                                obj = self.heap.car(obj);
                                continue 'print_obj;
                            }
                        }
                    }

                    LispType::Vectorlike => {
                        enum Kind {
                            /// size, opening bracket, closing bracket
                            Vector(usize, &'static str, &'static str),
                            Obarray(usize),
                            Subr(&'static str),
                            Bignum(String),
                            /// test name, weakness, purecopy, count
                            HashTable(LispObject, lisp_core::Weakness, bool, usize),
                            /// size in bits, data bytes
                            BoolVector(usize, Vec<u8>),
                            /// the buffer's name, or None once killed
                            Buffer(Option<LispObject>),
                            /// insertion type; (position, buffer name) if attached
                            Marker(bool, Option<(usize, LispObject)>),
                            /// depth, min_char, slot count (incl. the header word)
                            SubCharTable(usize, u32, usize),
                        }
                        let kind = match self.heap.vectorlike(obj) {
                            // C: print_stack_push_vector ("[", "]", ...)
                            Vectorlike::Normal(v) => Kind::Vector(v.len(), "[", "]"),
                            // C: PVEC_RECORD → ("#s(", ")")
                            Vectorlike::Record(v) => Kind::Vector(v.len(), "#s(", ")"),
                            // C: PVEC_CLOSURE → ("#[", "]")
                            Vectorlike::Closure(v) => Kind::Vector(v.len(), "#[", "]"),
                            Vectorlike::Obarray(o) => Kind::Obarray(o.count()),
                            Vectorlike::Subr(s) => Kind::Subr(s.name),
                            // C: print_bignum — decimal digits.
                            Vectorlike::Bignum(b) => Kind::Bignum(b.to_string()),
                            Vectorlike::HashTable(h) => Kind::HashTable(
                                h.test.name,
                                h.weakness,
                                h.purecopy,
                                h.count as usize,
                            ),
                            Vectorlike::BoolVector(bv) => {
                                Kind::BoolVector(bv.size, bv.data.clone())
                            }
                            Vectorlike::Buffer(b) => Kind::Buffer(if b.is_live() {
                                Some(b.bvar(lisp_core::BufferSlot::Name))
                            } else {
                                None
                            }),
                            Vectorlike::Marker(m) => Kind::Marker(
                                m.insertion_type,
                                m.buffer.map(|buf| {
                                    (
                                        m.charpos.0,
                                        self.heap
                                            .buffer(buf)
                                            .map(|b| b.bvar(lisp_core::BufferSlot::Name))
                                            .unwrap_or(LispObject::NIL),
                                    )
                                }),
                            ),
                            // C: PVEC_CHAR_TABLE → ("#^[", "]") over PVSIZE slots.
                            Vectorlike::CharTable(t) => Kind::Vector(t.nslots(), "#^[", "]"),
                            Vectorlike::SubCharTable(t) => {
                                Kind::SubCharTable(t.depth, t.min_char, t.nslots())
                            }
                        };
                        match kind {
                            Kind::Bignum(s) => {
                                self.print_str(&s);
                                self.depth -= 1;
                            }
                            Kind::BoolVector(size, data) => {
                                self.print_bool_vector(size, &data);
                                self.depth -= 1;
                            }
                            Kind::Buffer(name) => {
                                // C: PVEC_BUFFER in print_vectorlike_unreadable.
                                match name {
                                    None => self.print_str("#<killed buffer>"),
                                    Some(name) if escapeflag => {
                                        self.print_str("#<buffer ");
                                        self.print_object(name, false);
                                        self.printchar('>' as u32);
                                    }
                                    Some(name) => self.print_object(name, false),
                                }
                                self.depth -= 1;
                            }
                            Kind::Marker(insertion_type, at) => {
                                // C: PVEC_MARKER in print_vectorlike_unreadable.
                                self.print_str("#<marker ");
                                if insertion_type {
                                    self.print_str("(moves after insertion) ");
                                }
                                match at {
                                    None => self.print_str("in no buffer"),
                                    Some((pos, name)) => {
                                        self.print_str(&format!("at {pos} in "));
                                        self.print_object(name, false);
                                    }
                                }
                                self.printchar('>' as u32);
                                self.depth -= 1;
                            }
                            Kind::HashTable(test_name, weakness, purecopy, count) => {
                                // C: PVEC_HASH_TABLE in print_object —
                                // a readable `#s(hash-table ...)` form.
                                self.print_str("#s(hash-table");
                                if test_name != Qeql {
                                    self.print_str(" test ");
                                    self.print_symbol(test_name, escapeflag);
                                }
                                if weakness != lisp_core::Weakness::None {
                                    self.print_str(" weakness ");
                                    self.print_symbol(weakness.symbol(), escapeflag);
                                }
                                if purecopy {
                                    self.print_str(" purecopy t");
                                }
                                if count > 0 {
                                    self.print_str(" data (");
                                    // Don't print more elements than the
                                    // specified maximum.
                                    let size = match self.flags.length {
                                        Some(l) if l >= 0 && (l as usize) < count => l as usize,
                                        _ => count,
                                    };
                                    self.stack.push(PE::Hash {
                                        obj,
                                        nobjs: size * 2,
                                        idx: 0,
                                        printed: 0,
                                        truncated: size < count,
                                    });
                                } else {
                                    // Empty table: we can omit the data
                                    // entirely.
                                    self.printchar(')' as u32);
                                    self.depth -= 1;
                                }
                            }
                            Kind::Vector(size, open, close) => {
                                self.print_str(open);
                                let print_size = match self.flags.length {
                                    Some(l) if l >= 0 && (l as usize) < size => l as usize,
                                    _ => size,
                                };
                                // Frame keeps its +1 depth until popped.
                                self.stack.push(PE::Vector {
                                    obj,
                                    idx: 0,
                                    size: print_size,
                                    truncated: print_size < size,
                                    close,
                                });
                                // goto next_obj
                            }
                            // C: PVEC_SUB_CHAR_TABLE — "#^^[" DEPTH MIN_CHAR, then
                            // the contents from SUB_CHAR_TABLE_OFFSET; print-length
                            // counts the header word like any slot.
                            Kind::SubCharTable(depth, min_char, size) => {
                                self.print_str(&format!("#^^[{depth} {min_char}"));
                                let print_size = match self.flags.length {
                                    Some(l) if l >= 0 && (l as usize) < size => l as usize,
                                    _ => size,
                                };
                                self.stack.push(PE::Vector {
                                    obj,
                                    idx: lisp_core::SUB_CHAR_TABLE_OFFSET,
                                    size: print_size,
                                    truncated: print_size < size,
                                    close: "]",
                                });
                            }
                            Kind::Obarray(count) => {
                                // C: print_vectorlike_unreadable, PVEC_OBARRAY.
                                self.print_str(&format!("#<obarray n={count}>"));
                                self.depth -= 1;
                            }
                            Kind::Subr(name) => {
                                // C: print_vectorlike_unreadable, PVEC_SUBR.
                                self.print_str("#<subr ");
                                self.print_str(name);
                                self.print_str(">");
                                self.depth -= 1;
                            }
                        }
                    }
                }
            }

            // C: the `next_obj` label — continuations on the print stack.
            loop {
                if self.stack.len() == base_sp {
                    return;
                }
                let entry = self.stack.pop().unwrap();
                match entry {
                    PE::Rbrac => {
                        self.printchar(')' as u32);
                        self.depth -= 1;
                        // keep unwinding
                    }

                    PE::Vector {
                        obj: vobj,
                        idx,
                        size,
                        truncated,
                        close,
                    } => {
                        if idx >= size {
                            if truncated {
                                if idx > 0 {
                                    self.printchar(' ' as u32);
                                }
                                self.print_str("...");
                            }
                            self.print_str(close);
                            self.depth -= 1;
                            continue; // keep unwinding
                        }
                        if idx > 0 {
                            self.printchar(' ' as u32);
                        }
                        let elem = self.heap.vector_view_ref(vobj, idx);
                        self.stack.push(PE::Vector {
                            obj: vobj,
                            idx: idx + 1,
                            size,
                            truncated,
                            close,
                        });
                        obj = elem;
                        continue 'print_obj;
                    }

                    PE::Hash {
                        obj: hobj,
                        nobjs,
                        mut idx,
                        printed,
                        truncated,
                    } => {
                        if printed >= nobjs {
                            if truncated {
                                if printed > 0 {
                                    self.printchar(' ' as u32);
                                }
                                self.print_str("...");
                            }
                            self.print_str("))");
                            self.depth -= 1;
                            continue; // keep unwinding
                        }
                        if printed > 0 {
                            self.printchar(' ' as u32);
                        }
                        let h = self.heap.hash_table(hobj).expect("hash table");
                        let next = if printed & 1 == 0 {
                            while !h.entry_used(idx) {
                                idx += 1;
                            }
                            h.key(idx as lisp_core::HashIdx)
                        } else {
                            let v = h.value(idx as lisp_core::HashIdx);
                            idx += 1;
                            v
                        };
                        self.stack.push(PE::Hash {
                            obj: hobj,
                            nobjs,
                            idx,
                            printed: printed + 1,
                            truncated,
                        });
                        obj = next;
                        continue 'print_obj;
                    }

                    PE::List {
                        last,
                        mut maxlen,
                        mut tortoise,
                        mut n,
                        mut m,
                        mut tortoise_idx,
                    } => {
                        let next = self.heap.cdr(last);
                        if next.is_nil() {
                            // End of list: print ")".
                            self.printchar(')' as u32);
                            self.depth -= 1;
                            continue; // keep unwinding
                        } else if next.is_cons() {
                            // List continues: print " " ELEM ...
                            self.printchar(' ' as u32);
                            maxlen -= 1;
                            if maxlen <= 0 {
                                self.print_str("...)");
                                self.depth -= 1;
                                continue; // keep unwinding
                            }
                            n -= 1;
                            if n == 0 {
                                // Double tortoise update period; teleport it.
                                tortoise_idx += m as i64;
                                m <<= 1;
                                n = m;
                                tortoise = next;
                            } else if next == tortoise {
                                // Circular list under print-circle nil.
                                self.print_str(&format!(". #{tortoise_idx})"));
                                self.depth -= 1;
                                continue; // keep unwinding
                            }
                            self.stack.push(PE::List {
                                last: next,
                                maxlen,
                                tortoise,
                                n,
                                m,
                                tortoise_idx,
                            });
                            obj = self.heap.car(next);
                            continue 'print_obj;
                        } else {
                            // Non-nil ending: print " . " ELEM ")".
                            self.print_str(" . ");
                            self.stack.push(PE::Rbrac);
                            obj = next;
                            continue 'print_obj;
                        }
                    }
                }
            }
        }
    }

    /// C: the `print_quoted && CONSP (XCDR) && NILP (XCDR (XCDR))` tests.
    fn quoted_form(&self, obj: LispObject, head: LispObject) -> bool {
        if !self.flags.quoted {
            return false;
        }
        if self.heap.car(obj) != head {
            return false;
        }
        let cdr = self.heap.cdr(obj);
        cdr.is_cons() && self.heap.cdr(cdr).is_nil()
    }

    fn cadr(&self, obj: LispObject) -> LispObject {
        self.heap.car(self.heap.cdr(obj))
    }

    /// C: the `Lisp_String` arm of `print_object`.
    fn print_lisp_string(&mut self, obj: LispObject, escapeflag: bool) {
        let s = self.heap.string(obj);
        let multibyte = s.is_multibyte();
        let bytes = s.bytes().to_vec();

        if !escapeflag {
            // C: print_string — contents verbatim.
            if multibyte {
                let mut i = 0;
                while i < bytes.len() {
                    let (c, len) = string_char_and_length(&bytes[i..]);
                    i += len;
                    self.printchar(c);
                }
            } else {
                for &b in &bytes {
                    if b < 0x80 {
                        self.printchar(b as u32);
                    } else {
                        // C: printchar (BYTE8_TO_CHAR (c)).
                        self.printchar(byte8_to_char(b));
                    }
                }
            }
            return;
        }

        // C: a string with intervals prints as #("..." START END PLIST ...).
        let intervals: Vec<(usize, usize, LispObject)> = self.heap.string(obj).intervals().to_vec();
        if !intervals.is_empty() {
            self.print_str("#(");
        }

        self.printchar('"' as u32);
        let mut i = 0;
        // (C's need_nonhex machinery only matters under
        // print-escape-multibyte, default nil and not yet a flag here.)
        while i < bytes.len() {
            let (c, len) = if multibyte {
                string_char_and_length(&bytes[i..])
            } else {
                (bytes[i] as u32, 1)
            };
            i += len;

            let byte8 = multibyte && c > MAX_5_BYTE_CHAR;
            if byte8 || (!multibyte && (0x80..0x100).contains(&c) && self.flags.escape_nonascii) {
                // Raw bytes (and, on request, unibyte non-ASCII) print as
                // octal escapes.
                let b = if byte8 { char_to_byte8(c) } else { c as u8 };
                let next_is_octal = bytes.get(i).is_some_and(|&d| (b'0'..=b'7').contains(&d));
                self.octalout(b, next_is_octal);
            } else if (c == '\n' as u32 || c == 0x0C) && self.flags.escape_newlines {
                self.printchar('\\' as u32);
                self.printchar(if c == '\n' as u32 {
                    'n' as u32
                } else {
                    'f' as u32
                });
            } else if c == '"' as u32 || c == '\\' as u32 {
                self.printchar('\\' as u32);
                self.printchar(c);
            } else if self.flags.escape_control_characters && c < 32 {
                let next_is_octal = bytes.get(i).is_some_and(|&d| (b'0'..=b'7').contains(&d));
                self.octalout(c as u8, next_is_octal);
            } else if !multibyte && (0x80..0x100).contains(&c) {
                // C: printchar (BYTE8_TO_CHAR (c)).
                self.printchar(byte8_to_char(c as u8));
            } else {
                self.printchar(c);
            }
        }
        self.printchar('"' as u32);

        // C: traverse_intervals with print_interval — " BEG END PLIST"
        // per interval (nil plists never occur in our canonical form),
        // then the closing paren.
        if !intervals.is_empty() {
            for (beg, end, plist) in intervals {
                self.print_str(&format!(" {beg} {end} "));
                self.print_object(plist, true);
            }
            self.printchar(')' as u32);
        }
    }

    /// C: `print_bool_vector`, src/print.c — `#&N"bytes"`.
    fn print_bool_vector(&mut self, size: usize, data: &[u8]) {
        let real_size_in_bytes = data.len();
        self.print_str(&format!("#&{size}\""));

        // Don't print more bytes than the specified maximum. Negative
        // values of print-length are invalid. Treat them like a
        // print-length of nil.
        let size_in_bytes = match self.flags.length {
            Some(l) if l >= 0 && (l as usize) < real_size_in_bytes => l as usize,
            _ => real_size_in_bytes,
        };

        for i in 0..size_in_bytes {
            let c = data[i];
            if c == b'\n' && self.flags.escape_newlines {
                self.print_str("\\n");
            } else if c == 0x0C && self.flags.escape_newlines {
                self.print_str("\\f");
            } else if c > 0o177 || (self.flags.escape_control_characters && (c < 0x20 || c == 0x7F))
            {
                // Use octal escapes to avoid encoding issues.
                let next_is_octal = i + 1 < size_in_bytes && (b'0'..=b'7').contains(&data[i + 1]);
                self.octalout(c, next_is_octal);
            } else {
                if c == b'"' || c == b'\\' {
                    self.printchar('\\' as u32);
                }
                self.printchar(c as u32);
            }
        }

        if size_in_bytes < real_size_in_bytes {
            self.print_str(" ...");
        }
        self.printchar('"' as u32);
    }

    /// C: the `Lisp_Symbol` arm of `print_object`.
    fn print_symbol(&mut self, obj: LispObject, escapeflag: bool) {
        let sym = self.heap.symbol(obj);
        let interned_initially = sym.interned == Interned::InternedInInitialObarray;
        let name = self.heap.string(sym.name);
        let multibyte = name.is_multibyte();
        let bytes = name.bytes().to_vec();

        // C: `confusing` — would the name read back as a number, or does
        // it begin with '?' or '.'?
        let signedp = usize::from(matches!(bytes.first(), Some(&b'-') | Some(&b'+')));
        let confusing_number = bytes
            .get(signedp)
            .is_some_and(|&b| b.is_ascii_digit() || b == b'.')
            && crate::read::number_token_length(&bytes) == Some(bytes.len());
        let mut confusing =
            confusing_number || bytes.first() == Some(&b'?') || bytes.first() == Some(&b'.');

        if self.flags.gensym && !interned_initially {
            self.print_str("#:");
        } else if bytes.is_empty() {
            self.print_str("##");
            return;
        }

        let mut i = 0;
        while i < bytes.len() {
            let (c, len) = if multibyte {
                string_char_and_length(&bytes[i..])
            } else {
                (bytes[i] as u32, 1)
            };
            i += len;

            if escapeflag {
                let special = c == '"' as u32
                    || c == '\\' as u32
                    || c == '\'' as u32
                    || c == ';' as u32
                    || c == '#' as u32
                    || c == '(' as u32
                    || c == ')' as u32
                    || c == ',' as u32
                    || c == '`' as u32
                    || c == '[' as u32
                    || c == ']' as u32
                    || c <= 0o40
                    || c == 0xA0;
                if special || confusing {
                    self.printchar('\\' as u32);
                    confusing = false;
                }
            }
            self.printchar(c);
        }
    }
}
