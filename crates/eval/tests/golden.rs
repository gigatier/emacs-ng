//! The Phase 2 golden-test harness (CLAUDE.md: differential testing is
//! the test strategy).
//!
//! Every `tests/golden/*.el` at the workspace root is a sequence of forms.
//! The oracle evaluates them with `tests/golden/driver.el` (GNU Emacs
//! 30.2, located by `test-oracle`); we evaluate them with
//! `remacs-eval --golden`. Both print one line per form: the `prin1` of
//! the value, or `(ERR . ERROR-OBJECT)` when the form signals. The two
//! outputs must be byte-identical.

use std::path::{Path, PathBuf};
use std::process::Command;

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden")
}

fn golden_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(golden_dir())
        .expect("tests/golden present")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "el"))
        .filter(|p| p.file_name().is_some_and(|n| n != "driver.el"))
        .collect();
    files.sort();
    files
}

fn run_ours(file: &Path) -> (Vec<u8>, Vec<u8>, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_remacs-eval"))
        .arg("--golden")
        .arg(file)
        .output()
        .expect("run remacs-eval");
    (out.stdout, out.stderr, out.status.code().unwrap_or(-1))
}

fn run_oracle(oracle: &test_oracle::Oracle, file: &Path) -> Vec<u8> {
    let driver = golden_dir().join("driver.el");
    let out = Command::new(oracle.path())
        .args(["-Q", "--batch", "-l"])
        .arg(&driver)
        .arg(file)
        .output()
        .expect("run oracle");
    assert!(
        out.status.success(),
        "oracle failed on {}:\n{}",
        file.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Describe the first differing line of two outputs.
fn first_diff(ours: &[u8], oracle: &[u8]) -> String {
    let a: Vec<&[u8]> = ours.split(|&b| b == b'\n').collect();
    let b: Vec<&[u8]> = oracle.split(|&b| b == b'\n').collect();
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        if x != y {
            return format!(
                "line {}:\n      ours:   {}\n      oracle: {}",
                i + 1,
                String::from_utf8_lossy(x),
                String::from_utf8_lossy(y)
            );
        }
    }
    format!(
        "line counts differ: ours {} vs oracle {} (extra: {})",
        a.len(),
        b.len(),
        if a.len() > b.len() {
            String::from_utf8_lossy(a[b.len()]).into_owned()
        } else {
            String::from_utf8_lossy(b[a.len()]).into_owned()
        }
    )
}

#[test]
fn golden_corpus_matches_oracle() {
    let Some(oracle) = test_oracle::oracle() else {
        return;
    };
    let files = golden_files();
    assert!(
        !files.is_empty(),
        "no golden files in {}",
        golden_dir().display()
    );

    let mut failures = Vec::new();
    let mut passed = 0usize;
    for file in &files {
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        let (ours, stderr, code) = run_ours(file);
        let expected = run_oracle(&oracle, file);
        if ours == expected && code == 0 {
            passed += 1;
        } else {
            failures.push(format!(
                "{name}: exit {code}; {}\n      stderr: {}",
                first_diff(&ours, &expected),
                String::from_utf8_lossy(&stderr).trim_end()
            ));
        }
    }
    eprintln!(
        "golden: {passed}/{} files identical vs {}",
        files.len(),
        oracle.path().display()
    );
    assert!(
        failures.is_empty(),
        "{} golden files diverge:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Every form in every golden file must be exercised: a file whose
/// oracle output is empty is a mistake in the corpus.
#[test]
fn golden_files_are_non_trivial() {
    let Some(oracle) = test_oracle::oracle() else {
        return;
    };
    for file in golden_files() {
        let out = run_oracle(&oracle, &file);
        assert!(
            out.iter().filter(|&&b| b == b'\n').count() >= 3,
            "{} produces fewer than 3 result lines",
            file.display()
        );
    }
}
