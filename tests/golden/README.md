# Golden test corpus

Differential tests against real GNU Emacs (the project's primary test
strategy, per CLAUDE.md).

- **Oracle binary:** GNU Emacs **30.2**, matching the reference source
  pinned in `./emacs/` (tag `emacs-30.2`). It is located by
  `crates/test-oracle` (resolution order: `$EMACS_ORACLE`, then the
  gitignored `./.oracle/bin/emacs` symlink, then the legacy Homebrew keg
  `/opt/homebrew/opt/emacs/bin/emacs`, then any
  `/nix/store/*-emacs-30.2/bin/emacs`). Only a binary whose `--version`
  is exactly `GNU Emacs 30.2` is accepted.
- **No silent skips.** If no oracle is found the differential tests
  *fail* with the candidates tried and the fix. `EMACS_ORACLE=skip` is
  the explicit, loud opt-out for machines without Emacs.
- **Pinning with nix:** make `.oracle` a GC root so collection cannot
  remove the binary:
  `nix-store --add-root "$PWD/.oracle" -r /nix/store/<hash>-emacs-30.2`

## Format (Phase 2 evaluator corpus)

Each `*.el` here (except `driver.el`) is a sequence of top-level forms.
There are no stored expected-output files: the oracle's output is
produced at test time, so nothing can go stale.

- The oracle runs `emacs -Q --batch -l driver.el FILE`: `driver.el`
  reads FILE form by form and, for each form, evaluates it with
  `(eval FORM t)` and prints the value with `prin1` on its own line, or
  `(ERR . ERROR-OBJECT)` if it signaled (a `t` handler, so non-`error`
  conditions are caught too).
- We run `remacs-eval --golden FILE`, which implements the same protocol
  natively (`crates/eval/src/bin/remacs_eval.rs`).
- `crates/eval/tests/golden.rs` runs both for every file and requires
  byte-identical stdout.

Forms may print directly (`prin1`, `princ`, `print`, `terpri`); that
output lands inline before the form's value line in both runs.

Writing rules for corpus files:

- Only primitives implemented in C may be assumed. `defun`, `defmacro`,
  `when`, `lambda`-as-a-form, `error`, `user-error`, `dolist` and the
  rest of `subr.el`/`byte-run.el` are Lisp and are **not** available
  until the bootstrap files load; use `#'(lambda ...)`, `defalias` with
  `(macro . FN)`, and `(signal 'error '("msg"))` instead.
- Avoid outputs that depend on `substitute-command-keys` (error messages
  with `` ` `` or `'` in them print with curly quotes in a full Emacs).
- Avoid fixnum overflow until the bignum slice lands.
- Give every global a file-specific prefix (`sf-`, `fn-`, `data-`, ...)
  since all forms of a file share one interpreter.
- Hash codes of symbols and other heap objects (`sxhash-eq` of a cons,
  `sxhash-equal` of a list containing a symbol, `eq`-table bucket
  layouts for symbol keys) are address-based in C and differ run to
  run; compare them only through `=` between two computations, never
  print them. Fixnums, floats, bignums, strings and structures of those
  hash identically and may be printed.
- Avoid relying on an unreferenced object being collected (weak
  tables): the C GC scans the stack conservatively and may keep it.
  Test that strongly referenced entries survive; the removal path is
  covered by lisp-core unit tests.

Emacs's own `emacs/test/src/*-tests.el` suites are the richest source
of cases. They need ERT and subr.el, so until the bootstrap files
load, mine individual `should` bodies that use only C primitives into
these files (rewrite `dolist`/`dotimes`/`defun`/`last` with `while`,
`defalias`, manual loops) and note the ERT test name in a comment.

To run a single file by hand:

```
./.oracle/bin/emacs -Q --batch -l tests/golden/driver.el tests/golden/data.el > /tmp/oracle.txt
cargo run -q -p eval --bin remacs-eval -- --golden tests/golden/data.el > /tmp/ours.txt
diff /tmp/ours.txt /tmp/oracle.txt
```

## Buffer forms (Phase 3)

- Every form that calls `set-buffer` must restore the current buffer
  (`save-current-buffer`, `save-excursion`): the oracle driver reads the
  next form from the current buffer.
- Buffers whose names start with a space have undo disabled; others run
  `undo-auto--undoable-change` on every change, which GNU Emacs defines
  in simple.el — give it (and `uniquify--rename-buffer-advice`,
  `fundamental-mode`, `kill-buffer-hook`) the same no-op definition at
  the top of the file so both sides run identical hooks.
- Do not print `(buffer-list)` itself or depend on which buffer becomes
  current after killing the current one (GNU Emacs -Q has `*Messages*`
  and minibuffers; we have `*scratch*` and the driver's `" *temp*"`).

## Char-table forms (Phase 3)

- `error`, `push` and `lambda` are Lisp (subr.el) and not loaded here:
  define `error` with `defalias` at the top of the file, write
  `#'(lambda ...)`, and accumulate with `(setq acc (cons x acc))`.
- `sxhash-equal` of a structure is only reproducible when every slot is
  nil or a fixnum: C hashes a heap symbol by address and a builtin one
  (even `t`) by its position in `lispsym`.
- Do not `read` to end of file: the oracle's `end-of-file` datum carries
  the driver's absolute path.
- Sub-char-tables can only be built from `#^^[DEPTH MIN-CHAR ...]` read
  syntax (`aref` on a char-table is by character); build long element
  lists with `make-list` and `concat` rather than typing them out.
