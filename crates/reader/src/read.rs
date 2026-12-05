//! C: src/lread.c — `read0` and its helpers, pinned at emacs-30.2.
//!
//! This is the explicit-read-stack reader of Emacs 29+: `read0` pushes
//! continuations (`RE_list`, `RE_vector`, `RE_special`, ...) instead of
//! recursing, so arbitrarily deep input cannot overflow the Rust stack
//! either.

use std::collections::{HashMap, HashSet};

use lisp_core::character::{
    CHAR_ALT, CHAR_CTL, CHAR_HYPER, CHAR_META, CHAR_MODIFIER_MASK, CHAR_SHIFT, CHAR_SUPER,
    MAX_UNICODE_CHAR, byte8_to_char, char_byte8_p, char_string, char_to_byte8,
    multibyte_chars_in_text, str_as_unibyte, string_char_and_length,
};
use lisp_core::{
    BOOL_VECTOR_BITS_PER_CHAR, BoolVector, Heap, LispObject, MOST_NEGATIVE_FIXNUM,
    MOST_POSITIVE_FIXNUM, QCpurecopy, QCsize, QCtest, QCweakness, Qbackquote, Qcircular_list,
    Qcomma, Qcomma_at, Qdata, Qerror, Qfunction, Qhash_table, Qlistp, Qnil, Qpurecopy, Qquote,
    Qsymbolp, Qtest, Qweakness, Qwrong_type_argument, bool_vector_bytes,
};

/// C: `enum Lisp_Closure` slot indices, src/lisp.h.
const CLOSURE_ARGLIST: usize = 0;
const CLOSURE_CODE: usize = 1;
const CLOSURE_CONSTANTS: usize = 2;
const CLOSURE_STACK_DEPTH: usize = 3;
const CLOSURE_INTERACTIVE: usize = 5;

/// Reader failures. C signals Lisp conditions (`end-of-file`,
/// `invalid-read-syntax`, `error`); until the Phase 2 condition system
/// exists these are Rust values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// C: `end_of_file_error`.
    EndOfFile,
    /// C: `invalid_syntax` → `invalid-read-syntax`.
    InvalidSyntax(String),
    /// C: `error (...)` inside the reader (bad escapes etc.).
    Error(String),
    /// C: an `xsignal (SYMBOL, DATA)` raised by a primitive the reader
    /// calls (`Fmake_hash_table`, `list_length`, ...): the error symbol
    /// and its data list, already built on the heap.
    Signal(LispObject, LispObject),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::EndOfFile => write!(f, "end-of-file"),
            ReadError::InvalidSyntax(s) => write!(f, "invalid-read-syntax: {s}"),
            ReadError::Error(s) => write!(f, "error: {s}"),
            ReadError::Signal(sym, data) => write!(f, "signal: {sym:?} {data:?}"),
        }
    }
}

type RResult<T> = Result<T, ReadError>;

fn invalid_syntax<T>(s: impl Into<String>) -> RResult<T> {
    Err(ReadError::InvalidSyntax(s.into()))
}

const NO_BREAK_SPACE: u32 = 0xA0;

fn is_dec_digit(c: u32) -> bool {
    (('0' as u32)..=('9' as u32)).contains(&c)
}

/// C: `struct read_stack_entry`, src/lread.c. The vector-flavored C
/// entries accumulate a reversed Lisp list; a `Vec` is equivalent.
enum StackEntry {
    /// C: `RE_list_start`.
    ListStart,
    /// C: `RE_list`.
    List { head: LispObject, tail: LispObject },
    /// C: `RE_list_dot`.
    ListDot { head: LispObject, tail: LispObject },
    /// C: `RE_vector`.
    Vector { elems: Vec<LispObject> },
    /// C: `RE_record` — `#s(...)`.
    Record { elems: Vec<LispObject> },
    /// C: `RE_byte_code` — `#[...]`.
    ByteCode { elems: Vec<LispObject> },
    /// C: `RE_char_table` — `#^[...]`.
    CharTable { elems: Vec<LispObject> },
    /// C: `RE_sub_char_table` — `#^^[...]`.
    SubCharTable { elems: Vec<LispObject> },
    /// C: `RE_string_props` — `#(...)`.
    StringProps { elems: Vec<LispObject> },
    /// C: `RE_special` — quote/function/backquote/comma/comma-at.
    Special { symbol: LispObject },
    /// C: `RE_numbered` — `#N=`.
    Numbered {
        number: i64,
        placeholder: LispObject,
    },
}

/// Streaming reader over a source string.
/// C: a `readcharfun` plus the `read0` entry point.
pub struct Reader<'h, 's> {
    heap: &'h mut Heap,
    input: &'s [u8],
    pos: usize,
    /// C: `read_objects_map` (cleared per top-level `read`).
    objects_map: HashMap<i64, LispObject>,
    /// C: `read_objects_completed`.
    objects_completed: HashSet<LispObject>,
}

/// Read the first form in SRC; returns the object and the byte offset
/// just past it. C: `Fread_from_string`.
pub fn read_from_string(heap: &mut Heap, src: &str) -> RResult<(LispObject, usize)> {
    let mut r = Reader::new(heap, src);
    let obj = r.read()?;
    Ok((obj, r.pos))
}

/// Read the next form of SRC starting at byte offset START, skipping
/// whitespace and comments. Returns the object and the offset just past
/// it, or `None` at end of input. This is the per-form step of C's
/// `readevalloop`, so an evaluator can read and evaluate forms one at a
/// time (later forms may depend on earlier evaluation).
pub fn read_next_form(
    heap: &mut Heap,
    src: &str,
    start: usize,
) -> RResult<Option<(LispObject, usize)>> {
    let mut r = Reader::new(heap, &src[start..]);
    match r.next_form()? {
        None => Ok(None),
        Some(obj) => Ok(Some((obj, start + r.pos))),
    }
}

/// Read every form in SRC (the `readevalloop` skeleton without eval).
pub fn read_all_forms(heap: &mut Heap, src: &str) -> RResult<Vec<LispObject>> {
    let mut forms = Vec::new();
    let mut r = Reader::new(heap, src);
    while let Some(form) = r.next_form()? {
        forms.push(form);
    }
    Ok(forms)
}

impl<'h, 's> Reader<'h, 's> {
    pub fn new(heap: &'h mut Heap, src: &'s str) -> Self {
        Reader {
            heap,
            input: src.as_bytes(),
            pos: 0,
            objects_map: HashMap::new(),
            objects_completed: HashSet::new(),
        }
    }

    /// C: `READCHAR` — decode the next character (the source is
    /// multibyte, like C's file/buffer stream during `load`).
    fn read_char(&mut self) -> Option<u32> {
        if self.pos >= self.input.len() {
            return None;
        }
        let (c, len) = string_char_and_length(&self.input[self.pos..]);
        self.pos += len;
        Some(c)
    }

    /// C: `UNREAD` — push back the last character read.
    fn unread(&mut self, c: Option<u32>) {
        if let Some(c) = c {
            let mut buf = Vec::with_capacity(5);
            char_string(c, &mut buf);
            debug_assert!(self.pos >= buf.len());
            self.pos -= buf.len();
            debug_assert_eq!(&self.input[self.pos..self.pos + buf.len()], &buf[..]);
        }
    }

