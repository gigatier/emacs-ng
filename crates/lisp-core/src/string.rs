//! C: `struct Lisp_String`, src/lisp.h; string allocation, src/alloc.c.

use crate::object::LispObject;

/// C: `struct Lisp_String`, src/lisp.h.
///
/// C stores `size` (chars), `size_byte` (bytes; negative means unibyte)
/// and a byte pointer. We store the bytes inline plus an explicit
/// multibyte flag.
///
/// Multibyte strings hold text in Emacs's internal encoding, a superset
/// of UTF-8 (raw bytes and codepoints beyond Unicode use extended
/// sequences). Phase 0 only stores bytes + char count; the
/// encoding/decoding primitives (src/character.c) arrive with the Phase 1
/// reader, which needs them first.
///
/// Text properties: C attaches an interval tree (`src/intervals.c`) to
/// strings. Until the real tree arrives in Phase 3, `props` is a sorted,
/// non-overlapping list of `(start_char, end_char, plist)` with non-nil
/// plists — exactly the canonical form the reader's `#(...)` syntax and
/// the printer need. Emacs never merges adjacent intervals here, even
/// for `eq` plists (oracle-verified), so this representation is faithful
/// for read/print purposes.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct LispString {
    pub(crate) data: Vec<u8>,
    /// C: `u.s.size` — character count.
    pub(crate) nchars: usize,
    /// C: `u.s.size_byte >= 0`.
    pub(crate) multibyte: bool,
    /// C: `u.s.intervals` (minimal stand-in; see type docs).
    pub(crate) props: Vec<(usize, usize, LispObject)>,
}

impl LispString {
    /// C: `SBYTES`, src/lisp.h.
    pub fn nbytes(&self) -> usize {
        self.data.len()
    }

    /// C: `SCHARS`, src/lisp.h.
    pub fn nchars(&self) -> usize {
        self.nchars
    }

    /// C: `STRING_MULTIBYTE`, src/lisp.h.
    pub fn is_multibyte(&self) -> bool {
        self.multibyte
    }

    /// C: `SDATA`, src/lisp.h.
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// C: `string_intervals` non-null. See the type docs.
    pub fn intervals(&self) -> &[(usize, usize, LispObject)] {
        &self.props
    }
}
