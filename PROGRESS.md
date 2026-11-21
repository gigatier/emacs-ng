# PROGRESS

## Current status

**Phase 1 (reader) — milestone reached**: all **106/106** files in
`emacs/lisp/emacs-lisp/` round-trip through read→prin1 with output
**byte-identical** to the GNU Emacs 30.2 oracle reading/printing the
same files (`crates/reader/tests/golden_corpus.rs`). Phase 0 milestone
previously reached. Next: Phase 2 (evaluator: eval.c, data.c, fns.c).

- Reference tree: `./emacs` pinned to tag **emacs-30.2** (read-only,
  gitignored).
- Differential-test oracle: GNU Emacs **30.2**, located by
  `crates/test-oracle` (`$EMACS_ORACLE`, then `./.oracle/bin/emacs`,
  then the legacy brew keg, then `/nix/store/*-emacs-30.2`); only an
  exact `GNU Emacs 30.2` `--version` is accepted. On the dev Mac the
  brew keg is gone (brew `emacs` is 31.1 now) and the PATH `emacs` is a
  nix symlink into the 32.0.50 `/Applications/Emacs.app`. That app works
  when run directly, but through the symlink batch mode cannot locate
  the bundle's resources, and it is the wrong version regardless. The
  oracle is the nix-store 30.2 pinned as a GC-rooted, gitignored
  `./.oracle` symlink.
- **Re-verified 2026-11-21** with the oracle live (no SKIP lines):
  72 tests pass, incl. 106/106 corpus files byte-identical, obarray
  bucket layouts identical, ~200 edge forms identical. Between June and
  this date every oracle-backed test had been silently skipping (brew
  keg removed) while reporting `ok`; that silent-skip path no longer
  exists.
- Toolchain: stable workspace layout, edition 2024. `cargo fmt --check`
  has pre-existing drift in the June sources (import ordering etc.);
  only files touched on 2026-11-21 are fmt-clean. A formatting-only
  commit is pending.

## Unsafe ledger

**Empty.** Zero `unsafe` blocks in the workspace.
(`unsafe_code = "forbid"` is enforced workspace-wide via
`[workspace.lints]` plus `#![forbid(unsafe_code)]` in each crate root.)

## Phase 0 — lisp-core

### Ported (each has a `/// C:` doc comment and tests)

lisp.h object representation:
- [x] `Lisp_Object` 64-bit LSB tagging (`enum Lisp_Type` values, `GCTYPEBITS`,
      `INTTYPEBITS`) as arena handles — `object.rs`
- [x] `make_fixnum` / `XFIXNUM` / `FIXNUMP` (62-bit fixnums; dual Int0/Int1
      tags; `MOST_POSITIVE_FIXNUM` = 2305843009213693951 matches oracle)
- [x] `XTYPE`, `NILP`, type predicates; `Qnil` == all-zero word; `EQ` =
      word equality (derived `PartialEq`)
- [x] `struct Lisp_Symbol` fields incl. `interned`/`trapped_write`/
      `declared_special`/`next` — `symbol.rs`
- [x] `struct Lisp_String` (bytes + nchars + multibyte flag) — `string.rs`
- [x] `struct Lisp_Cons`, plain vectors, `struct Lisp_Obarray` as
      `Vectorlike` enum variants — `cons.rs`, `vector.rs`, `obarray.rs`

alloc.c:
- [x] `Fcons`, `list1..listn` (`Heap::cons`, `Heap::list`)
- [x] `make_float` (fresh object per call; equal floats never eq)
- [x] `make_string` (multibyte iff non-ASCII for `&str` input),
      `make_unibyte_string`, `make_multibyte_string`
- [x] `make_vector`
- [x] `Fmake_symbol` + `init_symbol` defaults
- [x] `garbage_collect`: mark roots = lispsym builtins +
      staticpro'd initial obarray + explicit root stack
- [x] `process_mark_stack`: iterative worklist; symbol marks its whole
      bucket chain (`nextsym` loop) and marks its name string directly;
      cons skips nil cdr; PVEC_OBARRAY pushes all buckets
- [x] sweep family → generic `Arena::sweep` (free-list reuse, mark reset)
- [x] `consing_until_gc` / `gc_cons_threshold` (`GC_DEFAULT_THRESHOLD` =
      800000) / `maybe_gc` — **allocation never collects** (the safepoint
      invariant; documented in `heap.rs` module docs)

lread.c obarray machinery:
- [x] `make_obarray`, `obarray_default_bits` (3), `obarray_max_bits` (31),
      initial obarray bits = 15
- [x] `obarray_index` = `knuth_hash(reduce_emacs_uint_to_hash_hash(
      hash_string(...)))` — `hash_string` (fns.c word-at-a-time, fixed
      little-endian), `sxhash_combine`, both reducers ported exactly
- [x] `oblookup` (compares nbytes AND nchars AND bytes; unibyte/multibyte
      same-byte names coexist)
