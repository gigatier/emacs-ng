//! C: `struct buffer` and `struct buffer_text`, src/buffer.h — the
//! object behind `#<buffer NAME>`, with the gap-buffer mechanics of
//! src/insdel.c (`gap_left`, `gap_right`, `make_gap`) and the
//! character/byte position conversion of src/marker.c
//! (`buf_charpos_to_bytepos`, `buf_bytepos_to_charpos`).
//!
//! The Lisp-visible primitives live in the `buffer` crate; this module is
//! the storage the GC has to know about (C: `mark_buffer`,
//! `unchain_dead_markers` in src/alloc.c) plus the pure text operations.

use crate::character::{bytes_by_char_head, string_char_and_length};
use crate::heap::Heap;
use crate::object::{LispObject, VectorIdx};
use crate::symbol::Qnil;
use crate::vector::Vectorlike;

/// A character position in a buffer (C: a `ptrdiff_t` charpos), 1-based.
/// Distinct from [`BytePos`] so the two cannot be mixed up: `pos + n` and
/// `pos - n` move by a count, `to - from` is the count between two
/// positions, [`CharPos::delta`] is the signed difference.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct CharPos(pub usize);

/// A byte position in a buffer's text (C: a `ptrdiff_t` bytepos), 1-based.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct BytePos(pub usize);

macro_rules! position_newtype {
    ($t:ident, $doc:literal) => {
        impl $t {
            #[doc = $doc]
            pub const BEG: $t = $t(1);

            /// The position as a Lisp fixnum (C: `make_fixnum (pos)`).
            pub fn lisp(self) -> LispObject {
                LispObject::from_fixnum(self.0 as i64)
            }

            /// C: `pos + delta` with a signed `ptrdiff_t` delta.
            pub fn offset(self, delta: i64) -> $t {
                let v = self.0 as i64 + delta;
                debug_assert!(v >= 0, "position underflow");
                $t(v as usize)
            }

            /// C: `self - other` as a signed `ptrdiff_t`.
            pub fn delta(self, other: $t) -> i64 {
                self.0 as i64 - other.0 as i64
            }
        }
        impl std::ops::Add<usize> for $t {
            type Output = $t;
            fn add(self, n: usize) -> $t {
                $t(self.0 + n)
            }
        }
        impl std::ops::Sub<usize> for $t {
            type Output = $t;
            fn sub(self, n: usize) -> $t {
                $t(self.0 - n)
            }
        }
        impl std::ops::AddAssign<usize> for $t {
            fn add_assign(&mut self, n: usize) {
                self.0 += n;
            }
        }
        impl std::ops::SubAssign<usize> for $t {
            fn sub_assign(&mut self, n: usize) {
                self.0 -= n;
            }
        }
        /// `to - from`: the number of units between two positions.
        impl std::ops::Sub for $t {
            type Output = usize;
            fn sub(self, other: $t) -> usize {
                debug_assert!(self >= other, "negative position difference");
                self.0 - other.0
            }
        }
    };
}
position_newtype!(CharPos, "C: `BEG` — the first character position.");
position_newtype!(BytePos, "C: `BEG_BYTE` — the first byte position.");

/// C: `BEG` — the first character position.
pub const BEG: CharPos = CharPos::BEG;
/// C: `BEG_BYTE`.
pub const BEG_BYTE: BytePos = BytePos::BEG;

/// C: `GAP_BYTES_DFL`, src/buffer.h — the gap grows by this much extra.
pub const GAP_BYTES_DFL: usize = 2000;
/// C: `GAP_BYTES_MIN`.
pub const GAP_BYTES_MIN: usize = 20;
/// C: `BUF_BYTES_MAX` — `min (PTRDIFF_MAX, SIZE_MAX)` less the block
/// header. Only the `buffer_overflow` check depends on it.
pub const BUF_BYTES_MAX: usize = (isize::MAX as usize) - 64;
/// C: `MAX_PER_BUFFER_VARS`.
pub const MAX_PER_BUFFER_VARS: usize = 50;
/// C: `UNKNOWN_MODTIME_NSECS`, src/buffer.h.
pub const UNKNOWN_MODTIME_NSECS: i64 = -2;
/// C: `NONEXISTENT_MODTIME_NSECS`.
pub const NONEXISTENT_MODTIME_NSECS: i64 = -1;

/// C: `elogb` + `modiff_incr`, src/lisp.h — increase a modification
/// counter logarithmically in the size of the change. Returns the old
/// value.
pub fn modiff_incr(a: &mut i64, len: usize) -> i64 {
    let a0 = *a;
    let incr: i64 = if len == 0 {
        1
    } else {
        // elogb (len) + 1 == the bit length of LEN.
        (usize::BITS - len.leading_zeros()) as i64
    };
    *a = a0 + incr;
    a0
}

