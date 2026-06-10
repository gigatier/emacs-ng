# Project: Emacs Core Rewrite in Rust ("remacs-ng")

## Mission

Reimplement the GNU Emacs C core (`emacs/src/*.c`, ~400 files) in Rust, using the
actual Emacs source tree in `./emacs/` as the source of truth. The existing Emacs
Lisp tree (`emacs/lisp/`) is **not** rewritten — it is the payload. The end state
is a Rust binary that can bootstrap `loadup.el` and run the unmodified Lisp tree.

## Ground rules

### Safety policy (non-negotiable)

- This is a **pure Rust** port: no C code is compiled or linked, no FFI to Emacs
  C, no `-sys` crates wrapping C libraries. The C tree is reference material only.
- `#![forbid(unsafe_code)]` in every crate by default. A crate may downgrade to
  `#![deny(unsafe_code)]` with per-block `#[allow]` ONLY when the operation is
  impossible in safe Rust (expected: a handful of raw syscalls in `os`, e.g.
  terminal ioctls or process plumbing not covered by std).
- Every permitted `unsafe` block requires: (1) a `// SAFETY:` comment proving the
  invariants, (2) a note in PROGRESS.md's "unsafe ledger" listing file, line,
  and justification. If the ledger grows past single digits, stop and redesign.
- Do not imitate C's memory model. alloc.c's pointer-tagged heap is translated
  to index-based arenas: the GC owns typed object pools and `LispObject` is a
  tagged handle (u64 with index + tag bits), not a pointer. Mark-sweep over
  arena indices needs zero unsafe. Never use `Rc`/`RefCell` cycles or raw
  pointers to model the Lisp object graph.
- "The C does it this way" is never a justification for unsafe. Match C's
  observable semantics, not its mechanics.

### Source-fidelity rules

- The C source is authoritative. When behavior is ambiguous, read the C, do not guess.
  Verify semantics empirically with `emacs -Q --batch --eval '...'` and match it.
- Translate faithfully first, idiomatically second. Preserve observable Elisp-visible
  semantics exactly (including integer overflow behavior, error symbols, edge cases).
  Internal representation may be idiomatic Rust where it doesn't leak.
- Every ported function gets a doc comment naming its C origin, e.g.
  `/// C: Finsert, src/editfns.c`.
- Port Emacs's own regex engine (`regex-emacs.c`); do NOT substitute the `regex` crate —
  Elisp regexp semantics are Emacs-specific.
- Differential testing is the test strategy: golden tests compare our output against
  a real `emacs --batch` run for the same forms. Keep a `tests/golden/` corpus.
- Workspace: one Cargo workspace, one crate per phase/subsystem (`lisp-core`,
  `reader`, `eval`, `buffer`, `editing`, `keyboard`, `display`, `os`).
- Commit at every green milestone. Small, reviewable commits per C function or
  function family.

## Phase plan (dependency order — do not skip ahead)

### Phase 0 — Object model and memory  [crate: lisp-core]
Sources: `src/lisp.h`, `src/alloc.c`
- Tagged `LispObject` handle (fixnum, symbol, cons, string, vectorlike, float,
  etc.), matching lisp.h's tagging scheme conceptually — but as an arena handle,
  never a pointer (see Safety policy).
- Obarray and symbol interning; `nil`/`t`/keywords.
- Mark-sweep GC over typed arenas matching alloc.c semantics (weak refs,
  finalizers later). Zero unsafe.
Milestone: construct, intern, collect; unit tests for tagging round-trips.

### Phase 1 — Reader and printer  [crate: reader]
Sources: `src/lread.c`, `src/print.c`
- Full Elisp read syntax: chars, strings with escapes, `#'`, backquote forms,
  vectors, records, circular `#N=`/`#N#`, char tables read syntax.
- `prin1`/`princ`/`print` with print-circle, print-level, print-length.
Milestone: round-trip every file in `emacs/lisp/emacs-lisp/` through read→print→read.

