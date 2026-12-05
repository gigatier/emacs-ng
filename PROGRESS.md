# PROGRESS

## Current status

**Phase 3 (buffers and text) — in progress; buffers and buffer-local
variables slices green (2026-11-22). Phase 2 milestone reached.** `crates/eval` evaluates
Elisp: `eval_sub`, funcall/apply, interpreted closures, dynamic +
lexical binding, the specpdl, catch/throw, condition-case,
handler-bind, signals with C's handler search, all of eval.c's special
forms, data.c with full bignum/float arithmetic and bool-vectors, all of
floatfns.c, fns.c except its buffer-dependent functions (hash tables
with C's exact layout and weak tables swept by the GC, the string
family, base64, md5/sha), editfns.c's `format`/`format-message`/
`message`/`propertize` (`styled_format` ported in full), and the
alloc.c/print.c/lread.c primitives a REPL needs. `crates/buffer` (new)
holds buffer.c, marker.c, insdel.c, undo.c, the buffer-position half of
editfns.c and `find_newline`: gap-buffer text with byte/char duality,
markers with insertion types and adjustment, undo recording, the change
hooks, narrowing (incl. labeled restrictions), excursions, and
`DEFVAR_PER_BUFFER` variables (`buffer-undo-list`, `fill-column`, ...)
and `SYMBOL_LOCALIZED` variables (`make-variable-buffer-local`,
`make-local-variable`, `kill-local-variable`, `kill-all-local-variables`,
the binding swap on `set-buffer`) with C's `let` semantics
(`SPECPDL_LET_LOCAL`/`LET_DEFAULT`); `prin1-to-string` prints inside the
hidden `" prin1"` buffer as C does. The
object representation (`Vectorlike::Buffer`/`Marker`, GC marking,
`unchain_dead_markers`) is in lisp-core; the binary and golden harness
moved to `crates/remacs`, whose `--golden` driver now mirrors
`driver.el` exactly: the file sits in a `" *temp*"` buffer that stays
current and `read` advances point in it. The golden corpus
(`tests/golden/*.el`, 16 files, 2155 forms incl. error cases) is
**byte-identical** to the 30.2 oracle, also under GC stress
(`REMACS_GC_STRESS=1`). Phase 0 and Phase 1 milestones previously
reached (Phase 1: 106/106 corpus files byte-identical).
Size check (2026-12-05, after the char-table slice): 32.9K lines of
Rust (lisp-core 8.2K, reader 3.3K, eval 15.9K, buffer 5.0K, remacs
0.3K, test-oracle 0.2K; `find crates -name '*.rs' | xargs cat | wc -l`)
against the 58.6K lines of C in scope for Phases 0–3 so far (lisp.h,
alloc.c, lread.c, print.c, eval.c, data.c, fns.c, floatfns.c, bignum.c,
buffer.c, buffer.h, insdel.c, marker.c, undo.c, editfns.c, chartab.c);
the whole C core is 559K lines. DEFUN coverage by C file (446 subrs
defined;
counted by name against the C `DEFUN`s, our side via
`grep -rhoE 'S_[A-Z0-9_]+ = "[^"]+"' crates/*/src | sort -u | wc -l`):
eval.c 50/50, data.c 114/120
(the six left are native-comp, symbols-with-position and user-ptr),
fns.c 98/107, floatfns.c 25/25, alloc.c 18/22, print.c 9/11,
lread.c 12/20, character.c 7/10, editfns.c 60/80, buffer.c 30/53,
marker.c 7/7, insdel.c 1/1, undo.c 1/1, chartab.c 13/13, doc.c 1/6 —
every gap is listed
under "Deferred" below with its reason.
**Bootstrap probe:** `byte-run.el` and `backquote.el` load, so `defun`
and `defmacro` work. `subr.el` stops on keymap construction
(`make-keymap`, `make-sparse-keymap`, `define-key`,
`set-keymap-parent`, `use-global-map`, `current-global-map`) and the
variables `system-type`, `emacs-version`, `minibuffer-local-map` —
nothing else in its load path is missing (measured by stubbing those and
reloading).
**Latest slice (2026-12-05):** char-tables — chartab.c complete
(13/13 DEFUNs), the `#^[...]`/`#^^[...]` read and print syntax, and the
`aref`/`aset`/`length`/`copy-sequence`/`fillarray`/`equal`/`sxhash`
integration; golden `chartab.el` (211 forms) byte-identical.
**Next (in order):** intervals/text properties on buffer text,
overlays, and a minimal keymap-construction subset of keymap.c — what
`subr.el` needs; then case tables (casetab.c) and syntax tables, which
char-tables now make possible. The five Rust-idiom tasks from the
2026-11-22 review are done (see "Rust idiom tasks" below).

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