/// The gap-buffer text storage. C: `struct buffer_text`.
#[derive(Debug, Clone)]
pub struct BufferText {
    /// C: `beg` — the bytes, with the gap in the middle. Byte position P
    /// (1-based) lives at index `P - BEG_BYTE`, plus `gap_size` once
    /// `P >= gpt_byte` (C: `BUF_BYTE_ADDRESS`). The gap bytes themselves
    /// are unspecified.
    data: Vec<u8>,
    /// C: `gpt` — char position of the gap.
    pub gpt: CharPos,
    /// C: `z` — char position of the end of the text.
    pub z: CharPos,
    /// C: `gpt_byte`.
    pub gpt_byte: BytePos,
    /// C: `z_byte`.
    pub z_byte: BytePos,
    /// C: `gap_size` — size of the gap in bytes.
    pub gap_size: usize,
    /// C: `modiff` — counts buffer-modification events.
    pub modiff: i64,
    /// C: `chars_modiff` — modified with character changes only.
    pub chars_modiff: i64,
    /// C: `save_modiff` — `modiff` as of the last save or `(set-buffer-
    /// modified-p nil)`.
    pub save_modiff: i64,
    /// C: `overlay_modiff`.
    pub overlay_modiff: i64,
    /// C: `compact` — `modiff` when `compact_buffer` last ran.
    pub compact: i64,
    /// C: `beg_unchanged` / `end_unchanged` — redisplay bookkeeping.
    pub beg_unchanged: usize,
    pub end_unchanged: usize,
    /// C: `unchanged_modified` / `overlay_unchanged_modified`.
    pub unchanged_modified: i64,
    pub overlay_unchanged_modified: i64,
    /// C: `markers` — the chain of markers into this text. C links
    /// markers through `m->next`, newest first; here the newest marker is
    /// the *last* element, so iterate in reverse for C's chain order
    /// (observable: the order of marker adjustments pushed on
    /// `buffer-undo-list`). The GC does not mark through this list
    /// (C: `unchain_dead_markers`).
    pub markers: Vec<LispObject>,
    /// C: `inhibit_shrinking`.
    pub inhibit_shrinking: bool,
    /// C: `redisplay`.
    pub redisplay: bool,
}

impl Default for BufferText {
    fn default() -> Self {
        Self::new()
    }
}

impl BufferText {
    /// C: the text initialization in `Fget_buffer_create` — an empty text
    /// with a 20-byte gap and every counter at 1.
    pub fn new() -> Self {
        BufferText {
            data: vec![0; 20],
            gpt: BEG,
            z: BEG,
            gpt_byte: BEG_BYTE,
            z_byte: BEG_BYTE,
            gap_size: 20,
            modiff: 1,
            chars_modiff: 1,
            save_modiff: 1,
            overlay_modiff: 1,
            compact: 1,
            beg_unchanged: 0,
            end_unchanged: 0,
            unchanged_modified: 1,
            overlay_unchanged_modified: 1,
            markers: Vec::new(),
            inhibit_shrinking: false,
            redisplay: false,
        }
    }

    /// C: `BUF_BYTE_ADDRESS` — the index of byte position BYTEPOS.
    #[inline]
    fn index_of(&self, bytepos: BytePos) -> usize {
        debug_assert!(BEG_BYTE <= bytepos && bytepos <= self.z_byte);
        (bytepos - BEG_BYTE)
            + if bytepos >= self.gpt_byte {
                self.gap_size
            } else {
                0
            }
    }

    /// C: `BUF_FETCH_BYTE`. C keeps a `'\0'` anchor byte just past the
    /// text (and after the gap), so reading at `Z_BYTE` yields 0; the same
    /// here without storing it.
    pub fn fetch_byte(&self, bytepos: BytePos) -> u8 {
        if bytepos >= self.z_byte {
            return 0;
        }
        self.data[self.index_of(bytepos)]
    }

    /// Store a byte in place (C: `*BYTE_POS_ADDR (pos) = c`).
    pub fn set_byte(&mut self, bytepos: BytePos, byte: u8) {
        let i = self.index_of(bytepos);
        self.data[i] = byte;
    }

    /// The bytes from BYTEPOS up to the gap or the end, whichever comes
    /// first (C: the span `BYTE_POS_ADDR (pos) .. BUFFER_CEILING_OF`).
    pub fn bytes_from(&self, bytepos: BytePos) -> &[u8] {
        let i = self.index_of(bytepos);
        let end = if bytepos < self.gpt_byte {
            self.gpt_byte - BEG_BYTE
        } else {
            self.data.len()
        };
        &self.data[i..end]
    }