    /// Read one top-level form, or `None` at end of input.
    /// C: the per-form part of `readevalloop` (whitespace/comment skip +
    /// EOF detection + `read0`).
    pub fn next_form(&mut self) -> RResult<Option<LispObject>> {
        loop {
            match self.read_char() {
                None => return Ok(None),
                Some(c) if c <= 32 || c == NO_BREAK_SPACE => continue,
                Some(b) if b == ';' as u32 => {
                    while let Some(c) = self.read_char() {
                        if c == '\n' as u32 {
                            break;
                        }
                    }
                }
                Some(c) => {
                    self.unread(Some(c));
                    return self.read().map(Some);
                }
            }
        }
    }

    /// C: `read_internal_start` + `read0` — read one object.
    pub fn read(&mut self) -> RResult<LispObject> {
        // C: read_internal_start empties the object maps per call.
        self.objects_map.clear();
        self.objects_completed.clear();
        self.read0()
    }

    /// C: `read0`, src/lread.c.
    fn read0(&mut self) -> RResult<LispObject> {
        let mut stack: Vec<StackEntry> = Vec::new();

        'read_obj: loop {
            let Some(c) = self.read_char() else {
                return Err(ReadError::EndOfFile);
            };

            let mut obj: LispObject;
            match c {
                c if c == '(' as u32 => {
                    stack.push(StackEntry::ListStart);
                    continue 'read_obj;
                }

                c if c == ')' as u32 => match stack.pop() {
                    Some(StackEntry::ListStart) => obj = Qnil,
                    Some(StackEntry::List { head, .. }) => obj = head,
                    Some(StackEntry::Record { elems }) => {
                        obj = self.record_from_list(&elems)?;
                    }
                    Some(StackEntry::StringProps { elems }) => {
                        obj = self.string_props_from_list(&elems)?;
                    }
                    _ => return invalid_syntax(")"),
                },

                c if c == '[' as u32 => {
                    stack.push(StackEntry::Vector { elems: Vec::new() });
                    continue 'read_obj;
                }

                c if c == ']' as u32 => match stack.pop() {
                    Some(StackEntry::Vector { elems }) => {
                        obj = self.heap.make_vector(elems.len(), Qnil);
                        for (i, e) in elems.iter().enumerate() {
                            self.heap.vector_set(obj, i, *e);
                        }
                    }
                    Some(StackEntry::ByteCode { elems }) => {
                        obj = self.bytecode_from_list(elems)?;
                    }
                    Some(StackEntry::CharTable { elems }) => {
                        obj = self.char_table_from_list(&elems)?;
                    }
                    Some(StackEntry::SubCharTable { elems }) => {
                        obj = self.sub_char_table_from_list(&elems)?;
                    }
                    _ => return invalid_syntax("]"),
                },

                c if c == '#' as u32 => {
                    let ch = self.read_char();
                    match ch {
                        Some(q) if q == '\'' as u32 => {
                            // #'X -- (function X)
                            stack.push(StackEntry::Special { symbol: Qfunction });
                            continue 'read_obj;
                        }
                        Some(h) if h == '#' as u32 => {
                            // ## -- the empty symbol
                            obj = self.heap.intern("");
                        }
                        Some(s) if s == 's' as u32 => {
                            // #s(...) -- a record or hash-table
                            let c = self.read_char();
                            if c != Some('(' as u32) {
                                self.unread(c);
                                return invalid_syntax("#s");
                            }
                            stack.push(StackEntry::Record { elems: Vec::new() });
                            continue 'read_obj;
                        }
                        Some(h) if h == '^' as u32 => {
                            // #^[...]  -- char-table
                            // #^^[...] -- sub-char-table
                            let ch = self.read_char();
                            if ch == Some('^' as u32) {
                                let ch = self.read_char();
                                if ch == Some('[' as u32) {
                                    stack.push(StackEntry::SubCharTable { elems: Vec::new() });
                                    continue 'read_obj;
                                }
                                self.unread(ch);
                                return invalid_syntax("#^^");
                            } else if ch == Some('[' as u32) {
                                stack.push(StackEntry::CharTable { elems: Vec::new() });
                                continue 'read_obj;
                            } else {
                                // C: INVALID_SYNTAX_WITH_BUFFER — the
                                // message is the buffered `#^` plus the
                                // offending character.
                                self.unread(ch);
                                let mut msg = String::from("#^");
                                if let Some(c) = ch.and_then(char::from_u32) {
                                    msg.push(c);
                                }
                                return invalid_syntax(msg);
                            }
                        }
                        Some(p) if p == '(' as u32 => {
                            // #(...) -- string with properties
                            stack.push(StackEntry::StringProps { elems: Vec::new() });
                            continue 'read_obj;
                        }
                        Some(b) if b == '[' as u32 => {
                            // #[...] -- byte-code or interpreted closure object
                            stack.push(StackEntry::ByteCode { elems: Vec::new() });
                            continue 'read_obj;
                        }
                        Some(a) if a == '&' as u32 => {
                            // #&N"..." -- bool-vector
                            obj = self.read_bool_vector()?;
                        }
                        Some(b) if b == '!' as u32 => {
                            // Shebang: skip the rest of the line.
                            while let Some(c) = self.read_char() {
                                if c == '\n' as u32 {
                                    break;
                                }
                            }
                            continue 'read_obj;
                        }
                        Some(x) if x == 'x' as u32 || x == 'X' as u32 => {
                            obj = self.read_integer(16)?;
                        }
                        Some(o) if o == 'o' as u32 || o == 'O' as u32 => {
                            obj = self.read_integer(8)?;
                        }
                        Some(b) if b == 'b' as u32 || b == 'B' as u32 => {
                            obj = self.read_integer(2)?;
                        }
                        Some(a) if a == '@' as u32 => {
                            return Err(ReadError::Error(
                                "#@COUNT lazy doc strings appear only in .elc files; not ported"
                                    .into(),
                            ));
                        }
                        Some(d) if d == '$' as u32 => {
                            // C: Vload_file_name; we are not inside `load`.
                            obj = Qnil;
                        }
                        Some(co) if co == ':' as u32 => {
                            // #:X -- uninterned symbol
                            let c = self.read_char();
                            if Self::terminates_symbol(c) {
                                self.unread(c);
                                let name = self.heap.make_string("");
                                obj = self.heap.make_symbol(name);
                            } else {
                                obj = self.read_symbol(c.unwrap(), true, false)?;
                            }
                        }
                        Some(u) if u == '_' as u32 => {
                            // #_X -- symbol, never shorthand-transformed
                            let c = self.read_char();
                            if Self::terminates_symbol(c) {
                                self.unread(c);
                                obj = self.heap.intern("");
                            } else {
                                obj = self.read_symbol(c.unwrap(), false, true)?;
                            }
                        }
                        Some(d) if is_dec_digit(d) => {
                            // #N=OBJ, #N#, or #NrDIGITS
                            let mut n: i64 = (d as u8 - b'0') as i64;
                            let after = loop {
                                let c = self.read_char();
                                match c {
                                    Some(d2) if is_dec_digit(d2) => {
                                        n = n
                                            .checked_mul(10)
                                            .and_then(|n| n.checked_add((d2 as u8 - b'0') as i64))
                                            .ok_or_else(|| ReadError::InvalidSyntax("#".into()))?;
                                    }
                                    other => break other,
                                }
                            };
                            match after {
                                Some(r) if r == 'r' as u32 || r == 'R' as u32 => {
                                    // #NrDIGITS -- radix-N integer
                                    if !(2..=36).contains(&n) {
                                        return invalid_syntax(format!("integer, radix {n}"));
                                    }
                                    obj = self.read_integer(n as u32)?;
                                }
                                Some(eq) if eq == '=' as u32 => {
                                    // #N=OBJ
                                    let placeholder = self.heap.cons(Qnil, Qnil);
                                    self.objects_map.insert(n, placeholder);
                                    stack.push(StackEntry::Numbered {
                                        number: n,
                                        placeholder,
                                    });
                                    continue 'read_obj;
                                }
                                Some(h) if h == '#' as u32 => {
                                    // #N#
                                    match self.objects_map.get(&n) {
                                        Some(&o) => obj = o,
                                        None => return invalid_syntax("#"),
                                    }
                                }
                                _ => return invalid_syntax("#"),
                            }
                        }
                        _ => return invalid_syntax("#"),
                    }
                }

                c if c == '?' as u32 => {
                    obj = self.read_char_literal()?;
                }

                c if c == '"' as u32 => {
                    obj = self.read_string_literal()?;
                }

                c if c == '\'' as u32 => {
                    stack.push(StackEntry::Special { symbol: Qquote });
                    continue 'read_obj;
                }

                c if c == '`' as u32 => {
                    stack.push(StackEntry::Special { symbol: Qbackquote });
                    continue 'read_obj;
                }

                c if c == ',' as u32 => {
                    let ch = self.read_char();
                    let sym = if ch == Some('@' as u32) {
                        Qcomma_at
                    } else {
                        self.unread(ch);
                        Qcomma
                    };
                    stack.push(StackEntry::Special { symbol: sym });
                    continue 'read_obj;
                }

                c if c == ';' as u32 => {
                    while let Some(c) = self.read_char() {
                        if c == '\n' as u32 {
                            break;
                        }
                    }
                    continue 'read_obj;
                }

                c => {
                    if c == '.' as u32 {
                        let nch = self.read_char();
                        self.unread(nch);
                        let dot_terminated = match nch {
                            None => true,
                            Some(n) => {
                                n <= 32
                                    || n == NO_BREAK_SPACE
                                    || matches!(
                                        n as u8 as char,
                                        '"' | '\'' | ';' | '(' | '[' | '#' | '?' | '`' | ','
                                    ) && n < 128
                            }
                        };
                        if dot_terminated {
                            if let Some(StackEntry::List { head, tail }) = stack.pop() {
                                stack.push(StackEntry::ListDot { head, tail });
                                continue 'read_obj;
                            }
                            return invalid_syntax(".");
                        }
                        // else: number or symbol starting with a dot
                    }
                    if c <= 32 || c == NO_BREAK_SPACE {
                        continue 'read_obj;
                    }
                    obj = self.read_symbol(c, false, false)?;
                }
            }

            // We have read an object into `obj`; unwind the stack.
            // C: the "while (rdstack.sp > base_sp)" loop of read0.
            loop {
                match stack.pop() {
                    None => return Ok(obj),

                    Some(StackEntry::ListStart) => {
                        let cell = self.heap.cons(obj, Qnil);
                        stack.push(StackEntry::List {
                            head: cell,
                            tail: cell,
                        });
                        continue 'read_obj;
                    }

                    Some(StackEntry::List { head, tail }) => {
                        let cell = self.heap.cons(obj, Qnil);
                        self.heap.set_cdr(tail, cell);
                        stack.push(StackEntry::List { head, tail: cell });
                        continue 'read_obj;
                    }

                    Some(StackEntry::ListDot { head, tail }) => {
                        self.skip_space_and_comments()?;
                        let ch = self.read_char();
                        if ch != Some(')' as u32) {
                            return invalid_syntax("expected )");
                        }
                        self.heap.set_cdr(tail, obj);
                        obj = head;
                        // continue unwinding with the finished list
                    }

                    Some(StackEntry::Vector { mut elems }) => {
                        elems.push(obj);
                        stack.push(StackEntry::Vector { elems });
                        continue 'read_obj;
                    }

                    Some(StackEntry::Record { mut elems }) => {
                        elems.push(obj);
                        stack.push(StackEntry::Record { elems });
                        continue 'read_obj;
                    }

                    Some(StackEntry::ByteCode { mut elems }) => {
                        elems.push(obj);
                        stack.push(StackEntry::ByteCode { elems });
                        continue 'read_obj;
                    }

                    Some(StackEntry::CharTable { mut elems }) => {
                        elems.push(obj);
                        stack.push(StackEntry::CharTable { elems });
                        continue 'read_obj;
                    }

                    Some(StackEntry::SubCharTable { mut elems }) => {
                        elems.push(obj);
                        stack.push(StackEntry::SubCharTable { elems });
                        continue 'read_obj;
                    }

                    Some(StackEntry::StringProps { mut elems }) => {
                        elems.push(obj);
                        stack.push(StackEntry::StringProps { elems });
                        continue 'read_obj;
                    }

                    Some(StackEntry::Special { symbol }) => {
                        let tail = self.heap.cons(obj, Qnil);
                        obj = self.heap.cons(symbol, tail);
                        // continue unwinding
                    }

                    Some(StackEntry::Numbered {
                        number,
                        placeholder,
                    }) => {
                        if obj.is_cons() {
                            if obj == placeholder {
                                // Catch silly games like #1=#1#.
                                return invalid_syntax("nonsensical self-reference");
                            }
                            // Repurpose the placeholder cons as the value;
                            // everything that referenced it is already
                            // correct.
                            let car = self.heap.car(obj);
                            let cdr = self.heap.cdr(obj);
                            self.heap.set_car(placeholder, car);
                            self.heap.set_cdr(placeholder, cdr);
                            self.objects_completed.insert(placeholder);
                            obj = placeholder;
                        } else {
                            if !obj.is_symbol()
                                && !obj.is_fixnum()
                                && !obj.is_float()
                                && !obj.is_string()
                            {
                                self.objects_completed.insert(obj);
                            }
                            self.substitute_object_in_subtree(obj, placeholder);
                            self.objects_map.insert(number, obj);
                        }
                        // continue unwinding
                    }
                }
            }
        }
    }

    /// C: the `RE_record` case of `read0` + `record_from_list`,
    /// src/lread.c (ELEMS already in source order). `#s(hash-table ...)`
    /// goes to `hash_table_from_plist`; everything else is a record whose
    /// slot 0 is the type.
    fn record_from_list(&mut self, elems: &[LispObject]) -> RResult<LispObject> {
        let Some(&first) = elems.first() else {
            return invalid_syntax("#s");
        };
        if first == Qhash_table {
            let plist = self.heap.list(&elems[1..]);
            return self.hash_table_from_plist(plist);
        }
        Ok(self.heap.make_record(elems.to_vec()))
    }

    /// C: `hash_table_from_plist`, src/lread.c — build the table a
    /// `#s(hash-table test T weakness W purecopy P data (K V ...))`
    /// literal denotes, through `Fmake_hash_table` and `Fputhash`.
    ///
    /// Standard tests are hashed here; a user-defined test needs Lisp, so
    /// its pairs are stored frozen and the evaluator inserts them on the
    /// table's first use (C's reader calls the Lisp functions directly).
    fn hash_table_from_plist(&mut self, plist: LispObject) -> RResult<LispObject> {
        let mut params: Vec<LispObject> = Vec::with_capacity(8);
        for (name, keyword) in [
            (Qtest, QCtest),
            (Qweakness, QCweakness),
            (Qpurecopy, QCpurecopy),
        ] {
            let val = self.heap.plist_get(plist, name);
            if !val.is_nil() {
                params.push(keyword);
                params.push(val);
            }
        }
        let data = self.heap.plist_get(plist, Qdata);
        if !(data.is_nil() || data.is_cons()) {
            return Err(ReadError::Error("Hash table data is not a list".into()));
        }
        // C: list_length (data) — CHECK_LIST_END on a dotted tail,
        // circular-list on a cycle.
        let mut it = lisp_core::TailIter::new(data);
        let mut data_len = 0usize;
        while it.step(self.heap).is_some() {
            data_len += 1;
        }
        if it.cycle {
            let d = self.heap.list(&[it.tail]);
            return Err(ReadError::Signal(Qcircular_list, d));
        }
        if !it.tail.is_nil() {
            let d = self.heap.list(&[Qlistp, it.tail]);
            return Err(ReadError::Signal(Qwrong_type_argument, d));
        }
        if data_len & 1 != 0 {
            return Err(ReadError::Error("Hash table data length is odd".into()));
        }
        params.push(QCsize);
        params.push(LispObject::from_fixnum((data_len / 2) as i64));

        // Now use params to make a new hash table and fill it.
        let parser = lisp_core::HashTableArgParser::new(&params);
        let test_name = parser.test();
        let test = match lisp_core::HashTableTest::std_from_name(test_name) {
            Some(t) => t,
            None => match self.heap.get_hash_table_user_test(test_name) {
                Ok(t) => t,
                Err(e) => return Err(self.hash_table_arg_error(e)),
            },
        };
        let table = match parser.finish(&params, test) {
            Ok(t) => t,
            Err(e) => return Err(self.hash_table_arg_error(e)),
        };
        let std = table.test.std.is_some();
        let ht = self.heap.make_hash_table(table);

        let mut data = data;
        while !data.is_nil() {
            let key = self.heap.car(data);
            data = self.heap.cdr(data);
            let val = self.heap.car(data);
            data = self.heap.cdr(data);
            let r = if std {
                self.heap.hash_put_std(ht, key, val)
            } else {
                self.heap.hash_table_mut(ht).unwrap().put_frozen(key, val)
            };
            if let Err(e) = r {
                return Err(self.hash_table_error(e));
            }
        }
        Ok(ht)
    }

    /// C: the `signal_error` / `error` / `CHECK_SYMBOL` exits of
    /// `Fmake_hash_table`, as reader errors.
    fn hash_table_arg_error(&mut self, e: lisp_core::HashTableArgError) -> ReadError {
        use lisp_core::HashTableArgError as E;
        match e {
            E::TestNotSymbol(x) => {
                let d = self.heap.list(&[Qsymbolp, x]);
                ReadError::Signal(Qwrong_type_argument, d)
            }
            E::TooLarge => ReadError::Error("Hash table too large".into()),
            other => {
                let (msg, arg) = other.message();
                let arg = arg.unwrap_or(Qnil);
                // C: signal_error wraps a non-list ARG in a list.
                let tail = if self.heap.proper_list_length(arg).is_some() {
                    arg
                } else {
                    self.heap.list(&[arg])
                };
                let s = self.heap.make_string(msg);
                let d = self.heap.cons(s, tail);
                ReadError::Signal(Qerror, d)
            }
        }
    }

    /// The error exits of the table mechanics, as reader errors.
    fn hash_table_error(&mut self, e: lisp_core::HashTableError) -> ReadError {
        match e {
            lisp_core::HashTableError::TooLarge => ReadError::Error("Hash table too large".into()),
            lisp_core::HashTableError::Equal(lisp_core::EqualError::StackOverflow) => {
                ReadError::Error("Stack overflow in equal".into())
            }
            lisp_core::HashTableError::Equal(lisp_core::EqualError::CircularList(tail)) => {
                let d = self.heap.list(&[tail]);
                ReadError::Signal(Qcircular_list, d)
            }
        }
    }

    /// C: `bytecode_from_rev_list`, src/lread.c (ELEMS already in source
    /// order): validate the `#[...]` slots and build a closure object.
    /// Lazily-loaded (`.elc`-only, pre-Emacs-30) bytecode forms are not
    /// handled since we are never inside `load` of an `.elc`.
    /// C: `char_table_from_rev_list` — `#^[...]` is read like a vector
    /// and retagged; it needs at least `CHAR_TABLE_STANDARD_SLOTS`
    /// elements.
    fn char_table_from_list(&mut self, elems: &[LispObject]) -> RResult<LispObject> {
        if elems.len() < lisp_core::CHAR_TABLE_STANDARD_SLOTS {
            return invalid_syntax("Invalid size char-table");
        }
        Ok(self.heap.make_char_table_from_slots(elems))
    }

    /// C: `sub_char_table_from_rev_list` — `#^^[DEPTH MIN-CHAR ...]`: the
    /// two C integer fields first, then exactly `chartab_size[DEPTH]`
    /// contents. These are `error`s in C, not `invalid-read-syntax`.
    fn sub_char_table_from_list(&mut self, elems: &[LispObject]) -> RResult<LispObject> {
        if elems.len() < 2 {
            return Err(ReadError::Error("Invalid size of sub-char-table".into()));
        }
        let depth = match elems[0].as_fixnum() {
            Some(d) if (1..=3).contains(&d) => d as usize,
            _ => return Err(ReadError::Error("Invalid depth in sub-char-table".into())),
        };
        if lisp_core::CHARTAB_SIZE[depth] != elems.len() - 2 {
            return Err(ReadError::Error("Invalid size in sub-char-table".into()));
        }
        let min_char = match elems[1].as_fixnum() {
            Some(m) if (0..=i64::from(lisp_core::character::MAX_CHAR)).contains(&m) => m as u32,
            _ => {
                return Err(ReadError::Error(
                    "Invalid minimum character in sub-char-table".into(),
                ));
            }
        };
        Ok(self
            .heap
            .make_sub_char_table_from(depth, min_char, elems[2..].to_vec()))
    }

    fn bytecode_from_list(&mut self, mut elems: Vec<LispObject>) -> RResult<LispObject> {
        let size = elems.len();
        let valid = (CLOSURE_STACK_DEPTH..=CLOSURE_INTERACTIVE + 1).contains(&size)
            && {
                let arglist = elems[CLOSURE_ARGLIST];
                arglist.is_fixnum() || arglist.is_cons() || arglist.is_nil()
            }
            && {
                let code = elems[CLOSURE_CODE];
                let constants = elems[CLOSURE_CONSTANTS];
                // Byte-code function.
                (code.is_string()
                    && self.heap.is_plain_vector(constants)
                    && size > CLOSURE_STACK_DEPTH
                    && elems[CLOSURE_STACK_DEPTH].as_fixnum().is_some_and(|n| n >= 0))
                    // Interpreted function.
                    || (code.is_cons() && (constants.is_cons() || constants.is_nil()))
            };
        if !valid {
            return invalid_syntax("Invalid byte-code object");
        }
        let code = elems[CLOSURE_CODE];
        if code.is_string() && self.heap.string(code).is_multibyte() {
            // C: Fstring_as_unibyte — bytecode produced by Emacs <= 20.2
            // was multibyte; convert the raw bytes back.
            let bytes = str_as_unibyte(self.heap.string(code).bytes());
            elems[CLOSURE_CODE] = self.heap.make_unibyte_string(&bytes);
        }
        Ok(self.heap.make_closure(elems))
    }

    /// C: `string_props_from_rev_list`, src/lread.c (our ELEMS is
    /// already in source order): a string followed by (BEG END PLIST)
    /// triples, each applied via `Fset_text_properties` — so triples are
    /// applied first-to-last and later ones override on overlap.
    fn string_props_from_list(&mut self, elems: &[LispObject]) -> RResult<LispObject> {
        let Some((&string, rest)) = elems.split_first() else {
            return invalid_syntax("#");
        };
        if !string.is_string() {
            return invalid_syntax("#");
        }
        if rest.len() % 3 != 0 {
            return invalid_syntax("Invalid string property list");
        }
        for triple in rest.chunks_exact(3) {
            let (beg, end, plist) = (triple[0], triple[1], triple[2]);
            // C: validate_interval_range (CHECK_FIXNUM + bounds).
            let (Some(beg), Some(end)) = (beg.as_fixnum(), end.as_fixnum()) else {
                return Err(ReadError::Error(
                    "wrong-type-argument: text property bounds must be integers".into(),
                ));
            };
            if beg < 0 || end < beg {
                return Err(ReadError::Error(format!("Args out of range: {beg}, {end}")));
            }
            self.heap
                .set_text_properties(string, beg as usize, end as usize, plist)
                .map_err(ReadError::Error)?;
        }
        Ok(string)
    }

    /// C: `skip_space_and_comments`, src/lread.c.
    fn skip_space_and_comments(&mut self) -> RResult<()> {
        loop {
            let mut c = self.read_char();
            if c.map(|c| c == ';' as u32) == Some(true) {
                loop {
                    c = self.read_char();
                    if c.is_none() || c == Some('\n' as u32) {
                        break;
                    }
                }
            }
            match c {
                None => return Err(ReadError::EndOfFile),
                Some(c) if c <= 32 || c == NO_BREAK_SPACE => continue,
                Some(c) => {
                    self.unread(Some(c));
                    return Ok(());
                }
            }
        }
    }

    /// The follower set that ends a `#:`/`#_` prefix with no symbol.
    /// C: the inline checks in read0's `':'` and `'_'` cases.
    fn terminates_symbol(c: Option<u32>) -> bool {
        match c {
            None => true,
            Some(c) => {
                c <= 32
                    || c == NO_BREAK_SPACE
                    || (c < 128
                        && matches!(
                            c as u8 as char,
                            '"' | '\'' | ';' | '#' | '(' | ')' | '[' | ']' | '`' | ','
                        ))
            }
        }
    }

    /// C: the `read_symbol` label of `read0` — token accumulation, then
    /// number-vs-symbol decision, then intern. FIRST_CH has already been
    /// read. (Symbol shorthands are not ported: `Vread_symbol_shorthands`
    /// is file-local reader state that no `-Q` Emacs sets either.)
    fn read_symbol(
        &mut self,
        first_ch: u32,
        uninterned: bool,
        skip_shorthand: bool,
    ) -> RResult<LispObject> {
        let mut buf: Vec<u8> = Vec::with_capacity(32);
        let mut quoted = false;
        let mut c = first_ch;

        loop {
            if c == '\\' as u32 {
                match self.read_char() {
                    None => return Err(ReadError::EndOfFile),
                    Some(escaped) => {
                        c = escaped;
                        quoted = true;
                    }
                }
            }
            // The source is multibyte: accumulate the encoded form.
            char_string(c, &mut buf);

            match self.read_char() {
                None => break,
                Some(next) => {
                    c = next;
                    let terminates = c <= 32
                        || c == NO_BREAK_SPACE
                        || (c < 128
                            && matches!(
                                c as u8 as char,
                                '"' | '\'' | ';' | '#' | '(' | ')' | '[' | ']' | '`' | ','
                            ));
                    if terminates {
                        self.unread(Some(c));
                        break;
                    }
                }
            }
        }

        // Only attempt to parse the token as a number if it starts as one.
        let c0 = buf[0];
        if (c0.is_ascii_digit() || c0 == b'.' || c0 == b'-' || c0 == b'+')
            && !quoted
            && !uninterned
            && !skip_shorthand
        {
            let (result, len) = string_to_number(self.heap, &buf, 10)?;
            if let Some(num) = result
                && len == buf.len()
            {
                return Ok(num);
            }
        }

        let nchars = multibyte_chars_in_text(&buf);
        if uninterned {
            let name = self.heap.make_specified_string(&buf, nchars, true);
            Ok(self.heap.make_symbol(name))
        } else {
            let obarray = self.heap.initial_obarray();
            Ok(self.heap.intern_bytes_in(obarray, &buf, nchars, true))
        }
    }

    /// C: `read_integer`, src/lread.c — `#x`/`#o`/`#b`/`#Nr` bodies.
    fn read_integer(&mut self, radix: u32) -> RResult<LispObject> {
        let mut buf: Vec<u8> = Vec::new();
        // 1 if valid, 0 if not, -1 if incomplete.
        let mut valid: i32 = -1;

        let mut c = self.read_char();
        if c == Some('-' as u32) || c == Some('+' as u32) {
            buf.push(c.unwrap() as u8);
            c = self.read_char();
        }

        if c == Some('0' as u32) {
            buf.push(b'0');
            valid = 1;
            // Skip redundant leading zeros.
            while c == Some('0' as u32) {
                c = self.read_char();
            }
        }

        loop {
            let digit = match c {
                Some(ch) => digit_to_number(ch, radix),
                None => -2,
            };
            if digit == -2 {
                break;
            }
            if digit == -1 {
                valid = 0;
            }
            if valid < 0 {
                valid = 1;
            }
            // (c < 128 here: only ASCII can be a digit candidate)
            buf.push(c.unwrap() as u8);
            c = self.read_char();
        }
        self.unread(c);

        if valid != 1 {
            return invalid_syntax(format!("integer, radix {radix}"));
        }
        let (result, _len) = string_to_number(self.heap, &buf, radix)?;
        result.ok_or_else(|| ReadError::InvalidSyntax(format!("integer, radix {radix}")))
    }

    /// C: `read_char_literal`, src/lread.c — `?` syntax.
    fn read_char_literal(&mut self) -> RResult<LispObject> {
        let Some(ch) = self.read_char() else {
            return Err(ReadError::EndOfFile);
        };

        // `(list ? x)` style: a literal SPC or TAB stands for itself.
        if ch == ' ' as u32 || ch == '\t' as u32 {
            return Ok(LispObject::from_fixnum(ch as i64));
        }
        // (C also records unescaped ( ) [ ] " ; literals for byte-compiler
        // warnings via Vlread_unescaped_character_literals; that is
        // load-time bookkeeping with no effect on the result.)

        let mut ch = ch;
        if ch == '\\' as u32 {
            let next = self.read_char();
            ch = self.read_char_escape(next)?;
        }

        let modifiers = ch & CHAR_MODIFIER_MASK;
        let mut base = ch & !CHAR_MODIFIER_MASK;
        if char_byte8_p(base) {
            base = char_to_byte8(base) as u32;
        }
        let ch = base | modifiers;

        let nch = self.read_char();
        self.unread(nch);
        let ok = match nch {
            None => true,
            Some(n) => {
                n <= 32
                    || (n < 128
                        && matches!(
                            n as u8 as char,
                            '"' | '\'' | ';' | '(' | ')' | '[' | ']' | '#' | '?' | '`' | ',' | '.'
                        ))
            }
        };
        if ok {
            Ok(LispObject::from_fixnum(ch as i64))
        } else {
            invalid_syntax("?")
        }
    }

    /// C: `read_char_escape`, src/lread.c. NEXT_CHAR is the character
    /// after the backslash. Returns a character possibly carrying
    /// modifier bits.
    fn read_char_escape(&mut self, next_char: Option<u32>) -> RResult<u32> {
        let mut modifiers: u32 = 0;
        let mut ncontrol: usize = 0;
        let mut next_char = next_char;

        let chr: u32 = 'again: loop {
            let Some(c) = next_char else {
                return Err(ReadError::EndOfFile);
            };
            match c {
                c if c == 'a' as u32 => break 7,
                c if c == 'b' as u32 => break 8,
                c if c == 'd' as u32 => break 127,
                c if c == 'e' as u32 => break 27,
                c if c == 'f' as u32 => break 12,
                c if c == 'n' as u32 => break b'\n' as u32,
                c if c == 'r' as u32 => break b'\r' as u32,
                c if c == 't' as u32 => break b'\t' as u32,
                c if c == 'v' as u32 => break 11,

                c if c == '\n' as u32 => {
                    return Err(ReadError::Error(
                        "Invalid escape char syntax: \\<newline>".into(),
                    ));
                }

                // \M-x etc.: modifier chains like \M-\S-\A-\H-\s-\C-q.
                c if c == 'M' as u32
                    || c == 'S' as u32
                    || c == 'H' as u32
                    || c == 'A' as u32
                    || c == 's' as u32 =>
                {
                    let m = match c as u8 {
                        b'M' => CHAR_META,
                        b'S' => CHAR_SHIFT,
                        b'H' => CHAR_HYPER,
                        b'A' => CHAR_ALT,
                        _ => CHAR_SUPER,
                    };
                    let c1 = self.read_char();
                    if c1 != Some('-' as u32) {
                        if c == 's' as u32 {
                            // \s not followed by a hyphen is SPC.
                            self.unread(c1);
                            break ' ' as u32;
                        }
                        return Err(ReadError::Error(format!(
                            "Invalid escape char syntax: \\{} not followed by -",
                            c as u8 as char
                        )));
                    }
                    modifiers |= m;
                    let c1 = self.read_char();
                    if c1 == Some('\\' as u32) {
                        next_char = self.read_char();
                        continue 'again;
                    }
                    let Some(c1) = c1 else {
                        return Err(ReadError::EndOfFile);
                    };
                    break c1;
                }

                // \C-x and \^x: count control applications.
                c if c == 'C' as u32 || c == '^' as u32 => {
                    if c == 'C' as u32 {
                        let c1 = self.read_char();
                        if c1 != Some('-' as u32) {
                            return Err(ReadError::Error(
                                "Invalid escape char syntax: \\C not followed by -".into(),
                            ));
                        }
                    }
                    ncontrol += 1;
                    let c1 = self.read_char();
                    if c1 == Some('\\' as u32) {
                        next_char = self.read_char();
                        continue 'again;
                    }
                    let Some(c1) = c1 else {
                        return Err(ReadError::EndOfFile);
                    };
                    break c1;
                }

                // 1-3 octal digits; 0x80..0xFF are raw bytes.
                c if (('0' as u32)..=('7' as u32)).contains(&c) => {
                    let mut i = c - '0' as u32;
                    let mut count = 0;
                    while count < 2 {
                        match self.read_char() {
                            Some(d) if (('0' as u32)..=('7' as u32)).contains(&d) => {
                                i = (i << 3) + (d - '0' as u32);
                                count += 1;
                            }
                            other => {
                                self.unread(other);
                                break;
                            }
                        }
                    }
                    if (0x80..0x100).contains(&i) {
                        i = byte8_to_char(i as u8);
                    }
                    break i;
                }

                // \xHH...: hex, may encode modifiers; 2-digit 80..FF are
                // raw bytes.
                c if c == 'x' as u32 => {
                    let mut i: u32 = 0;
                    let mut count = 0usize;
                    loop {
                        let c = self.read_char();
                        let digit = c.and_then(char::from_u32).and_then(|c| c.to_digit(16));
                        match digit {
                            None => {
                                self.unread(c);
                                break;
                            }
                            Some(d) => {
                                i = (i << 4) + d;
                                if i > (CHAR_META | (CHAR_META - 1)) {
                                    return Err(ReadError::Error(format!(
                                        "Hex character out of range: \\x{i:x}..."
                                    )));
                                }
                                count += usize::from(count < 3);
                            }
                        }
                    }
                    if count == 0 {
                        return Err(ReadError::Error(
                            "Invalid escape char syntax: \\x not followed by hex digit".into(),
                        ));
                    }
                    if count < 3 && i >= 0x80 {
                        i = byte8_to_char(i as u8);
                    }
                    modifiers |= i & CHAR_MODIFIER_MASK;
                    break i & !CHAR_MODIFIER_MASK;
                }

                // \UHHHHHHHH and \uHHHH.
                c if c == 'U' as u32 || c == 'u' as u32 => {
                    let unicode_hex_count = if c == 'U' as u32 { 8 } else { 4 };
                    let mut i: u32 = 0;
                    for _ in 0..unicode_hex_count {
                        let c = self.read_char();
                        let digit = c.and_then(char::from_u32).and_then(|c| c.to_digit(16));
                        match digit {
                            None => {
                                return Err(ReadError::Error(
                                    "Non-hex character used for Unicode escape".into(),
                                ));
                            }
                            Some(d) => i = (i << 4) + d,
                        }
                    }
                    if i > 0x10FFFF {
                        return Err(ReadError::Error(format!("Non-Unicode character: 0x{i:x}")));
                    }
                    break i;
                }

                // \N{...}: named or U+XXXX character.
                c if c == 'N' as u32 => {
                    let c = self.read_char();
                    if c != Some('{' as u32) {
                        return invalid_syntax("Expected opening brace after \\N");
                    }
                    let mut name = String::new();
                    let mut whitespace = false;
                    loop {
                        let Some(c) = self.read_char() else {
                            return Err(ReadError::EndOfFile);
                        };
                        if c == '}' as u32 {
                            break;
                        }
                        if c >= 0x80 {
                            return invalid_syntax(format!(
                                "Invalid character U+{c:04X} in character name"
                            ));
                        }
                        let mut c = c as u8 as char;
                        if c.is_ascii_whitespace() {
                            if whitespace {
                                continue;
                            }
                            c = ' ';
                            whitespace = true;
                        } else {
                            whitespace = false;
                        }
                        name.push(c);
                        if name.len() > 200 {
                            return invalid_syntax("Character name too long");
                        }
                    }
                    if name.is_empty() {
                        return invalid_syntax("Empty character name");
                    }
                    // C: character_name_to_code — the U+XXXX form needs no
                    // name table.
                    if let Some(hex) = name.strip_prefix("U+") {
                        let code = u32::from_str_radix(hex, 16).map_err(|_| {
                            ReadError::Error(format!("Invalid character name: {name}"))
                        })?;
                        if code > MAX_UNICODE_CHAR {
                            return Err(ReadError::Error(format!(
                                "Invalid character name: {name}"
                            )));
                        }
                        break code;
                    }
                    return Err(ReadError::Error(format!(
                        "\\N{{{name}}}: Unicode name lookup not yet ported (needs the \
                         char-name table from loadup; see PROGRESS.md)"
                    )));
                }

                c => break c,
            }
        };

        // Apply control modifiers.
        let mut chr = chr;
        debug_assert!(chr < (1 << 22));
        for _ in 0..ncontrol {
            if (('@' as u32)..=('_' as u32)).contains(&chr)
                || (('a' as u32)..=('z' as u32)).contains(&chr)
            {
                chr &= 0x1F;
            } else if chr == '?' as u32 {
                chr = 127;
            } else {
                modifiers |= CHAR_CTL;
            }
        }

        Ok(chr | modifiers)
    }

    /// C: `read_bool_vector`, src/lread.c — the `N"..."` after `#&`.
    fn read_bool_vector(&mut self) -> RResult<LispObject> {
        let mut length: usize = 0;
        loop {
            let c = self.read_char();
            match c {
                Some(d) if (b'0' as u32..=b'9' as u32).contains(&d) => {
                    // C: ckd_mul / ckd_add overflow → invalid_syntax ("#&").
                    length = match length
                        .checked_mul(10)
                        .and_then(|l| l.checked_add((d - b'0' as u32) as usize))
                    {
                        Some(l) if l <= i64::MAX as usize => l,
                        _ => return invalid_syntax("#&"),
                    };
                }
                Some(q) if q == '"' as u32 => break,
                _ => return invalid_syntax("#&"),
            }
        }

        let size_in_chars = bool_vector_bytes(length);
        let str = self.read_string_literal()?;
        let (multibyte, schars, bytes) = {
            let st = self.heap.string(str);
            (st.is_multibyte(), st.nchars(), st.bytes().to_vec())
        };
        // We used to print 1 char too many when the number of bits was a
        // multiple of 8. Accept such input in case it came from an old
        // version.
        if multibyte
            || !(size_in_chars == schars
                || (schars > 0 && length == (schars - 1) * BOOL_VECTOR_BITS_PER_CHAR))
        {
            return invalid_syntax("#&...");
        }

        let mut bv = BoolVector::new(length);
        bv.data.copy_from_slice(&bytes[..size_in_chars]);
        // Clear the extraneous bits in the last byte.
        if length != size_in_chars * BOOL_VECTOR_BITS_PER_CHAR {
            bv.data[size_in_chars - 1] &=
                ((1u32 << (length % BOOL_VECTOR_BITS_PER_CHAR)) - 1) as u8;
        }
        Ok(self.heap.make_bool_vector(bv))
    }

    /// C: `read_string_literal`, src/lread.c.
    fn read_string_literal(&mut self) -> RResult<LispObject> {
        let mut buf: Vec<u8> = Vec::with_capacity(64);
        let mut nchars: usize = 0;
        let mut force_multibyte = false;
        let mut force_singlebyte = false;

        loop {
            let Some(mut ch) = self.read_char() else {
                return Err(ReadError::EndOfFile);
            };
            if ch == '"' as u32 {
                break;
            }

            if ch == '\\' as u32 {
                let c = self.read_char();
                match c {
                    // `\s` is always a space in strings.
                    Some(s) if s == 's' as u32 => ch = ' ' as u32,
                    // `\SPC` and `\LF` generate no characters at all.
                    Some(sp) if sp == ' ' as u32 || sp == '\n' as u32 => continue,
                    other => ch = self.read_char_escape(other)?,
                }

                let mut modifiers = ch & CHAR_MODIFIER_MASK;
                ch &= !CHAR_MODIFIER_MASK;

                if char_byte8_p(ch) {
                    force_singlebyte = true;
                } else if ch >= 0x80 {
                    force_multibyte = true;
                } else {
                    // ASCII: resolve modifiers the way strings do.
                    if modifiers == CHAR_CTL && ch == ' ' as u32 {
                        ch = 0;
                        modifiers = 0;
                    }
                    if modifiers & CHAR_SHIFT != 0 {
                        // Shift is valid only with [A-Za-z].
                        if (('A' as u32)..=('Z' as u32)).contains(&ch) {
                            modifiers &= !CHAR_SHIFT;
                        } else if (('a' as u32)..=('z' as u32)).contains(&ch) {
                            ch -= 'a' as u32 - 'A' as u32;
                            modifiers &= !CHAR_SHIFT;
                        }
                    }
                    if modifiers & CHAR_META != 0 {
                        // Move the meta bit to the right place for a string.
                        modifiers &= !CHAR_META;
                        ch = byte8_to_char((ch | 0x80) as u8);
                        force_singlebyte = true;
                    }
                }
                if modifiers != 0 {
                    return invalid_syntax("Invalid modifier in string");
                }
                char_string(ch, &mut buf);
            } else {
                char_string(ch, &mut buf);
                if char_byte8_p(ch) {
                    force_singlebyte = true;
                } else if ch >= 0x80 {
                    force_multibyte = true;
                }
            }
            nchars += 1;
        }

        if !force_multibyte && force_singlebyte {
            // Raw 8-bit bytes and no multibyte forms: convert to unibyte.
            buf = str_as_unibyte(&buf);
            nchars = buf.len();
        }

        let multibyte = force_multibyte || buf.len() != nchars;
        Ok(self.heap.make_specified_string(&buf, nchars, multibyte))
    }

    /// C: `Flread__substitute_object_in_subtree` +
    /// `substitute_object_recurse`, src/lread.c — replace PLACEHOLDER
    /// with OBJECT everywhere inside OBJECT.
    fn substitute_object_in_subtree(&mut self, object: LispObject, placeholder: LispObject) {
        let mut seen: HashSet<LispObject> = HashSet::new();
        self.substitute_recurse(object, placeholder, object, &mut seen);
    }

    fn substitute_recurse(
        &mut self,
        object: LispObject,
        placeholder: LispObject,
        subtree: LispObject,
        seen: &mut HashSet<LispObject>,
    ) -> LispObject {
        if subtree == placeholder {
            return object;
        }
        if subtree.is_symbol() || subtree.is_fixnum() || subtree.is_float() || subtree.is_string() {
            return subtree;
        }
        if seen.contains(&subtree) {
            return subtree;
        }
        if self.objects_completed.contains(&subtree) {
            seen.insert(subtree);
        }

        if subtree.is_cons() {
            let car = self.heap.car(subtree);
            let new_car = self.substitute_recurse(object, placeholder, car, seen);
            self.heap.set_car(subtree, new_car);
            let cdr = self.heap.cdr(subtree);
            let new_cdr = self.substitute_recurse(object, placeholder, cdr, seen);
            self.heap.set_cdr(subtree, new_cdr);
        } else if let Some(len) = self.heap.vector_view_len(subtree) {
            // Vectors, records, closures, char-tables and sub-char-tables
            // (C: PVSIZE); other pseudovectors have no Lisp-indexable
            // slots. C starts a sub-char-table at index 2 — one past its
            // first Lisp slot — and so do we.
            let start = if self.heap.is_sub_char_table(subtree) {
                2
            } else {
                0
            };
            for i in start..len {
                let elt = self.heap.vector_view_ref(subtree, i);
                let new = self.substitute_recurse(object, placeholder, elt, seen);
                self.heap.vector_view_set(subtree, i, new);
            }
        }
        subtree
    }
}

