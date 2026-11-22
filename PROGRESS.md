# PROGRESS

## Current status

**Phase 2 (evaluator) — in progress; core, numbers, hash-table,
string and `format` slices green (2026-11-21).** `crates/eval`
evaluates Elisp: `eval_sub`, funcall/apply, interpreted closures,
dynamic + lexical binding, the specpdl, catch/throw, condition-case,
handler-bind, signals with C's handler search, all of eval.c's special
forms, data.c with full bignum/float arithmetic, all of floatfns.c,
fns.c except its buffer-dependent functions (hash tables with C's exact
layout and weak tables swept by the GC, the string family, base64,
md5/sha), editfns.c's `format`/`format-message`/`message`/`propertize`
(`styled_format` ported in full, over a C-`printf` emulation), and the
alloc.c/print.c/lread.c primitives a REPL needs. The golden corpus
(`tests/golden/*.el`, 12 files, 1496 forms incl. error cases) is
**byte-identical** to the 30.2 oracle, also under GC stress
(`REMACS_GC_STRESS=1`). Phase 0 and Phase 1 milestones previously
reached (Phase 1: 106/106 corpus files byte-identical).
Size check (2026-11-21, after bool-vectors): 22.5K lines of Rust
(lisp-core 5.8K, reader 3.1K, eval 13.4K, test-oracle 0.2K;
`find crates -name '*.rs' | xargs cat | wc -l`)
against the 40.6K lines of C in scope for Phases 0–2 (lisp.h, alloc.c,
lread.c, print.c, eval.c, data.c, fns.c, floatfns.c, bignum.c); the
whole C core is 559K lines. (Figures of 31.8K–39.3K reported earlier
the same day were wrong: the shell glob used counted every file twice.) DEFUN coverage by C file (341 subrs defined; counted by
name against the C `DEFUN`s): eval.c 50/50, data.c 111/120,
fns.c 98/107, floatfns.c 25/25, alloc.c 17/22, print.c 9/11,
lread.c 12/20, character.c 7/10, editfns.c 11/80 (the rest is
buffer positions and text), doc.c 1/6 — every gap is listed under
"Deferred" below with its reason (an earlier figure of 94/107 for
fns.c was an overcount from a grep that missed multi-line
registrations).
**Bootstrap probe:** `byte-run.el` and `backquote.el` load, so `defun`
and `defmacro` work. `subr.el` stops on keymap construction
(`make-keymap`, `make-sparse-keymap`, `define-key`,
`set-keymap-parent`, `use-global-map`, `current-global-map`),
`make-variable-buffer-local`, `format-message`, and the variables
`system-type`, `emacs-version`, `minibuffer-local-map` — nothing else
in its load path is missing (measured by stubbing those and reloading).
Bool-vectors landed 2026-11-21 (alloc.c constructors, data.c's eight
`bool-vector-*` operations, the `#&N"…"` read/print syntax, and every
fns.c sequence primitive that branches on `BOOL_VECTOR_P`; corpus
`boolvector.el`, 254 forms). Next: Phase 3, whose char-tables and
buffer-locals (with a minimal keymap-construction subset of keymap.c)
are what `subr.el` needs.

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
- Toolchain: stable workspace layout, edition 2024. The workspace is
  `cargo fmt --all --check` clean and `cargo clippy --workspace
  --all-targets` clean (formatting-only commit landed 2026-11-21).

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

- Finalizers — explicitly later per CLAUDE.md. (Weak hash tables
  landed with Phase 2: `mark_and_sweep_weak_table_contents` /
  `sweep_weak_table` ported in `heap.rs`, fixpoint over all weak
  tables, then entry removal; `survives_gc_p` per type.)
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
- Bignum promotion on fixnum overflow — done in Phase 2
  (`Vectorlike::Bignum`, `Heap::make_integer`).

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

- ~~`#s(...)` records & hash-table literals~~ — done in Phase 2
  (`record_from_list`, `hash_table_from_plist`).
- ~~`#&N"…"` bool-vectors~~ — done in Phase 2 (`read_bool_vector`,
  `print_bool_vector`, incl. the old one-byte-too-many input form).