    /// The bytes of the range [FROM_BYTE, TO_BYTE), copied out across the
    /// gap (C: the two-region copy in `make_buffer_string_both`).
    pub fn copy_bytes(&self, from_byte: BytePos, to_byte: BytePos) -> Vec<u8> {
        debug_assert!(from_byte <= to_byte && to_byte <= self.z_byte);
        let mut out = Vec::with_capacity(to_byte - from_byte);
        if from_byte < self.gpt_byte && self.gpt_byte < to_byte {
            out.extend_from_slice(&self.data[from_byte - BEG_BYTE..self.gpt_byte - BEG_BYTE]);
            out.extend_from_slice(
                &self.data[(self.gpt_byte - BEG_BYTE) + self.gap_size
                    ..(to_byte - BEG_BYTE) + self.gap_size],
            );
        } else {
            let i = self.index_of(from_byte);
            out.extend_from_slice(&self.data[i..i + (to_byte - from_byte)]);
        }
        out
    }

    /// C: `BUF_FETCH_MULTIBYTE_CHAR` — the character whose first byte is
    /// at BYTEPOS. (The gap sits at a character boundary whenever the
    /// text is at rest, so a character never straddles it.)
    pub fn fetch_multibyte_char(&self, bytepos: BytePos) -> u32 {
        let s = self.bytes_from(bytepos);
        if s.is_empty() {
            // Only reachable for a byte position at the gap's end with
            // nothing after; C would read the anchor byte.
            return 0;
        }
        string_char_and_length(s).0
    }

    /// C: `buf_next_char_len`.
    pub fn next_char_len(&self, bytepos: BytePos) -> usize {
        bytes_by_char_head(self.fetch_byte(bytepos))
    }

    /// C: `buf_prev_char_len` / `raw_prev_char_len` — the byte length of
    /// the character ending just before BYTEPOS.
    pub fn prev_char_len(&self, bytepos: BytePos) -> usize {
        let mut len = 1;
        let mut p = bytepos - 1;
        // C: back up over continuation bytes, at most MAX_MULTIBYTE_LENGTH.
        while p > BEG_BYTE && len < crate::character::MAX_MULTIBYTE_LENGTH {
            if self.fetch_byte(p) & 0xC0 != 0x80 {
                break;
            }
            p -= 1;
            len += 1;
        }
        len
    }

    /// C: `gap_left` — move the gap down to BYTEPOS (< GPT_BYTE) by
    /// copying the intervening text up.
    pub fn gap_left(&mut self, charpos: CharPos, bytepos: BytePos) {
        debug_assert!(bytepos <= self.gpt_byte);
        let lo = bytepos - BEG_BYTE;
        let hi = (self.gpt_byte - BEG_BYTE) + self.gap_size;
        // [text to move][gap]  →  [gap][text to move]
        self.data[lo..hi].rotate_right(self.gap_size);
        self.gpt_byte = bytepos;
        self.gpt = charpos;
    }

    /// C: `gap_right` — move the gap up to BYTEPOS (> GPT_BYTE) by
    /// copying the intervening text down.
    pub fn gap_right(&mut self, charpos: CharPos, bytepos: BytePos) {
        debug_assert!(bytepos >= self.gpt_byte);
        let lo = self.gpt_byte - BEG_BYTE;
        let hi = (bytepos - BEG_BYTE) + self.gap_size;
        // [gap][text to move]  →  [text to move][gap]
        self.data[lo..hi].rotate_left(self.gap_size);
        self.gpt = charpos;
        self.gpt_byte = bytepos;
    }

    /// C: `move_gap_both`.
    pub fn move_gap_both(&mut self, charpos: CharPos, bytepos: BytePos) {
        if bytepos < self.gpt_byte {
            self.gap_left(charpos, bytepos);
        } else {
            self.gap_right(charpos, bytepos);
        }
    }

    /// C: `make_gap` with a positive argument — `make_gap_larger`.
    /// (The shrinking branch is compiled only with `REL_ALLOC` or the
    /// GNU allocator, neither of which the reference Darwin build has, so
    /// the gap never shrinks there and never shrinks here.) `Err` is C's
    /// `buffer_overflow`.
    pub fn make_gap(&mut self, nbytes_added: usize) -> Result<(), BufferOverflow> {
        let nbytes_added = nbytes_added.max((self.z - BEG) / 64);
        let current_size = (self.z_byte - BEG_BYTE) + self.gap_size;
        if BUF_BYTES_MAX - current_size < nbytes_added {
            return Err(BufferOverflow);
        }
        // If we have to get more space, get enough to last a while; but
        // do not exceed the maximum buffer size.
        let nbytes_added = (nbytes_added + GAP_BYTES_DFL).min(BUF_BYTES_MAX - current_size);
        // C grows the block and joins the new space to the existing gap
        // with gap_left; the result is one gap at the same position.
        let gap_end = (self.gpt_byte - BEG_BYTE) + self.gap_size;
        self.data
            .splice(gap_end..gap_end, std::iter::repeat_n(0u8, nbytes_added));
        self.gap_size += nbytes_added;
        Ok(())
    }