/// C: `digit_to_number`, src/lread.c — the digit value, -1 if out of
/// range for BASE, -2 if not a digit at all.
fn digit_to_number(character: u32, base: u32) -> i32 {
    let digit = match character {
        c if (('0' as u32)..=('9' as u32)).contains(&c) => c - '0' as u32,
        c if (('a' as u32)..=('z' as u32)).contains(&c) => c - 'a' as u32 + 10,
        c if (('A' as u32)..=('Z' as u32)).contains(&c) => c - 'A' as u32 + 10,
        _ => return -2,
    };
    if digit < base { digit as i32 } else { -1 }
}

const INTOVERFLOW: u32 = 1;
const LEAD_INT: u32 = 2;
const TRAIL_INT: u32 = 4;
const E_EXP: u32 = 16;

/// The scanning core of C's `string_to_number`, shared with the
/// printer's symbol-name "confusing" check.
struct NumScan {
    state: u32,
    len: usize,
    n: u64,
    negative: bool,
    signedp: usize,
    /// Set when the exponent was `+INF` or `+NaN`.
    value_override: Option<f64>,
}

impl NumScan {
    fn float_syntax(&self, base: u32) -> bool {
        base == 10
            && ((self.state & TRAIL_INT != 0)
                || (self.state & LEAD_INT != 0 && self.state & E_EXP != 0))
    }
}