- `#^[...]` char-tables, `#[...]` byte-code objects.
- `#@N` lazy doc strings (.elc only) and `load`-time machinery.
- `\N{CHARACTER NAME}` (needs the Unicode name table; `\N{U+HEX}` works).
- ~~Bignum literals~~ — done in Phase 2: `string_to_number` returns
  bignums via `make_integer_from_digits`, the printer prints them.
- Symbol shorthands (`read-symbol-shorthands`).
- `print-circle` labeling (`print_preprocess`) — needs hash tables;
  the default print-circle-nil behaviors (backrefs, cyclic tails) are
  implemented and oracle-verified.
- Error-path *transcripts* are not byte-compared (Phase 2 conditions);
  error/no-error parity is tested where the oracle accepts/rejects.

## Phase 2 — evaluator [crate: eval]

### Architecture decisions (see `crates/eval/src/lib.rs` docs)

- Non-local exits are `Result<LispObject, Unwind>` propagated with `?`.
  The handler *search* still happens at signal time exactly like
  `signal_or_quit` (handler-bind handlers run before unwinding, with
  `SKIP_CONDITIONS` masking); the `Unwind` carries the index of the
  handler-stack entry that catches it. Dynamic bindings / unwind forms
  are undone frame by frame (`unbind_to`), innermost first, as
  `unwind_to_catch` does. An error while unwinding supersedes the one in
  flight (C: the newer longjmp wins).
- GC safepoints are C's: `eval_sub`/`funcall` entry and
  `garbage-collect`. Roots: specpdl (bindings, unwind forms, backtrace
  frames holding evaluated args), handler stack, symbol cells, and an
  explicit root stack for Rust temporaries (`let` temps, `prog1`,
  `mapcar` accumulators, hook lists, sort keys, in-flight error
  objects). `REMACS_GC_STRESS=1` collects at every safepoint with slot
  reuse disabled so a missed root trips the arena liveness assertion.
- Subrs: `Subr` descriptor object in lisp-core (name, arity) + fn
  pointer table in the evaluator. Fixed-arity subrs receive nil-padded
  args like `funcall_subr`; special forms receive the unevaluated list.
- Built-in variables (`DEFVAR_LISP/INT/BOOL`) are `Redirect::Forwarded`
  symbols whose value lives in the value cell; `set_internal` applies
  the forwarding type rules (Int → `wrong-type-argument integerp`,
  Bool → t/nil, `makunbound` demotes to a void plain variable).
- `(lambda ...)` as a form, `defun`, `defmacro`, `when`, `error`,
  `string=` etc. are Lisp (byte-run.el/subr.el) and are *not* defined
  by the C core; corpus files use `#'(lambda …)`, `defalias` +
  `(macro . FN)`, `(signal 'error '("…"))`. See tests/golden/README.md.

### Ported from eval.c (each `/// C:`-tagged; golden-tested)

- [x] `eval_sub` (lexical lookup via `internal-interpreter-environment`,
      backtrace frame, `max-lisp-eval-depth` → `excessive-lisp-nesting`,
      `CHECK_LIST` of args, arity check, UNEVALLED/MANY/fixed subr
      calls, closures, `autoload` retry, macro expansion with
      `lexical-binding` + `macroexp--dynvars` bound, lambda lists,
      `invalid-function`/`void-function` cases)
- [x] `Ffuncall`/`funcall_general`/`funcall_subr`/`funcall_lambda`
      (`&optional`/`&rest` validation, lexical vs dynamic arg binding),
      `apply_lambda`, `Fapply` (nil-padding optimization), `apply1`,
      `call0..3`, `FUNCTIONP`
- [x] `specbind` (alias following, trapped writes via `set_internal`),
      `record_unwind_protect` (Lisp forms and Rust fns), `unbind_to`
      (`quit-flag` save/restore, eval-depth restore), `do_one_unbind`
- [x] Special forms: `or and if cond progn prog1 setq quote function
      defvar defconst let let* while catch unwind-protect condition-case`
- [x] `Ffunction` → interpreted closures (docstring/`:documentation`/
      `interactive` slot rules), `make-interpreted-closure`