    /// Copy BYTES (NCHARS characters) into the gap, which must already be
    /// at the insertion point and large enough (C: the `memcpy` and
    /// counter updates in `insert_1_both` / `insert_from_string_1`).
    pub fn insert_at_gap(&mut self, bytes: &[u8], nchars: usize) {
        debug_assert!(bytes.len() <= self.gap_size);
        let lo = self.gpt_byte - BEG_BYTE;
        self.data[lo..lo + bytes.len()].copy_from_slice(bytes);
        self.gap_size -= bytes.len();
        self.gpt += nchars;
        self.z += nchars;
        self.gpt_byte += bytes.len();
        self.z_byte += bytes.len();
    }

    /// Delete [FROM_BYTE, TO_BYTE) — NCHARS_DEL characters — which must
    /// enclose or abut the gap (C: the tail of `del_range_2`: the
    /// deleted bytes simply become gap).
    pub fn delete_around_gap(
        &mut self,
        from: CharPos,
        from_byte: BytePos,
        to_byte: BytePos,
        nchars_del: usize,
    ) {
        debug_assert!(from_byte <= self.gpt_byte && self.gpt_byte <= to_byte);
        let nbytes_del = to_byte - from_byte;
        self.gap_size += nbytes_del;
        self.z_byte -= nbytes_del;
        self.z -= nchars_del;
        self.gpt = from;
        self.gpt_byte = from_byte;
    }
}

/// C: `buffer_overflow` — "Maximum buffer size exceeded".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferOverflow;

/// C: the `Lisp_Object` fields of `struct buffer` (`BVAR` slots), in
/// declaration order — the order `buffer-local-variables` reports them.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub enum BufferSlot {
    Name,
    LastName,
    Filename,
    Directory,
    BackedUp,
    SaveLength,
    AutoSaveFileName,
    ReadOnly,
    Mark,
    LocalVarAlist,
    MajorMode,
    LocalMinorModes,
    ModeName,
    ModeLineFormat,
    HeaderLineFormat,
    TabLineFormat,
    Keymap,
    AbbrevTable,
    SyntaxTable,
    CategoryTable,
    TabWidth,
    FillColumn,
    LeftMargin,
    AutoFillFunction,
    DowncaseTable,
    UpcaseTable,
    CaseCanonTable,
    CaseEqvTable,
    TruncateLines,
    WordWrap,
    CtlArrow,
    BidiDisplayReordering,
    BidiParagraphDirection,
    BidiParagraphSeparateRe,
    BidiParagraphStartRe,
    SelectiveDisplay,
    SelectiveDisplayEllipses,
    OverwriteMode,
    AbbrevMode,
    DisplayTable,
    MarkActive,
    EnableMultibyteCharacters,
    BufferFileCodingSystem,
    FileFormat,
    AutoSaveFileFormat,
    CacheLongScans,
    WidthTable,
    PtMarker,
    BegvMarker,
    ZvMarker,
    PointBeforeScroll,
    FileTruename,
    InvisibilitySpec,
    LastSelectedWindow,
    DisplayCount,
    LeftMarginCols,
    RightMarginCols,
    LeftFringeWidth,
    RightFringeWidth,
    FringesOutsideMargins,
    ScrollBarWidth,
    ScrollBarHeight,
    VerticalScrollBarType,
    HorizontalScrollBarType,
    IndicateEmptyLines,
    IndicateBufferBoundaries,
    FringeIndicatorAlist,
    FringeCursorAlist,
    DisplayTime,
    ScrollUpAggressively,
    ScrollDownAggressively,
    CursorType,
    ExtraLineSpacing,
    TsParserList,
    TextConversionStyle,
    CursorInNonSelectedWindows,
    UndoList,
}

/// The number of `BVAR` slots.
pub const N_BUFFER_SLOTS: usize = BufferSlot::UndoList as usize + 1;

impl BufferSlot {
    /// Every slot, in declaration order (C: `FOR_EACH_PER_BUFFER_OBJECT_AT`).
    pub const ALL: [BufferSlot; N_BUFFER_SLOTS] = {
        let mut all = [BufferSlot::Name; N_BUFFER_SLOTS];
        let mut i = 0;
        while i < N_BUFFER_SLOTS {
            all[i] = BufferSlot::from_index(i);
            i += 1;
        }
        all
    };