- [x] `intern_sym` (front-of-chain insert; keyword self-binding +
      constant + special, initial obarray only), `intern_driver` path
      (`Fintern` equivalent `Heap::intern`/`intern_in`)
- [x] `Fintern_soft` (string and symbol-identity forms)
- [x] `Funintern` (symbol-arg only removes that symbol; stale `next`
      left in place exactly like C — marking through it preserved)
- [x] `grow_obarray` (double when count > size; ascending-bucket,
      front-to-back rehash)
- [x] `define_symbol` / `init_obarray_once` (Qunbound uninterned;
      nil/t self-valued constants, declared special)
- [x] `DOOBARRAY`/`map_obarray` iteration order (`obarray_symbols`),
      `Finternal__obarray_buckets` (`obarray_buckets`)

### Differential validation (against the 30.2 oracle binary)

`crates/lisp-core/tests/differential_obarray.rs` — our obarray matches
real Emacs **bucket-for-bucket** on an adversarial name corpus (empty/
short/8-byte/long/shared-prefix/non-ASCII names, several growth
doublings, interleaved uninterns):
- [x] `mapatoms` iteration order identical
- [x] `internal--obarray-buckets` layout identical
- [x] layout after `unintern` of every 3rd symbol identical

### Deferred within Phase 0 (intentional, with rationale)

- Weak refs, finalizers — explicitly later per CLAUDE.md.
- Bool-vectors, records, char-tables read syntax objects — with Phase 1
  reader needs.
- `parse_str_as_multibyte` for arbitrary bytes (character.c) — first
  client is the Phase 1 reader; `&str` path implemented now.
- Symbol shorthands (`oblookup_considering_shorthand`,
  `Qobarray_cache`) — reader machinery, Phase 1.
- Legacy vector-as-obarray compat (`check_obarray_slow`) — needs
  Lisp-visible obarray API, Phase 2.
- `redirect` union variants (VARALIAS/LOCALIZED/FORWARDED) — Phase 2/3
  clients; documented on `Symbol`.
- `garbage-collect`'s Lisp return value, `gc-cons-percentage` — Phase 2.
- Bignum promotion on fixnum overflow — Phase 2 arithmetic.

### Known divergences from C (deliberate)

- Arena handles instead of tagged pointers; free lists are explicit
  index stacks, not intrusive chains (safety policy). Observable
  semantics (liveness, reuse) match; raw "addresses" differ.
- Builtin symbol *order* beyond {nil=0, t=1, unbound=2} won't match C's
  full `lispsym` table until later phases add the rest of the DEFSYMs.
  nil's index MUST stay 0 (Qnil == zero word).
- Purespace is not modeled at all (C 30.x still has remnants; pdumper
  made it vestigial). `pinned` flag dropped.
- Type errors panic (`XCAR` on non-cons, etc.) until Phase 2's
  signal/condition system replaces panics at the Lisp boundary.
- `hash_string` byte order fixed to little-endian (C uses host order;
  all supported targets are LE; differential tests pin it).
- Consing byte accounting approximates C's (allocator mechanics differ),
  so GC *timing* under `gc-cons-threshold` is close but not bit-identical.

## Phase 1 — reader and printer [crate: reader]

### Ported from lread.c (each with `/// C:` doc comments and tests)

- [x] `read0` with the explicit read stack (RE_list/RE_list_dot/
      RE_vector/RE_special/RE_numbered/RE_string_props) — deep nesting
      cannot overflow the Rust stack, like C 29+
- [x] Token dispatch: lists incl. dotted, vectors, strings, chars,
      `'`/`` ` ``/`,`/`,@` via (quote/function/backquote/comma/comma-at),
      comments, `#!` shebang, `#x #o #b #NrDIGITS` radix integers,
      `##` empty symbol, `#:` uninterned symbols, `#_` no-shorthand
      symbols, `#$` (nil outside load), `#N=`/`#N#` circular refs with
      the placeholder-repurposing optimization +
      `substitute_object_in_subtree`
- [x] `read_symbol` path: backslash quoting, multibyte names,
      number-vs-symbol decision via `string_to_number` prefix rule
- [x] `read_char_escape`: named escapes, `\M-/\S-/\H-/\A-/\s-` modifier
      chains, `\C-`/`\^` control stacking rules, 1–3 digit octal
      (0x80–0xFF → byte8), `\xHH..` (hex-with-modifiers; 2-digit 80–FF →
      byte8), `\uHHHH`/`\UHHHHHHHH`, `\N{U+HEX}`
- [x] `read_char_literal` (`?` syntax incl. byte8 → raw byte value and
      terminator checks)
- [x] `read_string_literal`: `\s`=SPC, `\SPC`/`\LF` elision, Ctl-SPC→NUL,
      shift-on-ASCII, meta→byte8|0x80, force_single/multibyte resolution,
      `str_as_unibyte` downgrade, `make_specified_string`
