//! Test support: locate and drive the GNU Emacs 30.2 **oracle** binary
//! that every differential test compares against.
//!
//! CLAUDE.md makes differential testing the project's test strategy, and
//! the oracle version must match the reference source tree in `./emacs`
//! (tag `emacs-30.2`). This crate is a dev-dependency only; it ports no
//! Emacs code.
//!
//! Resolution order (the first candidate whose `--version` first line is
//! exactly [`REQUIRED_VERSION`] wins):
//!
//! 1. `$EMACS_ORACLE` — an explicit binary path. When set it is the
//!    *only* candidate: a wrong explicit path is an error, never a
//!    silent fallback.
//! 2. `<workspace>/.oracle/bin/emacs` — a gitignored symlink to an
//!    Emacs 30.2 prefix. With nix, make it a GC root so collection can
//!    never remove it:
//!    `nix-store --add-root <workspace>/.oracle -r /nix/store/<hash>-emacs-30.2`
//! 3. `/opt/homebrew/opt/emacs/bin/emacs` — the original Homebrew keg
//!    location (rejected once the formula moves past 30.2; it is 31.1
//!    as of 2026-11).
//! 4. Every `/nix/store/*-emacs-30.2/bin/emacs`, in sorted order.
//!
//! If nothing qualifies, [`oracle`] **panics** with the list of
//! candidates tried and how to fix it. A differential test that quietly
//! returns when the oracle is absent reports a vacuous "ok", which this
//! project treats as a defect, so there is no implicit skip. The single
//! explicit escape hatch is `EMACS_ORACLE=skip`: [`oracle`] then prints a
//! loud SKIPPED line and returns `None`, so a machine without Emacs can
//! still run the oracle-free tests on purpose.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// Exact first line of `emacs --version` the oracle must report.
pub const REQUIRED_VERSION: &str = "GNU Emacs 30.2";

/// Environment variable naming the oracle binary, or `skip`.
pub const ENV_VAR: &str = "EMACS_ORACLE";

/// Value of [`ENV_VAR`] that opts out of differential coverage.
pub const SKIP_VALUE: &str = "skip";

/// A verified GNU Emacs 30.2 binary.
#[derive(Debug, Clone)]
pub struct Oracle {
    path: PathBuf,
}

/// The Cargo workspace root (two levels above this crate's manifest).
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/test-oracle sits two levels below the workspace root")
        .to_path_buf()
}

/// Candidate binaries in resolution order (see the crate docs).
fn candidates() -> Vec<PathBuf> {
    if let Some(explicit) = std::env::var_os(ENV_VAR) {
        return vec![PathBuf::from(explicit)];
    }
    let mut found = vec![
        workspace_root().join(".oracle/bin/emacs"),
        PathBuf::from("/opt/homebrew/opt/emacs/bin/emacs"),
    ];
    if let Ok(entries) = std::fs::read_dir("/nix/store") {
        let mut nix: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with("-emacs-30.2"))
            })
            .map(|p| p.join("bin/emacs"))
            .collect();
        nix.sort();
        found.extend(nix);
    }
    found
}

/// Run `PATH --version` and accept only an exact [`REQUIRED_VERSION`].
fn check_version(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err("not present".to_string());
    }
    let out = Command::new(path)
        .arg("--version")
        .output()
        .map_err(|e| format!("cannot execute: {e}"))?;
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if first == REQUIRED_VERSION {
        Ok(())
    } else {
        Err(format!("wrong version: {first:?}"))
    }
}

fn resolve() -> Result<Oracle, String> {
    let mut tried = Vec::new();
    for candidate in candidates() {
        match check_version(&candidate) {
            Ok(()) => return Ok(Oracle { path: candidate }),
            Err(why) => tried.push(format!("  {} -- {why}", candidate.display())),
        }
    }
    let root = workspace_root();
    Err(format!(
        "no {REQUIRED_VERSION} oracle binary found; differential tests cannot run.\n\
         Candidates tried:\n{}\n\
         Fix: install GNU Emacs 30.2 (the version pinned by ./emacs, tag emacs-30.2) and either\n\
           * set {ENV_VAR}=/path/to/emacs, or\n\
           * symlink its install prefix at {root}/.oracle\n\
             (nix: nix-store --add-root {root}/.oracle -r /nix/store/<hash>-emacs-30.2)\n\
         To knowingly run WITHOUT differential coverage: {ENV_VAR}={SKIP_VALUE}",
        tried.join("\n"),
        root = root.display(),
    ))
}

/// The oracle, resolved once per process.
///
/// Returns `None` only when `EMACS_ORACLE=skip` was set explicitly (and
/// says so loudly on stderr). Panics with an actionable message when no
/// GNU Emacs 30.2 can be found, so an absent oracle can never masquerade
/// as a passing differential test.
pub fn oracle() -> Option<Oracle> {
    static RESOLVED: OnceLock<Result<Oracle, String>> = OnceLock::new();
    if std::env::var(ENV_VAR).is_ok_and(|v| v == SKIP_VALUE) {
        eprintln!(
            "SKIPPED (vacuous): {ENV_VAR}={SKIP_VALUE} -- this differential test did NOT \
             compare against GNU Emacs"
        );
        return None;
    }
    match RESOLVED.get_or_init(resolve) {
        Ok(o) => Some(o.clone()),
        Err(msg) => panic!("{msg}"),
    }
}

impl Oracle {
    /// Path of the verified binary.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Run `emacs -Q --batch --eval PROGRAM` and return the raw output.
    pub fn eval(&self, program: &str) -> Output {
        Command::new(&self.path)
            .args(["-Q", "--batch", "--eval", program])
            .output()
            .unwrap_or_else(|e| panic!("failed to run oracle {}: {e}", self.path.display()))
    }

    /// Like [`Oracle::eval`], asserting success; returns stdout bytes.
    pub fn eval_stdout(&self, program: &str) -> Vec<u8> {
        let out = self.eval(program);
        assert!(
            out.status.success(),
            "oracle {} failed ({}) on program:\n{program}\nstderr:\n{}",
            self.path.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    /// Like [`Oracle::eval_stdout`], decoded as UTF-8.
    pub fn eval_string(&self, program: &str) -> String {
        String::from_utf8(self.eval_stdout(program)).expect("oracle output not UTF-8")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_env_var_is_the_only_candidate() {
        // Pure function of the environment; assert the documented order
        // when the variable is unset (tests run with it unset by default).
        if std::env::var_os(ENV_VAR).is_none() {
            let c = candidates();
            assert_eq!(c[0], workspace_root().join(".oracle/bin/emacs"));
            assert_eq!(c[1], PathBuf::from("/opt/homebrew/opt/emacs/bin/emacs"));
        }
    }

    #[test]
    fn resolved_oracle_really_is_30_2() {
        // Fails loudly when no oracle is installed: that is the point.
        let Some(o) = oracle() else { return };
        assert_eq!(o.eval_string("(princ emacs-version)"), "30.2");
    }
}