    /// The slot with ordinal I (panics when out of range).
    pub const fn from_index(i: usize) -> BufferSlot {
        use BufferSlot::*;
        const TABLE: [BufferSlot; N_BUFFER_SLOTS] = [
            Name,
            LastName,
            Filename,
            Directory,
            BackedUp,
            SaveLength,
            AutoSaveFileName,
            ReadOnly,
            Mark,
            LocalVarAlist,
            MajorMode,
            LocalMinorModes,
            ModeName,
            ModeLineFormat,
            HeaderLineFormat,
            TabLineFormat,
            Keymap,
            AbbrevTable,
            SyntaxTable,
            CategoryTable,
            TabWidth,
            FillColumn,
            LeftMargin,
            AutoFillFunction,
            DowncaseTable,
            UpcaseTable,
            CaseCanonTable,
            CaseEqvTable,
            TruncateLines,
            WordWrap,
            CtlArrow,
            BidiDisplayReordering,
            BidiParagraphDirection,
            BidiParagraphSeparateRe,
            BidiParagraphStartRe,
            SelectiveDisplay,
            SelectiveDisplayEllipses,
            OverwriteMode,
            AbbrevMode,
            DisplayTable,
            MarkActive,
            EnableMultibyteCharacters,
            BufferFileCodingSystem,
            FileFormat,
            AutoSaveFileFormat,
            CacheLongScans,
            WidthTable,
            PtMarker,
            BegvMarker,
            ZvMarker,
            PointBeforeScroll,
            FileTruename,
            InvisibilitySpec,
            LastSelectedWindow,
            DisplayCount,
            LeftMarginCols,
            RightMarginCols,
            LeftFringeWidth,
            RightFringeWidth,
            FringesOutsideMargins,
            ScrollBarWidth,
            ScrollBarHeight,
            VerticalScrollBarType,
            HorizontalScrollBarType,
            IndicateEmptyLines,
            IndicateBufferBoundaries,
            FringeIndicatorAlist,
            FringeCursorAlist,
            DisplayTime,
            ScrollUpAggressively,
            ScrollDownAggressively,
            CursorType,
            ExtraLineSpacing,
            TsParserList,
            TextConversionStyle,
            CursorInNonSelectedWindows,
            UndoList,
        ];
        TABLE[i]
    }

    /// C: `buffer_local_flags` as set up by `init_buffer_once`: -1 for a
    /// slot that is always buffer-local (a "permanent local"), 0 for one
    /// that is never a Lisp variable, otherwise its index into
    /// `local_flags` (`PER_BUFFER_VAR_IDX`).
    pub const fn local_flag(self) -> i8 {
        use BufferSlot::*;
        match self {
            Filename
            | Directory
            | BackedUp
            | SaveLength
            | AutoSaveFileName
            | ReadOnly
            | MajorMode
            | LocalMinorModes
            | ModeName
            | UndoList
            | MarkActive
            | PointBeforeScroll
            | FileTruename
            | InvisibilitySpec
            | FileFormat
            | AutoSaveFileFormat
            | DisplayCount
            | DisplayTime
            | EnableMultibyteCharacters => -1,
            Name | LastName | Mark | LocalVarAlist | Keymap | DowncaseTable | UpcaseTable
            | CaseCanonTable | CaseEqvTable | WidthTable | PtMarker | BegvMarker | ZvMarker
            | LastSelectedWindow => 0,
            ModeLineFormat => 1,
            AbbrevMode => 2,
            OverwriteMode => 3,
            AutoFillFunction => 4,
            SelectiveDisplay => 5,
            SelectiveDisplayEllipses => 6,
            TabWidth => 7,
            TruncateLines => 8,
            WordWrap => 9,
            CtlArrow => 10,
            FillColumn => 11,
            LeftMargin => 12,
            AbbrevTable => 13,
            DisplayTable => 14,
            SyntaxTable => 15,
            CacheLongScans => 16,
            CategoryTable => 17,
            BidiDisplayReordering => 18,
            BidiParagraphDirection => 19,
            BidiParagraphSeparateRe => 20,
            BidiParagraphStartRe => 21,
            BufferFileCodingSystem => 22,
            LeftMarginCols => 23,
            RightMarginCols => 24,
            LeftFringeWidth => 25,
            RightFringeWidth => 26,
            FringesOutsideMargins => 27,
            ScrollBarWidth => 28,
            ScrollBarHeight => 29,
            VerticalScrollBarType => 30,
            HorizontalScrollBarType => 31,
            IndicateEmptyLines => 32,
            IndicateBufferBoundaries => 33,
            FringeIndicatorAlist => 34,
            FringeCursorAlist => 35,
            ScrollUpAggressively => 36,
            ScrollDownAggressively => 37,
            HeaderLineFormat => 38,
            TabLineFormat => 39,
            CursorType => 40,
            ExtraLineSpacing => 41,
            TsParserList => 42,
            TextConversionStyle => 43,
            CursorInNonSelectedWindows => 44,
        }
    }

    /// C: `buffer_permanent_local_flags` — the `local_flags` indices that
    /// `kill-all-local-variables` keeps (`truncate-lines`,
    /// `buffer-file-coding-system`).
    pub const fn permanent_local(self) -> bool {
        matches!(
            self,
            BufferSlot::TruncateLines | BufferSlot::BufferFileCodingSystem
        )
    }
}

/// C: `last_per_buffer_idx` — one past the largest `local_flags` index.
pub const LAST_PER_BUFFER_IDX: usize = 45;