- [x] `string_to_number`: full state machine (LEAD_INT/TRAIL_INT/E_EXP/
      INTOVERFLOW), "1." is an integer, `1.0e+INF`, NaN-with-payload
      (mantissa from leading digits)
- [x] `string_props_from_rev_list` → `#("..." BEG END PLIST ...)`;
      `Fset_text_properties` minimal slice in lisp-core (validate_plist
      quirks incl. (P nil) wrapping and dotted-tail acceptance-then-
      listp-error, oracle-verified; canonical sorted non-overlapping
      intervals, no merging even for eq plists — oracle-verified)

### Ported from print.c

- [x] `print_object` with the explicit print stack (PE_list/PE_rbrac/
      PE_vector), ancestor-stack circularity backrefs (`#N`), 200-depth
      cap, tortoise-hare circular-list tails (`. #N)`)
- [x] `'x` / `#'x` sugar; backquote/comma printing gated on
      `new_backquote_output` (`,x` only inside an active backquote)
- [x] String escaping: `"` `\`, octalout for byte8 (1/2/3-digit rule
      with following-octal-digit disambiguation), print-escape-newlines/
      nonascii/control-characters flags
- [x] Symbol escaping: number-confusable names (shared scanner with
      string_to_number), leading `?`/`.`, the special-char set, `##` for
      empty names, `#:` under print-gensym
- [x] `float_to_string` + gnulib `dtoastr`: smallest precision ≥15 (1
      for subnormals/zero) that round-trips, %g formatting, ".0"
      fixups, INF/NaN-with-payload-and-sign
- [x] print-length ("..." truncation incl. vectors) and print-level
      ("..." for deep conses) matching C's exact placement
- [x] `printchar`: byte8 chars emit the *internal* overlong 0xC0/0xC1
      form on stdout (oracle-verified: `"\xff"` prints bytes `C1 BF`)

### lisp-core additions for Phase 1

- [x] `character.rs`: the internal multibyte encoding (`char_string`,
      `string_char_and_length`, byte8 overlong forms, 5-byte 0xF8 form,
      `str_as_unibyte`, `multibyte_chars_in_text`, modifier-bit consts)
- [x] Builtins: Qquote, Qfunction, Qbackquote, Qcomma, Qcomma_at
- [x] `make_specified_string`, `intern_bytes_in`, `vectorlike` accessor
- [x] `LispString.props` interval stand-in + GC tracing of plists
      (replaces "strings are leaves"; symbol names traced through too)

### Differential coverage (oracle = GNU Emacs 30.2)

- `golden_corpus.rs`: 106/106 emacs-lisp/ files byte-identical;
  self-round-trip idempotence; whole-corpus single-heap GC stress
- `differential.rs`: ~200 edge forms (numbers/floats incl. NaN payloads
  & extreme exponents, char modifier chains, string escapes, symbol
  escaping, quote family, circular labels, propertized strings) +
  print-length/level flag combinations

### Deferred within Phase 1 (corpus-free; explicit errors)

- `#s(...)` records & hash-table literals (need record/hash types).
- `#^[...]` char-tables, `#&N` bool-vectors, `#[...]` byte-code objects.
- `#@N` lazy doc strings (.elc only) and `load`-time machinery.
- `\N{CHARACTER NAME}` (needs the Unicode name table; `\N{U+HEX}` works).
- Bignum literals (fixnum-overflow reads error; Phase 2).
- Symbol shorthands (`read-symbol-shorthands`).
- `print-circle` labeling (`print_preprocess`) — needs hash tables;
  the default print-circle-nil behaviors (backrefs, cyclic tails) are
  implemented and oracle-verified.
- Error-path *transcripts* are not byte-compared (Phase 2 conditions);
  error/no-error parity is tested where the oracle accepts/rejects.

## Phase 2..7 — not started

## Conventions log

- One crate per phase; `crates/lisp-core` is Phase 0.
- Tests: unit tests in-module; semantics tests in `crates/*/tests/`.
  Golden corpus directory `tests/golden/` (workspace root) starts with
  Phase 1; format documented in its README.
- **No silent skips.** Differential tests obtain the oracle via
  `test_oracle::oracle()`, which panics with the candidates tried and
  the fix when no GNU Emacs 30.2 is found. The only opt-out is the
  explicit `EMACS_ORACLE=skip`, which prints a loud `SKIPPED (vacuous)`
  line. A test that quietly returns when its oracle is missing reports
  a vacuous pass, which is a defect, not a convention.
- Never use the `emacs` on PATH as the oracle (it has been 31.0.50 and
  32.0.50 dev builds). `crates/test-oracle` rejects anything that is not
  exactly `GNU Emacs 30.2`.
- Pin the oracle on nix with
  `nix-store --add-root "$PWD/.oracle" -r /nix/store/<hash>-emacs-30.2`
  so a `nix-collect-garbage` cannot remove it.
