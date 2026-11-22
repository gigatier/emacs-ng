//! Phase 3 — buffers and text. C sources: src/buffer.c, src/insdel.c,
//! src/marker.c, src/undo.c, the buffer-position half of src/editfns.c
//! and `find_newline` from src/search.c.
//!
//! The object representation (`struct buffer`, the gap, markers) lives
//! in lisp-core so the GC can see it; this crate holds the primitives,
//! registered on the evaluator by [`init`].

#![forbid(unsafe_code)]

use std::sync::OnceLock;

use eval::Interp;
use lisp_core::*;

pub mod buffer;
pub mod editfns;
pub mod insdel;
pub mod marker;
pub mod search;
pub mod undo;

/// The file-scope Lisp globals of the ported C files (`staticpro`'d in
/// C), as indices into [`Interp::globals`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Globals {
    /// C: `combine_after_change_list`, src/insdel.c.
    pub combine_after_change_list: usize,
    /// C: `combine_after_change_buffer`.
    pub combine_after_change_buffer: usize,
    /// C: `pending_boundary`, src/undo.c.
    pub pending_boundary: usize,
    /// C: `labeled_restrictions`, src/editfns.c.
    pub labeled_restrictions: usize,
    /// C: `Qoutermost_restriction` — an uninterned symbol.
    pub outermost_restriction: usize,
    /// C: `point_before_last_command_or_undo`, src/keyboard.c (a fixnum).
    pub point_before_last_command_or_undo: usize,
    /// C: `buffer_before_last_command_or_undo`, src/keyboard.c (a buffer
    /// or nil).
    pub buffer_before_last_command_or_undo: usize,
    /// C: `QSFundamental` — the string "Fundamental".
    pub qs_fundamental: usize,
}

static GLOBALS: OnceLock<Globals> = OnceLock::new();

/// The global slot indices (valid after [`init`]).
pub(crate) fn g() -> &'static Globals {
    GLOBALS.get().expect("buffer::init not run")
}

/// Register every primitive and variable of this crate and create the
/// initial buffer (C: `init_buffer_once`, the `syms_of_*` of the ported
/// files, then `init_buffer`).
pub fn init(it: &mut Interp) {
    let outermost = {
        let name = it.heap.make_string("outermost-restriction");
        it.heap.make_symbol(name)
    };
    let fundamental = it.heap.make_string("Fundamental");
    let globals = Globals {
        combine_after_change_list: it.register_global(Qnil),
        combine_after_change_buffer: it.register_global(Qnil),
        pending_boundary: it.register_global(Qnil),
        labeled_restrictions: it.register_global(Qnil),
        outermost_restriction: it.register_global(outermost),
        point_before_last_command_or_undo: it.register_global(LispObject::from_fixnum(0)),
        buffer_before_last_command_or_undo: it.register_global(Qnil),
        qs_fundamental: it.register_global(fundamental),
    };
    let stored = GLOBALS.get_or_init(|| globals);
    assert_eq!(
        *stored, globals,
        "buffer crate initialized with a different global layout"
    );

    buffer::init_buffer_once(it);
    buffer::syms_of_buffer(it);
    marker::syms_of_marker(it);
    insdel::syms_of_insdel(it);
    undo::syms_of_undo(it);
    editfns::syms_of_editfns(it);
    buffer::init_buffer(it);
}

// ----------------------------------------------------------------------
// Small shared helpers (C: the BUF_* / PT / ZV macros over current_buffer).
// ----------------------------------------------------------------------

/// The current buffer (C: `current_buffer`). Panics before `init`.
pub(crate) fn cur(it: &Interp) -> &Buffer {
    it.heap
        .buffer(it.current_buffer)
        .expect("current buffer is not a buffer")
}

pub(crate) fn cur_mut(it: &mut Interp) -> &mut Buffer {
    let b = it.current_buffer;
    it.heap
        .buffer_mut(b)
        .expect("current buffer is not a buffer")
}

/// C: `XBUFFER` on a known buffer object.
pub(crate) fn buf(it: &Interp, b: LispObject) -> &Buffer {
    it.heap.buffer(b).expect("not a buffer")
}

pub(crate) fn buf_mut(it: &mut Interp, b: LispObject) -> &mut Buffer {
    it.heap.buffer_mut(b).expect("not a buffer")
}

/// A non-negative position as a fixnum (C: `XSETFASTINT`).
pub(crate) fn fix(n: usize) -> LispObject {
    LispObject::from_fixnum(n as i64)
}

pub(crate) fn bool_to_lisp(b: bool) -> LispObject {
    if b { Qt } else { Qnil }
}

/// C: `clip_to_bounds`, src/lisp.h.
pub(crate) fn clip_to_bounds(lower: i64, num: i64, upper: i64) -> i64 {
    if num < lower {
        lower
    } else if num <= upper {
        num
    } else {
        upper
    }
}

/// C: `clip_to_bounds (BEGV, pos, ZV)` on a character position.
pub(crate) fn clip_char(lower: CharPos, num: i64, upper: CharPos) -> CharPos {
    CharPos(clip_to_bounds(lower.0 as i64, num, upper.0 as i64) as usize)
}

/// C: `clip_to_bounds (BEGV_BYTE, pos, ZV_BYTE)` on a byte position.
pub(crate) fn clip_byte(lower: BytePos, num: i64, upper: BytePos) -> BytePos {
    BytePos(clip_to_bounds(lower.0 as i64, num, upper.0 as i64) as usize)
}

/// C: `CHECK_FIXNUM_COERCE_MARKER` as a value.
pub(crate) fn fix_position(it: &mut Interp, pos: LispObject) -> Result<i64, eval::interp::Unwind> {
    it.fix_position(pos)
}