/// C: `struct buffer`.
#[derive(Debug, Clone)]
pub struct Buffer {
    /// C: `own_text` (indirect buffers, which share a base buffer's text,
    /// are a later slice: `text` always points at `own_text` here).
    pub text: BufferText,
    /// C: `pt` / `pt_byte` — point.
    pub pt: CharPos,
    pub pt_byte: BytePos,
    /// C: `begv` / `begv_byte` — the beginning of the accessible region.
    pub begv: CharPos,
    pub begv_byte: BytePos,
    /// C: `zv` / `zv_byte` — the end of the accessible region.
    pub zv: CharPos,
    pub zv_byte: BytePos,
    /// C: the `BVAR` fields, indexed by [`BufferSlot`].
    pub slots: Vec<LispObject>,
    /// C: `local_flags` — which per-buffer variables have a local value
    /// here (indexed by `BufferSlot::local_flag`).
    pub local_flags: [u8; MAX_PER_BUFFER_VARS],
    /// C: `base_buffer` — `None` for an ordinary buffer.
    pub base_buffer: Option<LispObject>,
    /// C: `indirections`.
    pub indirections: i32,
    /// C: `window_count`.
    pub window_count: i32,
    /// C: `last_window_start`.
    pub last_window_start: usize,
    /// C: `auto_save_modified` (`BUF_AUTOSAVE_MODIFF`).
    pub auto_save_modified: i64,
    /// C: `display_error_modiff`.
    pub display_error_modiff: i64,
    /// C: `modtime.tv_nsec` — only the "unknown"/"nonexistent" codes
    /// matter until files arrive (`buffer_visited_file_modtime`).
    pub modtime_nsec: i64,
    /// C: `modtime_size`.
    pub modtime_size: i64,
    /// C: `clip_changed`.
    pub clip_changed: bool,
    /// C: `prevent_redisplay_optimizations_p`.
    pub prevent_redisplay_optimizations_p: bool,
    /// C: `inhibit_buffer_hooks`.
    pub inhibit_buffer_hooks: bool,
    /// C: `long_line_optimizations_p`.
    pub long_line_optimizations_p: bool,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new()
    }
}

impl Buffer {
    /// C: the field initialization of `Fget_buffer_create` before
    /// `reset_buffer` — an empty buffer whose slots are all nil (so it is
    /// not live until a name is stored).
    pub fn new() -> Self {
        Buffer {
            text: BufferText::new(),
            pt: BEG,
            pt_byte: BEG_BYTE,
            begv: BEG,
            begv_byte: BEG_BYTE,
            zv: BEG,
            zv_byte: BEG_BYTE,
            slots: vec![Qnil; N_BUFFER_SLOTS],
            local_flags: [0; MAX_PER_BUFFER_VARS],
            base_buffer: None,
            indirections: 0,
            window_count: 0,
            last_window_start: 1,
            auto_save_modified: 0,
            display_error_modiff: 0,
            modtime_nsec: UNKNOWN_MODTIME_NSECS,
            modtime_size: -1,
            clip_changed: false,
            prevent_redisplay_optimizations_p: true,
            inhibit_buffer_hooks: false,
            long_line_optimizations_p: false,
        }
    }

    /// C: `BVAR (b, slot)`.
    #[inline]
    pub fn bvar(&self, slot: BufferSlot) -> LispObject {
        self.slots[slot as usize]
    }

    /// C: `bset_SLOT (b, value)`.
    #[inline]
    pub fn set_bvar(&mut self, slot: BufferSlot, value: LispObject) {
        self.slots[slot as usize] = value;
    }

    /// C: `BUFFER_LIVE_P` — a killed buffer has a nil name.
    pub fn is_live(&self) -> bool {
        !self.bvar(BufferSlot::Name).is_nil()
    }

    /// C: `NILP (BVAR (b, enable_multibyte_characters))` negated.
    pub fn multibyte(&self) -> bool {
        !self.bvar(BufferSlot::EnableMultibyteCharacters).is_nil()
    }

    /// C: `BUF_FETCH_CHAR` — the character at byte position BYTEPOS in
    /// this buffer's encoding.
    pub fn fetch_char(&self, bytepos: BytePos) -> u32 {
        if self.multibyte() {
            self.text.fetch_multibyte_char(bytepos)
        } else {
            u32::from(self.text.fetch_byte(bytepos))
        }
    }