fn scan_number(string: &[u8], base: u32) -> NumScan {
    let mut cp = 0usize;
    let mut value_override: Option<f64> = None;

    let negative = string.first() == Some(&b'-');
    let positive = string.first() == Some(&b'+');
    let signedp = usize::from(negative | positive);
    cp += signedp;

    let mut state: u32 = 0;
    let at = |i: usize| -> u32 {
        string.get(i).map_or(0, |&b| b as u32) // '\0' sentinel like C
    };

    let leading_digit = digit_to_number(at(cp), base);
    let mut n: u64 = if leading_digit >= 0 {
        leading_digit as u64
    } else {
        0
    };
    if leading_digit >= 0 {
        state |= LEAD_INT;
        loop {
            cp += 1;
            let digit = digit_to_number(at(cp), base);
            if digit < 0 {
                break;
            }
            let (m, o1) = n.overflowing_mul(base as u64);
            if o1 {
                state |= INTOVERFLOW;
            }
            let (a, o2) = m.overflowing_add(digit as u64);
            if o2 {
                state |= INTOVERFLOW;
            }
            n = a;
        }
    }
    if at(cp) == '.' as u32 {
        cp += 1;
    }

    if base == 10 {
        if is_dec_digit(at(cp)) {
            state |= TRAIL_INT;
            while is_dec_digit(at(cp)) {
                cp += 1;
            }
        }
        if at(cp) == 'e' as u32 || at(cp) == 'E' as u32 {
            let ecp = cp;
            cp += 1;
            if at(cp) == '+' as u32 || at(cp) == '-' as u32 {
                cp += 1;
            }
            if is_dec_digit(at(cp)) {
                state |= E_EXP;
                while is_dec_digit(at(cp)) {
                    cp += 1;
                }
            } else if at(cp - 1) == '+' as u32
                && at(cp) == 'I' as u32
                && at(cp + 1) == 'N' as u32
                && at(cp + 2) == 'F' as u32
            {
                state |= E_EXP;
                cp += 3;
                value_override = Some(f64::INFINITY);
            } else if at(cp - 1) == '+' as u32
                && at(cp) == 'N' as u32
                && at(cp + 1) == 'a' as u32
                && at(cp + 2) == 'N' as u32
            {
                state |= E_EXP;
                cp += 3;
                // C: NaN with the integer part as payload (mantissa0/1).
                let payload = n & 0x0007_FFFF_FFFF_FFFF;
                value_override = Some(f64::from_bits(0x7FF8_0000_0000_0000 | payload));
            } else {
                cp = ecp;
            }
        }
    }

    NumScan {
        state,
        len: cp,
        n,
        negative,
        signedp,
        value_override,
    }
}

