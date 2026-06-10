# Golden test corpus

Differential tests against real GNU Emacs (the project's primary test
strategy, per CLAUDE.md).

- **Oracle binary:** `/opt/homebrew/opt/emacs/bin/emacs` — GNU Emacs 30.2,
  matching the reference source pinned in `./emacs/` (tag `emacs-30.2`).
- **Format:** each case is `<name>.el` (input forms) plus `<name>.expected`
  (verbatim stdout of `emacs -Q --batch -l <name>.el`). The harness (lands
  with the Phase 1 reader crate) runs the same input through our
  implementation and diffs byte-for-byte.
- Regenerate an expected file only deliberately, and only with the pinned
  oracle version:
  `/opt/homebrew/opt/emacs/bin/emacs -Q --batch -l name.el > name.expected`