    /// C: `buf_charpos_to_bytepos`, src/marker.c — scan from the closest
    /// known (char, byte) correspondence. (C also consults the marker
    /// chain and plants cache markers for far positions; both only speed
    /// the scan up, except that a planted cache marker can later appear
    /// in `buffer-undo-list` marker adjustments — a documented
    /// divergence.)
    pub fn charpos_to_bytepos(&self, charpos: CharPos) -> BytePos {
        let t = &self.text;
        debug_assert!(BEG <= charpos && charpos <= t.z);
        // If this buffer has as many characters as bytes, each character
        // must be one byte.
        if t.z.0 == t.z_byte.0 {
            return BytePos(charpos.0);
        }
        let mut best_above = t.z;
        let mut best_above_byte = t.z_byte;
        let mut best_below = BEG;
        let mut best_below_byte = BEG_BYTE;
        for &(this_charpos, this_bytepos) in &[
            (self.pt, self.pt_byte),
            (t.gpt, t.gpt_byte),
            (self.begv, self.begv_byte),
            (self.zv, self.zv_byte),
        ] {
            // C: the CONSIDER macro.
            if this_charpos == charpos {
                return this_bytepos;
            }
            let mut changed = false;
            if this_charpos > charpos {
                if this_charpos < best_above {
                    best_above = this_charpos;
                    best_above_byte = this_bytepos;
                    changed = true;
                }
            } else if this_charpos > best_below {
                best_below = this_charpos;
                best_below_byte = this_bytepos;
                changed = true;
            }
            if changed && best_above - best_below == best_above_byte - best_below_byte {
                return best_below_byte + (charpos - best_below);
            }
        }
        if charpos - best_below < best_above - charpos {
            while best_below < charpos {
                best_below += 1;
                best_below_byte += t.next_char_len(best_below_byte);
            }
            best_below_byte
        } else {
            while best_above > charpos {
                best_above -= 1;
                best_above_byte -= t.prev_char_len(best_above_byte);
            }
            best_above_byte
        }
    }

    /// C: `buf_bytepos_to_charpos`, src/marker.c. BYTEPOS must be at a
    /// character boundary.
    pub fn bytepos_to_charpos(&self, bytepos: BytePos) -> CharPos {
        let t = &self.text;
        debug_assert!(BEG_BYTE <= bytepos && bytepos <= t.z_byte);
        if t.z.0 == t.z_byte.0 {
            return CharPos(bytepos.0);
        }
        let mut best_above = t.z;
        let mut best_above_byte = t.z_byte;
        let mut best_below = BEG;
        let mut best_below_byte = BEG_BYTE;
        for &(this_bytepos, this_charpos) in &[
            (self.pt_byte, self.pt),
            (t.gpt_byte, t.gpt),
            (self.begv_byte, self.begv),
            (self.zv_byte, self.zv),
        ] {
            if this_bytepos == bytepos {
                return this_charpos;
            }
            let mut changed = false;
            if this_bytepos > bytepos {
                if this_bytepos < best_above_byte {
                    best_above = this_charpos;
                    best_above_byte = this_bytepos;
                    changed = true;
                }
            } else if this_bytepos > best_below_byte {
                best_below = this_charpos;
                best_below_byte = this_bytepos;
                changed = true;
            }
            if changed && best_above - best_below == best_above_byte - best_below_byte {
                return best_below + (bytepos - best_below_byte);
            }
        }
        if bytepos - best_below_byte < best_above_byte - bytepos {
            while best_below_byte < bytepos {
                best_below += 1;
                best_below_byte += t.next_char_len(best_below_byte);
            }
            best_below
        } else {
            while best_above_byte > bytepos {
                best_above -= 1;
                best_above_byte -= t.prev_char_len(best_above_byte);
            }
            best_above
        }
    }
}

impl Heap {
    /// Allocate a buffer object (C: `allocate_buffer`, src/alloc.c).
    pub fn make_buffer(&mut self, buffer: Buffer) -> LispObject {
        self.account_alloc(size_of::<Buffer>() + buffer.text.data.len());
        self.consed.vector_cells += N_BUFFER_SLOTS as u64;
        let idx = self.vectors.alloc(Vectorlike::Buffer(Box::new(buffer)));
        LispObject::from_vector_index(VectorIdx(idx))
    }

    /// C: `BUFFERP`.
    pub fn is_buffer(&self, obj: LispObject) -> bool {
        self.buffer(obj).is_some()
    }

