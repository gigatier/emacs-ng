//! C: `struct Lisp_Marker`, src/lisp.h — a position in a buffer that
//! follows insertions and deletions (src/marker.c).

use crate::buffer::{BytePos, CharPos};
use crate::heap::Heap;
use crate::object::{LispObject, VectorIdx};
use crate::vector::Vectorlike;

/// C: `struct Lisp_Marker`.
///
/// In C a marker also carries `next`, the link of its buffer's marker
/// chain; here the chain is the buffer's `markers` list (see
/// [`crate::buffer::BufferText::markers`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker {
    /// C: `buffer` — the buffer this marker points into; `None` when it
    /// points nowhere (C: a null pointer).
    pub buffer: Option<LispObject>,
    /// C: `charpos` — the character position.
    pub charpos: CharPos,
    /// C: `bytepos` — the byte position.
    pub bytepos: BytePos,
    /// C: `insertion_type` — does the marker advance over text inserted
    /// at its position?
    pub insertion_type: bool,
    /// C: `need_adjustment` — for `transpose-regions`.
    pub need_adjustment: bool,
}

impl Default for Marker {
    /// C: `Fmake_marker` — points nowhere.
    fn default() -> Self {
        Marker {
            buffer: None,
            charpos: CharPos(0),
            bytepos: BytePos(0),
            insertion_type: false,
            need_adjustment: false,
        }
    }
}

impl Heap {
    /// C: `Fmake_marker`, src/alloc.c — a marker pointing nowhere.
    pub fn make_marker(&mut self) -> LispObject {
        self.account_alloc(size_of::<Vectorlike>());
        self.consed.vector_cells += 1;
        let idx = self.vectors.alloc(Vectorlike::Marker(Marker::default()));
        LispObject::from_vector_index(VectorIdx(idx))
    }

    /// C: `MARKERP`.
    pub fn is_marker(&self, obj: LispObject) -> bool {
        self.marker(obj).is_some()
    }

    /// C: `XMARKER`.
    pub fn marker(&self, obj: LispObject) -> Option<&Marker> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::Marker(m) => Some(m),
            _ => None,
        }
    }

    pub fn marker_mut(&mut self, obj: LispObject) -> Option<&mut Marker> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get_mut(obj.vector_idx().0) {
            Vectorlike::Marker(m) => Some(m),
            _ => None,
        }
    }
}
