# PROGRESS

## Current status

**Phase 0 (lisp-core) — milestone reached** (construct, intern, collect;
tagging round-trips tested). Next: remaining Phase 0 niceties as needed,
then Phase 1 (reader/printer).

- Reference tree: `./emacs` pinned to tag **emacs-30.2** (read-only,
  gitignored).
- Differential-test oracle: `/opt/homebrew/opt/emacs/bin/emacs`
  (GNU Emacs 30.2, brew keg; deliberately *not* the 31.0.50 dev build
  that shadows it in PATH).
- Toolchain: stable workspace layout, edition 2024.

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

## Phase 1 — reader (not started)

## Phase 2..7 — not started

## Conventions log

- One crate per phase; `crates/lisp-core` is Phase 0.
- Tests: unit tests in-module; semantics tests in `crates/*/tests/`;
  differential tests skip gracefully (with a SKIP note) if the oracle
  binary is absent. Golden corpus directory `tests/golden/` (workspace
  root) starts with Phase 1; format documented in its README.
- The 31.0.50 emacs-plus build on PATH is NOT the oracle. Always use
  `/opt/homebrew/opt/emacs/bin/emacs`.