    /// C: `XBUFFER`.
    pub fn buffer(&self, obj: LispObject) -> Option<&Buffer> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get(obj.vector_idx().0) {
            Vectorlike::Buffer(b) => Some(b),
            _ => None,
        }
    }

    pub fn buffer_mut(&mut self, obj: LispObject) -> Option<&mut Buffer> {
        if !obj.is_vectorlike() {
            return None;
        }
        match self.vectors.get_mut(obj.vector_idx().0) {
            Vectorlike::Buffer(b) => Some(b),
            _ => None,
        }
    }

    /// C: `BUFFERP (x) && BUFFER_LIVE_P (XBUFFER (x))`.
    pub fn is_live_buffer(&self, obj: LispObject) -> bool {
        self.buffer(obj).is_some_and(Buffer::is_live)
    }

    /// C: `Vbuffer_alist` — the alist of (NAME . BUFFER) for every live
    /// buffer, in creation order (a staticpro'd root).
    pub fn buffer_alist(&self) -> LispObject {
        self.buffer_alist
    }

    pub fn set_buffer_alist(&mut self, alist: LispObject) {
        self.buffer_alist = alist;
    }

    /// C: `buffer_defaults` — the buffer whose slots hold the default
    /// values of the per-buffer variables (a root, never in the alist).
    pub fn buffer_defaults(&self) -> LispObject {
        self.buffer_defaults
    }

    pub fn set_buffer_defaults(&mut self, buffer: LispObject) {
        self.buffer_defaults = buffer;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_with(s: &[u8]) -> BufferText {
        let mut t = BufferText::new();
        if t.gap_size < s.len() {
            t.make_gap(s.len() - t.gap_size).unwrap();
        }
        t.insert_at_gap(s, s.len());
        t
    }

    #[test]
    fn insert_moves_counters_and_gap() {
        let t = text_with(b"abc");
        assert_eq!(
            (t.gpt, t.gpt_byte, t.z, t.z_byte, t.gap_size),
            (CharPos(4), BytePos(4), CharPos(4), BytePos(4), 17)
        );
        assert_eq!(t.copy_bytes(BytePos(1), BytePos(4)), b"abc");
        assert_eq!(t.fetch_byte(BytePos(2)), b'b');
    }

    #[test]
    fn gap_growth_matches_c() {
        // 30 bytes into a 20-byte gap: make_gap (10) adds 10 + 2000.
        let t = text_with(&[b'a'; 30]);
        assert_eq!((t.gpt, t.gap_size), (CharPos(31), 2000));
        let mut t = text_with(&[b'a'; 5000]);
        assert_eq!((t.gpt, t.gap_size), (CharPos(5001), 2000));
        t.gap_left(CharPos(1), BytePos(1));
        t.delete_around_gap(CharPos(1), BytePos(1), BytePos(5001), 5000);
        assert_eq!((t.gpt, t.gap_size, t.z), (CharPos(1), 7000, CharPos(1)));
    }

    #[test]
    fn gap_moves_preserve_text() {
        let mut t = text_with(b"hello world");
        t.gap_left(CharPos(6), BytePos(6));
        assert_eq!(t.copy_bytes(BytePos(1), BytePos(12)), b"hello world");
        assert_eq!(t.fetch_byte(BytePos(6)), b' ');
        t.insert_at_gap(b"XY", 2);
        assert_eq!(t.copy_bytes(BytePos(1), BytePos(14)), b"helloXY world");
        t.gap_right(CharPos(10), BytePos(10));
        assert_eq!(t.copy_bytes(BytePos(1), BytePos(14)), b"helloXY world");
        t.gap_left(CharPos(3), BytePos(3));
        t.delete_around_gap(CharPos(3), BytePos(3), BytePos(9), 6);
        assert_eq!(t.copy_bytes(BytePos(1), BytePos(8)), b"heworld");
    }

    #[test]
    fn position_conversion_multibyte() {
        // "héllo" = h, C3 A9, l, l, o
        let mut b = Buffer::new();
        b.set_bvar(BufferSlot::Name, crate::symbol::Qt);
        b.set_bvar(BufferSlot::EnableMultibyteCharacters, crate::symbol::Qt);
        let bytes = "héllo".as_bytes();
        b.text.insert_at_gap(bytes, 5);
        b.zv = CharPos(6);
        b.zv_byte = BytePos(7);
        b.pt = CharPos(6);
        b.pt_byte = BytePos(7);
        assert_eq!(b.charpos_to_bytepos(CharPos(1)), BytePos(1));
        assert_eq!(b.charpos_to_bytepos(CharPos(2)), BytePos(2));
        assert_eq!(b.charpos_to_bytepos(CharPos(3)), BytePos(4));
        assert_eq!(b.charpos_to_bytepos(CharPos(6)), BytePos(7));
        assert_eq!(b.bytepos_to_charpos(BytePos(4)), CharPos(3));
        assert_eq!(b.bytepos_to_charpos(BytePos(7)), CharPos(6));
        assert_eq!(b.fetch_char(BytePos(2)), 0xE9);
        assert_eq!(b.text.prev_char_len(BytePos(4)), 2);
        assert_eq!(b.text.next_char_len(BytePos(2)), 2);
    }

    #[test]
    fn modiff_increment_is_logarithmic() {
        let mut m = 1;
        modiff_incr(&mut m, 3);
        assert_eq!(m, 3);
        modiff_incr(&mut m, 2);
        assert_eq!(m, 5);
        modiff_incr(&mut m, 1);
        assert_eq!(m, 6);
        modiff_incr(&mut m, 0);
        assert_eq!(m, 7);
        modiff_incr(&mut m, 2499);
        assert_eq!(m, 19);
    }

    #[test]
    fn position_arithmetic() {
        let p = CharPos(5);
        assert_eq!(p + 2, CharPos(7));
        assert_eq!(p - 2, CharPos(3));
        assert_eq!(CharPos(9) - p, 4);
        assert_eq!(p.delta(CharPos(9)), -4);
        assert_eq!(p.offset(-4), CharPos(1));
        assert_eq!(BytePos::BEG, BEG_BYTE);
        assert_eq!(CharPos(3).lisp(), LispObject::from_fixnum(3));
    }
}
