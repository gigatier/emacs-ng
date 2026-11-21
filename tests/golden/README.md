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
- **Format:** each case is `<name>.el` (input forms) plus `<name>.expected`
  (verbatim stdout of `emacs -Q --batch -l <name>.el`). The harness runs
  the same input through our implementation and diffs byte-for-byte.
- Regenerate an expected file only deliberately, and only with the pinned
  oracle version:
  `./.oracle/bin/emacs -Q --batch -l name.el > name.expected`