## Phase 3 — buffers and text [crate: buffer]

### Architecture
- `struct buffer` / `struct buffer_text` / `struct Lisp_Marker` live in
  lisp-core (`buffer.rs`, `marker.rs`) as `Vectorlike::Buffer(Box<..>)`
  and `Vectorlike::Marker`, so the GC marks the `BVAR` slots and
  base buffer (C: `mark_buffer`) and drops dead markers from each live
  buffer's chain before sweeping (C: `unchain_dead_markers`); the marker
  chain itself is weak, as in C. `Vbuffer_alist` and `buffer_defaults`
  are rooted in `Heap`.
- The gap buffer is `BufferText` (`gap_left`/`gap_right`/`make_gap` as
  in insdel.c; the reference Darwin build never shrinks the gap and
  neither do we; `GAP_BYTES_DFL` 2000, initial gap 20, `modiff_incr`
  logarithmic — all pinned by the corpus via `gap-position`/`gap-size`/
  `buffer-modified-tick`). `BUF_FETCH_BYTE` at `Z` yields C's `'\0'`
  anchor.
- Char/byte position conversion is marker.c's `CONSIDER` scan from the
  closest of PT/GPT/BEGV/ZV/BEG/Z (identical results; C additionally
  consults and plants cache markers — see divergences).
- Lisp-visible primitives are free functions in `crates/buffer` over
  `eval::Interp` (a crate cannot add inherent methods to `Interp`);
  `buffer::init` registers them and creates `*scratch*` (C:
  `init_buffer_once` + `syms_of_*` + `init_buffer`). The binary that
  wires every phase is `crates/remacs`.
- `Interp.current_buffer`, `set_buffer_internal`, `DEFVAR_PER_BUFFER`
  (`Fwd::BufferObj`) and the `LetKind::{Plain,Local,Default}` specpdl
  kinds live in eval, because `find_symbol_value`/`set_internal`/
  `specbind`/`unbind_to` branch on them (C: data.c, eval.c).
- File-scope C globals of the ported files (`combine_after_change_list`,
  `pending_boundary`, `labeled_restrictions`, `point_before_last_
  command_or_undo`, ...) are rooted `Interp::globals` slots registered
  at init.

### Ported from buffer.c
- [x] `get-buffer get-buffer-create generate-new-buffer-name buffer-name
      buffer-last-name buffer-file-name buffer-base-buffer buffer-live-p
      buffer-list current-buffer set-buffer rename-buffer other-buffer
      kill-buffer bury-buffer-internal set-buffer-major-mode erase-buffer
      buffer-enable-undo barf-if-buffer-read-only set-buffer-multibyte
      buffer-modified-p set-buffer-modified-p restore-buffer-modified-p
      buffer-modified-tick internal--set-buffer-modified-tick
      buffer-chars-modified-tick force-mode-line-update` plus
      `buffer-local-value buffer-local-variables` (eval), `reset_buffer`,
      `reset_buffer_local_variables` (per-buffer part), `init_buffer_once`
      defaults, all `DEFVAR_PER_BUFFER` variables (65) with their
      `choice`/`range`/function predicates (`wrong_choice`,
      `wrong_range`), `enable-multibyte-characters` read-only, the
      buffer.c `DEFVAR`s.
### Ported from marker.c (complete) and alloc.c/editfns.c marker constructors
- [x] `make-marker marker-buffer marker-position marker-last-position
      set-marker copy-marker marker-insertion-type
      set-marker-insertion-type point-marker point-min-marker
      point-max-marker mark-marker`; `attach_marker`, `unchain_marker`,
      `set_marker_internal` (restricted/unrestricted, clipping, byte
      position trust rules), `build_marker`; markers in `equal`,
      `sxhash-equal`, `value<`, and as positions everywhere
      (`fix_position`, `CHECK_FIXNUM_COERCE_MARKER`).
### Ported from insdel.c
- [x] `insert_1_both insert_from_string(_1) insert_from_buffer(_1)
      insert{,_and_inherit,_before_markers,_before_markers_and_inherit}
      del_range del_range_1 del_range_both del_range_2 replace_range
      copy_text chars_in_text adjust_markers_for_{insert,delete,replace}
      adjust_markers_bytepos adjust_point prepare_to_modify_buffer(_1)
      modify_text signal_before_change signal_after_change
      run_undoable_change combine-after-change-execute` and the
      `combine-after-change-calls`/`inhibit-modification-hooks` variables.