/// Length of the prefix of BYTES that `string_to_number` (base 10) would
/// accept as a number, or None for non-numbers. Heap-free; used for
/// print.c's symbol `confusing` test.
pub(crate) fn number_token_length(bytes: &[u8]) -> Option<usize> {
    let scan = scan_number(bytes, 10);
    if scan.float_syntax(10) || scan.state & LEAD_INT != 0 {
        Some(scan.len)
    } else {
        None
    }
}

/// C: `string_to_number`, src/lread.c. Returns (object-or-None, length
/// consumed); None mirrors C's nil for invalid syntax. Errors only for
/// out-of-fixnum integers (C would make a bignum; Phase 2).
pub fn string_to_number(
    heap: &mut Heap,
    string: &[u8],
    base: u32,
) -> RResult<(Option<LispObject>, usize)> {
    let scan = scan_number(string, base);
    let len = scan.len;

    if scan.float_syntax(base) {
        let value = match scan.value_override {
            Some(v) => v,
            None => {
                // C: value = atof (string + signedp). Everything in
                // string[signedp..len] is valid float syntax by
                // construction.
                let s = std::str::from_utf8(&string[scan.signedp..len]).unwrap();
                s.parse::<f64>().unwrap()
            }
        };
        let value = if scan.negative { -value } else { value };
        return Ok((Some(heap.make_float(value)), len));
    }

    if scan.state & LEAD_INT == 0 {
        return Ok((None, len)); // invalid syntax
    }
    // Fast path if the integer (sans sign) fits in uintmax_t.
    if scan.state & INTOVERFLOW == 0 {
        let n = scan.n;
        if !scan.negative {
            if n <= MOST_POSITIVE_FIXNUM as u64 {
                return Ok((Some(LispObject::from_fixnum(n as i64)), len));
            }
        } else if n <= (-(MOST_NEGATIVE_FIXNUM as i128)) as u64 {
            return Ok((Some(LispObject::from_fixnum((-(n as i128)) as i64)), len));
        }
    }
    // C: trim any leading "+" and trailing nondigits, then return a
    // bignum (make_bignum_str); the digits are the LEAD_INT run.
    let positive = string.first() == Some(&b'+');
    let mut digits_end = scan.signedp;
    while digits_end < string.len() && digit_to_number(string[digits_end] as u32, base) >= 0 {
        digits_end += 1;
    }
    let digits = &string[usize::from(positive)..digits_end];
    match heap.make_integer_from_digits(digits, base) {
        Some(obj) => Ok((Some(obj), len)),
        None => Err(ReadError::Error("Invalid integer syntax".into())),
    }
}