- [x] `defvar-1`, `defconst-1`, `internal--define-uninitialized-variable`
      (`lexbound_p` check), `internal-make-var-non-special`,
      `default-toplevel-value`, `set-default-toplevel-value`,
      `defvaralias` (cyclic check, constant/forwarded/let-bound errors,
      value migration, watcher propagation), `special-variable-p`
- [x] `internal_lisp_condition_case` (`:success`, handler validation
      message via princ, lexical binding of VAR), `internal_catch`,
      `Fthrow` (CATCHER_ALL conses tag/value), `no-catch`
- [x] `Fsignal`/`signal_or_quit` (peculiar-error, memory-full data
      form, `Fget` type check), `find_handler_clause`, `handler-bind-1`
- [x] `Fmacroexpand` (environment aliases, autoload-do-load with
      MACRO-ONLY), `Fautoload`, `Fautoload_do_load` (through `load`)
- [x] `Feval`, `run-hooks`, `run-hook-with-args*`, `run-hook-wrapped`
      (local `t` → global value), `functionp`, `func-arity` +
      `lambda_arity`, `commandp`, `funcall-with-delayed-message`
      (message timer not applicable in batch)
- [x] `syms_of_eval` variables (`max-lisp-eval-depth` 1600, `quit-flag`,
      `inhibit-quit`, `debug-*`, `debugger`, `internal-interpreter-
      environment` uninterned, `internal-make-interpreted-closure-
      function`, …)
- [x] Backtrace family (`backtrace.rs`): `backtrace-frame--internal`,
      `mapbacktrace`, `backtrace-debug`, `backtrace-eval`,
      `backtrace--locals` (`get_backtrace_frame` with the `(OFFSET .
      FUNCTION)` base form, `backtrace_frame_apply`, `specpdl_unrewind`'s
      swap-in-place unwind/rewind for both plain and forwarded
      bindings), `backtrace--frames-from-thread` (no thread objects: the
      `CHECK_THREAD` failure). Frames show their unevaluated forms until
      every argument is evaluated, exactly as C (`set_backtrace_args`
      after the argument loop; the evaluated values are rooted in a
      separate `pending` slot meanwhile). eval.c is fully ported except
      the debugger entry (`debug-on-exit` is recorded but `call_debugger`
      is not invoked on frame exit — there is no debugger to call).

### Ported from data.c

- [x] All type predicates (char-table/buffer/marker/thread predicates
      return nil: those types are later phases; `bool-vector-p` is real);
      `type-of`, `cl-type-of`
- [x] Bool-vectors (`crates/lisp-core/src/boolvector.rs`,
      `crates/eval/src/boolvec.rs`): `make-bool-vector bool-vector
      bool-vector-p bool-vector-exclusive-or bool-vector-union
      bool-vector-intersection bool-vector-set-difference
      bool-vector-subsetp bool-vector-not bool-vector-count-population
      bool-vector-count-consecutive` with `bool_vector_binop_driver`'s
      DEST contract (nil when DEST is unchanged, `wrong-length-argument`
      with the sizes) and `aref`/`aset`/`length`/`elt`/`copy-sequence`/
      `reverse`/`nreverse`/`fillarray`/`append`/`vconcat`/`mapcar`
      family/`equal`/`sxhash-equal`/`value<` (`bool_vector_cmp`)
      branches; bits packed little-endian in bytes as in C, padding
      bits kept zero.
- [x] `car cdr car-safe cdr-safe setcar setcdr`
- [x] Symbol cells: `boundp fboundp makunbound fmakunbound
      symbol-function symbol-plist symbol-name bare-symbol fset defalias
      (function-history, defalias-fset-function hook) setplist
      symbol-value set default-boundp default-value set-default
      indirect-variable indirect-function`, `find_symbol_value` /
      `set_internal` / `set_default_internal` with `VarAlias`,
      `Forwarded`, `NoWrite` (keyword self-set allowed) and `Trapped`
- [x] Variable watchers: `add-variable-watcher`, `remove-variable-
      watcher`, `get-variable-watchers`, `notify_variable_watchers`
- [x] `aref`/`aset` (strings incl. unibyte→multibyte promotion and
      byte-length changes; records; closures), `interactive-form`,
      `command-modes`, `subr-arity`, `subr-name`