### Ported from undo.c
- [x] `record_insert record_delete record_marker_adjustments
      record_first_change record_point record_change prepare_record
      undo-boundary` and the undo variables (C defaults).
### Ported from editfns.c (buffer-position half)
- [x] `point goto-char point-min point-max buffer-size region-beginning
      region-end gap-position gap-size position-bytes byte-to-position
      following-char preceding-char bobp eobp bolp eolp char-after
      char-before insert insert-and-inherit insert-before-markers
      insert-before-markers-and-inherit insert-char insert-byte
      buffer-substring buffer-substring-no-properties buffer-string
      insert-buffer-substring compare-buffer-substrings
      subst-char-in-region delete-region delete-and-extract-region widen
      narrow-to-region internal--labeled-narrow-to-region
      internal--labeled-widen save-restriction save-excursion
      save-current-buffer pos-bol pos-eol line-beginning-position
      line-end-position constrain-to-field` (the field part needs text
      properties: it returns NEW-POS as C does when no field is present);
      `set_point`/`set_point_both`/`set_point_from_marker`
      (intervals.c, without intervals), `validate_region`,
      `make_buffer_string(_both)`, the labeled-restriction machinery.
### Ported from search.c
- [x] `find_newline find_newline_no_quit find_before_next_newline
      scan_newline_from_point` (no newline cache; identical results).
### Ported from chartab.c (complete: all 13 DEFUNs; 2026-12-05)
- [x] Object layout in lisp-core (`chartab.rs`): `Vectorlike::CharTable`
      (`defalt parent purpose ascii contents[64] extras`) and
      `Vectorlike::SubCharTable` (`depth min_char contents`), the
      `chartab_size/chars/bits` tables, `CHAR_TABLE_STANDARD_SLOTS` (68),
      `SUB_CHAR_TABLE_OFFSET` (1), GC marking of every slot, and the
      `struct Lisp_Vector` view (`Heap::vector_view_len/ref/set`) that
      `equal`, `sxhash`, the printer and the reader's `#N=` substitution
      use (`aref` indexes a char-table by character instead).
- [x] `char_table_ref char_table_ref_and_range char_table_set
      char_table_set_range char_table_ascii copy_char_table` and their
      `sub_char_table_*` halves as `Heap` methods (no Lisp calls);
      `uniprop_table_uncompress` (simple and run-length forms).
- [x] `make-char-table char-table-subtype char-table-parent
      set-char-table-parent char-table-extra-slot
      set-char-table-extra-slot char-table-range set-char-table-range
      optimize-char-table map-char-table unicode-property-table-internal
      get-unicode-property-internal put-unicode-property-internal`,
      `map_char_table`/`map_sub_char_table` (Lisp-function flavor; the
      same range cons is passed to the function and mutated afterwards,
      as in C), the uniprop decoder and encoders (including C's quirk of
      appending the computed index, not the value, in the numeric
      encoder), `uniprop_table`, `char-code-property-alist`.