### Phase 2 — Evaluator  [crate: eval]
Sources: `src/eval.c`, `src/data.c`, `src/fns.c`, `src/floatfns.c`
- Special forms (`if`, `let`/`let*`, `setq`, `quote`, `function`, `progn`,
  `while`, `condition-case`, `unwind-protect`, `catch`/`throw`, ...).
- specpdl: dynamic binding, unwind records; `signal`/error hierarchy.
- `funcall`/`apply`, subr registry (our DEFUN equivalent: a Rust macro).
- Core primitives from data.c/fns.c (type predicates, arithmetic, sequences,
  plists, hash tables, equality family).
Milestone: REPL passes a golden-test corpus diffed against `emacs --batch`.

### Phase 3 — Buffers and text  [crate: buffer]
Sources: `src/buffer.c`, `src/insdel.c`, `src/marker.c`, `src/intervals.c`,
`src/textprop.c`, `src/character.c`, `src/charset.c` (minimal)
- Gap buffer with byte/char position duality (multibyte from day one).
- Markers with insertion-type semantics; adjustment on insert/delete.
- Buffer-local variables (integrates with Phase 2 specpdl — careful here).
- Interval tree for text properties.
Milestone: scripted edit sequences produce byte-identical buffers vs real Emacs.

### Phase 4 — Editing, search, syntax  [crate: editing]
Sources: `src/editfns.c`, `src/cmds.c`, `src/casefiddle.c`, `src/search.c`,
`src/regex-emacs.c`, `src/syntax.c`
- Point/region primitives, insertion/deletion commands, case ops.
- Ported regex-emacs engine; `re-search-forward`, match data.
- Syntax tables, `forward-word`, `forward-sexp`, parse-partial-sexp.
Milestone: regex golden suite (use Emacs's own `test/src/regex-emacs-tests.el`
corpus) fully green.

### Phase 5 — Command loop and keymaps  [crate: keyboard]
Sources: `src/keyboard.c`, `src/keymap.c`, `src/callint.c`
- Key sequence reading, prefix maps, `define-key`/`lookup-key`.
- The command loop: read → lookup → `call-interactively`; `interactive` specs.
- this-command, last-command, prefix arguments, keyboard macros.
Milestone: drive editing end-to-end from synthetic key event streams.

### Phase 6 — Display  [crate: display]
Sources: `src/dispnew.c`, `src/window.c`, `src/frame.c`, `src/term.c`,
then `src/xdisp.c` (largest file in Emacs; slice it carefully)
- Terminal frames first. Glyph matrices, desired vs current matrix diffing.
- Window tree, mode line, basic faces.
- xdisp iterator incrementally: plain text → overlays/invisible text →
  line truncation/continuation → display properties.
Milestone: visually correct fundamental-mode editing in a terminal.

### Phase 7 — OS boundary and bootstrap  [crate: os]
Sources: `src/fileio.c`, `src/coding.c`, `src/process.c`, `src/sysdep.c`,
`src/emacs.c`, `src/lread.c` (load), plus `lisp/loadup.el`
- File I/O with coding systems (start: utf-8 + no-conversion; grow from there).
- Async subprocesses, pipes, signals.
- `load`, `require`, startup sequence.
Milestone: **the** milestone — bootstrap `loadup.el` from the real lisp/ tree.

## Working conventions for sessions

- At session start: read this file, run `cargo test --workspace`, check
  `PROGRESS.md` for current task, continue from there.
- Maintain `PROGRESS.md`: per-phase checklist of C functions ported / remaining,
  plus the unsafe ledger (every unsafe block: file, line, justification).
- When a C file is too large for one pass, split by function family and record
  the split in PROGRESS.md.
- Never mark a function done without a golden test or unit test.

## Repo layout

```
.
├── CLAUDE.md            # this file
├── PROGRESS.md          # living checklist
├── emacs/               # git clone of GNU Emacs (read-only reference)
├── Cargo.toml           # workspace
├── crates/
│   ├── lisp-core/
│   ├── reader/
│   └── ...
└── tests/golden/        # .el inputs + expected emacs --batch outputs
```
