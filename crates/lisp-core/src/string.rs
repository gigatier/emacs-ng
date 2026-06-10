//! C: `struct Lisp_String`, src/lisp.h; string allocation, src/alloc.c.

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
/// `intervals` (text properties) is a Phase 3 field.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct LispString {
    pub(crate) data: Vec<u8>,
    /// C: `u.s.size` — character count.
    pub(crate) nchars: usize,
    /// C: `u.s.size_byte >= 0`.
    pub(crate) multibyte: bool,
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
}