- [x] Integration: `char-table-p` (was a stub), `vector-or-char-table-p`,
      `arrayp`/`sequencep`, `aref`/`aset` (`CHECK_CHARACTER` on the
      index), `length` (= `MAX_CHAR`), `elt`, `copy-sequence`,
      `fillarray` (contents and default only — the stale `ascii` cache
      is C's behavior), `mapcar`/`mapc`/`mapcan`/`mapconcat` (`listp`
      error after `length`), `equal` (slot by slot; a sub-char-table's
      depth/min_char word compares like C's raw slot 0), `sxhash-equal`
      (`sxhash_vector` over the slot view; 42 for a sub-char-table),
      `type-of`/`cl-type-of`, and `delete` on a non-sequence now signals
      `sequencep` as C does (it signalled `listp`).
- [x] Reader: `#^[...]` (`invalid-read-syntax "Invalid size
      char-table"`), `#^^[DEPTH MIN-CHAR ...]` (C's `error`s in C's
      order: size of, depth, size in, minimum character), the `#^x` /
      `#^^x` messages, `#N=` substitution into both (a sub-char-table
      from index 2, as C). Printer: `#^[...]`, `#^^[DEPTH MIN_CHAR ...]`
      with print-length counting the header word; print-level does not
      apply to vectorlikes in 30.2.

### Ported in eval for this phase
- [x] `read` from a buffer stream (point advances as in C; `end-of-file`
      leaves point at ZV), `bufferp markerp integer-or-marker-p
      number-or-marker-p local-variable-p local-variable-if-set-p`,
      `type-of`/`cl-type-of` → `buffer`/`marker`, `value<` on buffers
      (by name) and markers, the `run-hooks` variable, `mark-inactive`
      error.
### Buffer-local variables (data.c `SYMBOL_LOCALIZED`, buffer.c)
- [x] `struct Lisp_Buffer_Local_Value` as `lisp_core::Blv`
      (`Redirect::Localized(BlvIdx)`), `make_blv`,
      `swap_in_symval_forwarding`, `swap_in_global_binding` (also run by
      the GC for a killed `where`, as `mark_localized_symbol` does), the
      localized branches of `find_symbol_value`, `boundp`, `set_internal`
      (incl. local-if-set binding creation and `let_shadows_buffer_
      binding_p`), `default_value`, `set_default_internal`,
      `local-variable-p`, `local-variable-if-set-p`, `buffer-local-value`,
      `buffer-local-variables` (`buffer_lisp_local_variables` + per-buffer
      slots in C's order), `variable-binding-locus`,
      `make-variable-buffer-local`, `make-local-variable`,
      `kill-local-variable`, `kill-all-local-variables` with the full
      `reset_buffer_local_variables` (`permanent-local`,
      `permanent-local-hook` incl. C's unconditional `Fnreverse`),
      `specbind`'s `LET_LOCAL`/`LET_DEFAULT` choice via `blv_found`, the
      forwarded-binding swap in `set_buffer_internal_2`, the watcher
      `where` defaulting of `notify_variable_watchers`; `case-fold-search`
      (buffer.c), `deactivate-mark` (keyboard.c) and `lexical-binding`
      (lread.c) made buffer-local at startup as in C.
- [x] `Vprin1_to_string_buffer`: `prin1-to-string`, `format`'s `%s`/`%S`
      and the error-message printers run with `" prin1"` current
      (`Interp::with_prin1_buffer`), so a buffer's local print settings
      do not leak into them — pinned by `locals.el`.

### Differential coverage
- `tests/golden/buffers.el` (128 forms), `insdel.el` (108 forms),
  `locals.el` (76 forms) and `chartab.el` (211 forms): byte-identical,
  also under `REMACS_GC_STRESS=1`. Corpus rules for
  buffers (also in `tests/golden/README.md`): every form restores the
  current buffer (the driver reads the next form from it); buffers named
  with a leading space have undo disabled; Lisp-defined hooks and
  functions GNU Emacs preloads (`undo-auto--undoable-change`,
  `uniquify--rename-buffer-advice`, `fundamental-mode`,
  `kill-buffer-hook`) get the same no-op definitions on both sides;
  avoid `(buffer-list)` as a value and killing the current buffer
  without a `save-current-buffer` (GNU Emacs falls back to
  `*Messages*`, which does not exist here). For char-tables: `error`,
  `push` and `lambda` are Lisp (subr.el), so the corpus defines `error`
  with `defalias`, writes `#'(lambda ...)` and `(setq acc (cons ...))`;
  `sxhash-equal` forms use only nil/fixnum slots (a heap symbol hashes
  by address in C, `t` by its lispsym offset); no `read` to end of file
  (the oracle's `end-of-file` datum names the driver file).

### Rust idiom tasks (from the 2026-11-22 review; all done 2026-11-22)
The port is memory-safe (zero `unsafe`), uses exhaustive enums for every
C tag switch and `Result` for every non-local exit, but at the review it
still left some runtime invariants to convention. Each item below was a
task; each was verified with the full suite (workspace tests, GC-stress
golden corpus byte-identical, clippy clean, fmt clean) before commit:
- [x] Scoped guards for GC roots and the specpdl (`with_roots`,
      `with_root`, `with_root_scope`, `with_unwind`; commit ff4ddcc):
      both bugs found while porting buffers were an early `?` leaving an
      unwind entry behind and a local held across a Lisp call without a
      root. `pop_root`/`pop_roots_to`/`root_unwind` are gone; the only
      `specpdl_index` uses left are the mechanism itself
      (`condition-case` handler depth).
- [x] A typed primitive macro (`defsubr!`/`defspecial!`; commit c90425a):
      named `LispObject` parameters (C's DEFUN parameter names) instead
      of `a[0]`/`a[1]`, arity checked against the parameter list at
      compile time, `register_subrs` tables. Argument type checks stay
      explicit in the body, in C's order, so error precedence is
      unchanged. Residue: ~30 primitives keep generic `argN` names where
      the C name clashed with a local in the body.
- [x] `Option<LispObject>` instead of a nil sentinel for `Marker.buffer`,
      `Blv.where_`, `Buffer.base_buffer` (commit 4d23335).
- [x] Marker adjustment loops iterate the chain by index instead of
      cloning the marker vector on every insertion and deletion (commit
      6588421).
- [x] `CharPos`/`BytePos` newtypes for buffer positions (lisp-core
      `position_newtype!`: `BEG`, `.lisp()`, `.offset(i64)`,
      `.delta(other)`, `± usize`, `Self - Self -> usize`) instead of
      `usize` with `as i64` deltas, through lisp-core, eval, the reader
      and the buffer crate (commit 9311b81). The conversion flagged the
      places where C silently reuses one variable as both kinds of
      position (`set-buffer-multibyte`'s conversion loops, the unibyte
      branch of `compare-buffer-substrings`); they now say
      `CharPos(pos.0)`/`BytePos(i1.0)` explicitly. String offsets in
      `insert_from_string` stay plain `usize`.

### Deferred within Phase 3 (next slices)
- Text properties on buffer text (intervals.c: `offset_intervals`,
  `graft_intervals_into_buffer`, `verify_interval_modification`,
  `report_interval_modification`, `copy_intervals_to_string`; the
  `inhibit-read-only` property in `barf-if-buffer-read-only`; `field`
  properties in `constrain-to-field` and the `field-*` functions).
- Overlays (itree.c + the `overlay-*` DEFUNs), indirect buffers
  (`make-indirect-buffer`, `buffer-swap-text`, `pt_marker`/`begv_marker`/
  `zv_marker`), `get-file-buffer`/`get-truename-buffer`/`find-buffer`
  (files), `transpose-regions`, `replace-buffer-contents`,
  `translate-region-internal`, `truncate_undo_list` (GC-time undo
  trimming against `undo-limit`), `record_property_change`,
  `compact_buffer`, the user/system functions of editfns.c (`user-uid`
  ... `emacs-pid`, `system-name`: Phase 7), `current-message` (Phase 6),
  char-table lookups (`char_table_translate` in
  `compare-buffer-substrings` folds ASCII only; the case tables of
  `reset_buffer_local_variables` are nil), `cursor_in_non_selected_
  windows`-style redisplay bookkeeping, `select-active-regions` region
  saving and file locking in `prepare_to_modify_buffer_1`.
- chartab.c leftovers: `uniprop_table` loading `international/uni-*.el`
  when `char-code-property-alist` holds a file name (needs `load`,
  Phase 7; until then it reads as a failed load, nil); the `c_function`
  flavor of `map_char_table` and `map_char_table_for_charset` (first C
  callers: syntax.c, charset.c); the `char-table-extra-slots` properties
  other C files put at startup (casetab.c `case-table` 3, category.c 2,
  character.c `char-script-table` 1, coding.c `translation-table` 2,
  fontset.c 8 and 1, keymap.c 0, syntax.c 0, xdisp.c 1) arrive with
  those files.

### Known divergences (buffers)
- `buf_charpos_to_bytepos` does not plant C's cache markers for far
  positions (> 5000 chars from a known one in a multibyte buffer); such
  a marker can show up in C's `buffer-undo-list` marker adjustments.
- `generate-new-buffer-name` on a space-prefixed name uses a random
  suffix in C too; the value is unreproducible on both sides.
- `other-buffer`/`kill-buffer` of the current buffer: no frames, so the
  fallback is the first non-hidden live buffer, else
  `get-scratch-buffer-create` (Lisp); GNU Emacs -Q has `*Messages*`.
- Lisp-level state GNU Emacs has from preloaded files (`undo-outer-limit`
  reset to nil, `setq-default` (a subr.el macro since Emacs 29),
  `fundamental-mode`, `kill-buffer-hook`, `default-directory`
  abbreviated with `~` by startup.el) is absent until those files load;
  the corpus avoids depending on it.
- `read` from a unibyte buffer decodes byte sequences that happen to be
  valid UTF-8 as characters (C reads raw bytes).

### Known divergences (char-tables)
- Where C has undefined behavior we return something defined: a
  compressed uniprop string in a *top-level* slot is left alone (C would
  read a sub-char-table header out of the char-table); a `parent` slot
  that is not a char-table (only reachable through read syntax) acts as
  nil in lookups, `map-char-table` and the cycle check;
  `uniprop_table_uncompress` stops at 128 entries and tolerates a
  truncated multibyte sequence; the run-length decoder leaves a
  non-fixnum value other than nil unchanged (C reads the object's bits
  as an index — nil reads as 0, which we match).
- `#N=`/`#N#` labels in printed char-tables need `print-circle`, which
  is still unimplemented (Phase 1 deferral).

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