- [x] Arithmetic (fixnum, bignum, float): `+ - * / % mod 1+ 1- max min
      logand logior logxor lognot logcount ash = < > <= >= /=` —
      `arith_driver` (i64 checked ops, falling into
      `bignum_arith_driver` / `float_arith_driver` exactly where C's
      intmax_t overflows), `arithcompare` with the float/int
      tie-breaking and the bignum/inf/NaN cases (`mpz_cmp_d`),
      `integer_remainder`, `expt_integer` (±1/0 special cases, bignum
      exponent → `overflow-error`), `number-to-string`,
      `string-to-number` (base 2..16, bignums), `byteorder`,
      `most-positive-fixnum`/`most-negative-fixnum` constants
- [x] bignum.c: `make_integer` with `make_bignum_bits`'s
      `integer-width` check (`width < bits && 128 < bits`),
      `make_int`, `double_to_integer`, `bignum_to_double`;
      `integer-width` as a `DEFVAR_INT` (bignum/float assignment →
      `overflow-error` / `wrong-type-argument integerp`). Invariant
      kept in lisp-core: a `Vectorlike::Bignum` never holds a fixnum-
      range value. Huge `ash`/`expt` results that the width check
      would reject are refused before computing them (C computes then
      rejects; observable behavior identical).
- [x] character.c: `characterp`, `max-char`, `string`, `unibyte-string`

### Ported from floatfns.c (complete: all 25 DEFUNs)

- [x] `acos asin atan cos sin tan isnan copysign frexp ldexp exp expt
      log sqrt abs float logb fceiling ffloor fround ftruncate ceiling
      floor round truncate`
- [x] `rounding_driver` with `rescale_for_division`,
      `double_integer_scale`, the infinite-denominator shortcut, the
      fixnum fast path (`ceiling2 floor2 truncate2 round2`) and the
      bignum divisions (`rounddiv_q` round-half-even), `fmod_float`,
      `emacs_rint`; `ilogb`/`scalbn`/`frexp` implemented on the IEEE
      bit layout (subnormals included) rather than via libm
- libm transcendental results come from Rust std → the platform libm,
  the same library the oracle links on this machine; the corpus pins
  exactly representable values plus `atan 1 1`, `exp 1`, `sqrt 2`
  (correctly rounded on every libm we know of)

### Ported from fns.c (core subset)

- [x] `FOR_EACH_TAIL` (Brent cycle detection, `circular-list`), with
      C's exact `CHECK_LIST_END` data (the dotted tail where C uses
      the advanced variable)
- [x] `length safe-length length< length> length= proper-list-p nth
      nthcdr (cycle-aware incl. the bignum-N modular fix-up) elt take
      ntake memq memql member assq assoc
      (TESTFN) rassq rassoc delq delete nreverse reverse nconc append
      concat vconcat copy-sequence copy-alist substring
      substring-no-properties fillarray identity random`
- [x] `get put plist-get plist-put plist-member` (PREDICATE forms,
      `overriding-plist-environment`, `plistp` errors)
- [x] `eql equal equal-including-properties` (`internal_equal` with
      depth-10 cycle table, depth-200 error); the walk itself is
      `Heap::internal_equal` in lisp-core (`equal.rs`) so the reader
      can build `equal`-keyed table literals; `intervals_equal_1` with
      `use_equal` for `compare_string_intervals`
- [x] Hash tables (`hashtable.rs` in lisp-core + `hash.rs` in eval):
      `make-hash-table` (keyword parsing in C's check order, obsolete
      `:rehash-*` accepted, `DEFAULT_HASH_SIZE` 0), `gethash puthash
      remhash clrhash maphash` (`DOHASH_SAFE` re-reads the size),
      `hash-table-count/-size/-test/-weakness/-rehash-size/
      -rehash-threshold/-p`, `copy-hash-table`,
      `define-hash-table-test` + user tests via
      `hash_table_user_defined_call` (table immutable and GC inhibited
      during the call → "hash table test modifies table"),
      `sxhash-eq/-eql/-equal/-equal-including-properties`,
      `internal--hash-table-histogram/-buckets/-index-size`. Layout is
      C's: `index` (2**index_bits), `hash`, `next`, `key_and_value`,
      free list, `HASH_UNUSED_ENTRY_KEY`; growth 0→6, ×4 up to 64 then
      ×2; `knuth_hash` bucket selection; the `sxhash_*` family
      including the pseudovector header bits for records/closures and
      `SXHASH_REDUCE`/`make_ufixnum` (negative results like C)
- [x] `mapcar mapc mapcan mapconcat` (length-bounded list walk)
- [x] `string-equal string-lessp string-bytes`
- [x] `sort` — Emacs 30 keyword API (`:key :lessp :reverse :in-place`)
      and the old `(sort SEQ PRED)` form; stable merge sort; `:reverse`
      keeps equal elements in order like sort.c; `value<` subset
- [x] `featurep provide require` (`require` via `load`)
- [x] String family (`strfns.rs`): `string-distance compare-strings
      string-version-lessp` (gnulib `filevercmp` ported in
      `filevercmp.rs`), `string-collate-lessp/-equalp` (the Darwin build
      fallback, see divergences), `string-make-multibyte/-unibyte
      string-as-multibyte/-unibyte string-to-multibyte/-unibyte`
      (character.c's `multibyte_length`, `parse_str_as_multibyte`,
      `str_as_multibyte`, `str_to_multibyte` ported in lisp-core),
      `clear-string` (incl. C's empty-multibyte quirk), `value<`
      (`value_cmp` with C's `type-mismatch` data), `widget-put/-get/
      -apply`, `base64-encode-string base64url-encode-string
      base64-decode-string` (tables and both state machines ported),
      `secure-hash-algorithms secure-hash md5` over strings (gnulib's
      md5/sha1/sha224/sha256/sha384/sha512 ported in `digest.rs`, pure
      Rust, FIPS/RFC vectors as unit tests), `string-search`,
      `object-intervals` (strings), `string_cmp`
- [x] character.c: `unibyte-char-to-multibyte multibyte-char-to-unibyte
      char-resolve-modifiers` (`char_resolve_modifier_mask` in lisp-core)

### Ported from editfns.c (the string half) and doc.c

- [x] `styled_format` (`editfns.rs`): the full spec grammar
      (`%N$`, flags `-+ #0`, width, precision), `%s %S %c %d %i %o %x
      %X %e %f %g %%`, the retry-as-multibyte loop with cached argument
      conversions, `binary-as-unsigned`, bignum and float arguments to
      the integer conversions (incl. the `%d` float truncation and the
      `double_to_integer` path for huge `%x`), excess-precision zeros
      (`USEFUL_PRECISION_MAX` = 1022, this platform's long double being
      double), the `beglen`/prefix/leading-zeros output assembly, quote
      curving for `format-message`, the `(format "%s" X)` identity
      shortcut, and text-property propagation from the format string
      (`discarded[]`/`info[]` translation) and from arguments
      (`extend_property_ranges`). `printf.rs` emulates the libc
      conversions (`%.*jd`, `%#.*jo/jx/jX`, `%+ #.*e/f/g` incl. C's `%g`
      rules, `inf`, unsigned `nan` as Darwin prints it).
- [x] `format format-message message message-box message-or-box
      propertize char-to-string byte-to-string string-to-char ngettext
      char-equal`, doc.c's `text-quoting-style`; variables
      `binary-as-unsigned text-quoting-style internal--text-quoting-flag
      standard-display-table case-fold-search inhibit-message
      last-nonmenu-event use-dialog-box`. Batch `message` writes to
      stderr exactly like `message_to_stderr` (pending-newline flag set
      by stdout printing, locale UTF-8 encoding).
- [x] textprop.c's string subset in lisp-core (`textprop.rs`):
      `add_text_properties_1` (`add_properties` with its prepend-new /
      replace-existing order, `interval_has_all_properties`, the C
      splitting, so `(propertize "a" 'x 1 'y 2)` prints `(x 1 y 2)`),
      `text_property_list`, `validate_plist`.

### Ported from alloc.c / print.c / lread.c (REPL needs)

- [x] `cons list vector make-vector make-list make-string make-symbol
      record make-record purecopy garbage-collect` (return value has C's
      shape with our counts), `make-byte-code make-closure
      garbage-collect-maybe memory-use-counts` (the `*_consed` counters
      live on `Heap::consed`)
- [x] `write-char flush-standard-output` (and `external-debugging-output`
      now follows `CHECK_FIXNUM` + `char_string`'s truncation / "Invalid
      character: %x" exactly), `obarray-clear`, `get-load-suffixes`
      with `load-suffixes` = `(".elc" ".el")` (no dynamic-module
      suffixes: this build has no modules) and `load-file-rep-suffixes`
- [x] `prin1 princ print terpri prin1-to-string error-message-string
      external-debugging-output`, `print_error_message` (file-error /
      end-of-file / user-error princ rule, "peculiar error"), streams:
      t/nil/`external-debugging-output`/function
- [x] `error()` via `doprnt` quote conversion (`` ` ``→‘, `'`→’ under
      the curve style the batch oracle shows), `error_fmt` with
      unconverted `%s` arguments
- [x] `read` (strings only), `read-from-string`, `intern intern-soft
      unintern mapatoms obarray-make obarrayp internal--obarray-buckets`
- [x] `load` (minimal: `load-path` search, `.el` suffix, UTF-8 only,
      `lexical-binding` cookie, `load-file-name`/`load-in-progress`
      bindings, `file-missing`), `readevalloop` reading one form at a
      time so earlier forms affect later reads
- [x] Error hierarchy of `syms_of_data` (`PUT_ERROR` table) incl.
      `file-error`/`file-missing`

### Differential coverage

- `crates/eval/tests/golden.rs`: every `tests/golden/*.el` through
  `remacs-eval --golden` vs `emacs -Q --batch -l driver.el` — 10/10
  files identical (special-forms 108 forms, functions 162, data 140,
  fns 164, printing 69, bignum 99, floatfns 78, hash 140, strings 109,
  format 67, backtrace 94). For format.el the stderr streams (batch
  `message`) are identical as well. backtrace.el only inspects frames
  inside its own functions: the frames below a top-level form belong to
  the test driver (driver.el in the oracle, Rust here) and differ.
- Two forms were dropped from the corpus because they cannot be
  compared: `(make-closure #'(lambda (x) x) 1)` aborts GNU Emacs
  itself (SIGABRT: `ASIZE` on an interpreted closure's cons
  environment), and `(garbage-collect-maybe N)` depends on allocator
  state (under GC stress every safepoint resets the consing counter).
- GC stress (`REMACS_GC_STRESS=1`) over the same corpus: identical.
- Emacs's own ERT suites (`emacs/test/src/*-tests.el`: fns 742
  `should` forms, data 241, lread 145, print 109, floatfns 65, eval 60)
  need ERT and subr.el, which cannot load yet. Cases that use only C
  primitives are mined into the corpus by hand (so far:
  `test-nthcdr-circular`, `test-bignum-hash`, `test-sxhash-equal`,
  `fns--define-hash-table-test`,
  `test-hash-function-that-mutates-hash-table`); the suites run as-is
  once the bootstrap files load.
- lisp-core unit tests (`heap_gc.rs`): weak-table semantics for every
  weakness kind, the fixpoint across tables, free-list reuse of swept
  slots.

### Deferred within Phase 2 (next slices)

- `internal_equal`'s depth-10 cycle table is a Rust `HashMap` (eq-keyed
  like C's table; not Lisp-visible).
- fns.c remainder, all buffer- or OS-dependent: `base64-encode-region`,
  `base64url-encode-region`, `base64-decode-region`, `buffer-hash`,
  `buffer-line-statistics`, `line-number-at-pos`, `object-intervals` on
  buffers, `secure-hash`/`md5` on buffers (Phase 3); `locale-info`
  (`setlocale`/`nl_langinfo`), `load-average` (sysdep) and
  `yes-or-no-p` (minibuffer) — Phases 5/7.
- alloc.c: `make-marker` (Phase 3), `make-finalizer`,
  `malloc-info`/`malloc-trim`/`memory-info` (OS).
- print.c: `print--preprocess` (print-circle; hash tables now make it
  possible), `redirect-debugging-output` (Phase 7).
- lread.c: `eval-buffer`/`eval-region` (Phase 3), `read-char`,
  `read-char-exclusive`, `read-event` (Phase 5), `locate-file-internal`
  (Phase 7), `read-positioning-symbols` and
  `lread--substitute-object-in-subtree` (symbols with position are not
  modeled).
- character.c: `char-width`/`string-width` (need `char-width-table`,
  Phase 3/4), `get-byte` (buffers).
- eval.c: `debug-on-error`/debugger entry (`call_debugger`, incl. on
  `debug-on-exit` frames), the autoload queue undo (`un_autoload`),
  `signal-hook-function`.
- data.c: `make-variable-buffer-local`/`make-local-variable`/`kill-local-
  variable` (Phase 3 buffer-locals; `local-variable-p` family returns
  nil), symbols-with-position (treated as absent).
- `print`: OVERRIDES argument, `print-circle` (needs hash tables),
  buffer/marker streams (Phase 3).
- `read` from buffers/stdin, `.elc`, coding systems (Phase 7).

### Known divergences from the full Emacs (not from the C core)

- Printing a closure that captures variables shows C's untrimmed
  environment (`((y . 1) t)`); the oracle shows `((y . 1))` because its
  preloaded cconv.el sets `internal-make-interpreted-closure-function`.
  Resolves itself once cconv.el loads (Phase 7).
- `error-message-string` of messages containing `` ` ``/`'` prints
  straight quotes; a full Emacs curves them via `substitute-command-keys`
  (help.el). Our `print_error_message` calls it when it is fboundp.
- `(garbage-collect)` numbers and `random` sequences differ by nature.
- `XHASH` is an address in C and an arena handle here, so `sxhash-eq`
  of a heap object, `sxhash-equal` of a symbol (or of anything
  containing one), and the bucket layout of `eq` tables keyed by heap
  objects differ from a given Emacs run — as they differ between two
  Emacs runs. Fixnums, floats, bignums, strings and structures of
  those hash identically (corpus-pinned).
- `compare-strings` with IGNORE-CASE and `char-equal` with
  `case-fold-search` fold ASCII only: `Fupcase`/`downcase` on a
  character need the case tables (casefiddle.c + characters.el,
  Phase 4). `case-fold-search` is a plain variable until buffer-locals.
- `format`'s `%s` width and precision measure columns with
  `char-width-table` in C (characters.el). Until that table exists
  (Phase 3) ASCII follows `CHARACTER_WIDTH` exactly (tab 8, controls
  2, newline 0), C1 controls and raw bytes are 4 (oracle-verified), and
  every other non-ASCII character counts 1 — wrong for East Asian wide
  characters (2) and combining marks (0); the corpus avoids them in
  width/precision specs.
- `internal--text-quoting-flag` starts as t (C: false, set to t by
  startup.el before any user code, in batch too), so `text-quoting-style`
  is `curve` like the running Emacs.
- `message` does not log to `*Messages*` (no buffers yet). `message-box`
  returns the text without a dialog, as the batch oracle does.
- `format` of integers through `%e/%f/%g` converts to double, which is
  what C does where `long double` is `double` (this platform); on x86-64
  glibc C would format a long double. `USEFUL_PRECISION_MAX` likewise
  follows this platform (1022). `string-collate-lessp`/`-equalp` implement the build
  without `__STDC_ISO_10646__` — Darwin's libc does not define it, so
  the reference Emacs on this machine is exactly that: `string-lessp`/
  `string-equal` with LOCALE and IGNORE-CASE ignored (corpus-pinned).
  On glibc Emacs would collate with `wcscoll`; not ported.
- `secure-hash`/`md5` encode a multibyte string with the UTF-8 family
  only (nil = the preferred system = utf-8 under this machine's
  `LANG`); any other coding-system symbol signals
  `coding-system-error` until coding systems arrive (Phase 7).
- `object-intervals` returns nil for a string whose properties were all
  removed, where C still reports its (nil-plist) interval tree.
- A `#s(hash-table test USER …)` literal: C's reader calls the user
  hash function while reading. Our reader has no evaluator, so the
  pairs are stored unhashed (`HashTable::frozen`) and the evaluator
  inserts them through the user test right after `read` returns
  (`thaw_read_object`) — same functions, same point in time. Only the
  reader crate's own tests can observe a frozen table (printed as its
  raw pairs).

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
