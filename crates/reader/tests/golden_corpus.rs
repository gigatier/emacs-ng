//! The Phase 1 milestone test: every file in `emacs/lisp/emacs-lisp/`
//! round-trips through read→prin1 with byte-identical output to the
//! GNU Emacs 30.2 oracle reading and printing the same file.
//!
//! The oracle is located by the `test-oracle` crate. An absent oracle
//! makes the differential test FAIL (never silently pass);
//! `EMACS_ORACLE=skip` is the explicit opt-out. The two oracle-free
//! tests below only need the reference corpus.

use std::path::PathBuf;

use lisp_core::Heap;
use reader::{PrintFlags, prin1_to_bytes, read_all_forms};
use test_oracle::Oracle;

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../emacs/lisp/emacs-lisp")
}

fn corpus_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(corpus_dir())
        .expect("corpus dir (emacs reference clone) present")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "el"))
        .collect();
    files.sort();
    files
}

fn oracle_print_file(oracle: &Oracle, path: &std::path::Path) -> Vec<u8> {
    let program = format!(
        r#"(with-temp-buffer
  (insert-file-contents {:?})
  (goto-char (point-min))
  (let ((coding-system-for-write 'utf-8-unix))
    (condition-case nil
        (while t (prin1 (read (current-buffer))) (terpri))
      (end-of-file nil))))"#,
        path.to_str().unwrap()
    );
    oracle.eval_stdout(&program)
}

fn ours_print_source(src: &str) -> Result<Vec<u8>, String> {
    let mut heap = Heap::new();
    let forms = read_all_forms(&mut heap, src).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for form in forms {
        out.extend_from_slice(&prin1_to_bytes(&heap, form, &PrintFlags::default()));
        out.push(b'\n');
    }
    Ok(out)
}

fn first_difference(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

#[test]
fn corpus_round_trips_against_oracle() {
    let Some(oracle) = test_oracle::oracle() else {
        return;
    };
    let files = corpus_files();
    assert!(
        files.len() > 100,
        "corpus unexpectedly small: {}",
        files.len()
    );

    let mut failures: Vec<String> = Vec::new();
    let mut passed = 0usize;

    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let bytes = std::fs::read(path).unwrap();
        let src = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => {
                failures.push(format!("{name}: not UTF-8 (needs coding-system support)"));
                continue;
            }
        };

        let ours = match ours_print_source(&src) {
            Ok(o) => o,
            Err(e) => {
                failures.push(format!("{name}: our reader failed: {e}"));
                continue;
            }
        };
        let expected = oracle_print_file(&oracle, path);

        if ours == expected {
            passed += 1;
        } else {
            let at = first_difference(&ours, &expected);
            let lo = at.saturating_sub(60);
            let ours_ctx =
                String::from_utf8_lossy(&ours[lo..(at + 60).min(ours.len())]).into_owned();
            let oracle_ctx =
                String::from_utf8_lossy(&expected[lo..(at + 60).min(expected.len())]).into_owned();
            failures.push(format!(
                "{name}: differs at byte {at}\n    ours:   ...{ours_ctx}...\n    oracle: ...{oracle_ctx}..."
            ));
        }
    }

    eprintln!(
        "corpus: {passed}/{} files byte-identical vs {}",
        files.len(),
        oracle.path().display()
    );
    assert!(
        failures.is_empty(),
        "{} corpus files diverge:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn corpus_self_round_trip_is_idempotent() {
    // No oracle needed: print(read(print(read(file)))) == print(read(file)).
    let dir = corpus_dir();
    assert!(
        dir.exists(),
        "reference corpus {} missing (clone GNU Emacs at tag emacs-30.2 into ./emacs)",
        dir.display()
    );
    for path in corpus_files() {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let Ok(src) = String::from_utf8(std::fs::read(&path).unwrap()) else {
            continue;
        };
        let Ok(first) = ours_print_source(&src) else {
            // Read failures are reported (with the oracle) by the
            // differential test; here we only check idempotence.
            continue;
        };
        let first_str = String::from_utf8(first.clone());
        let Ok(first_str) = first_str else {
            // Raw bytes in output (unibyte strings); re-reading needs
            // byte-level input, which read_from_string's &str API can't
            // express for this check. Skip those files here.
            continue;
        };
        let second = ours_print_source(&first_str)
            .unwrap_or_else(|e| panic!("{name}: re-read of our own output failed: {e}"));
        assert_eq!(
            second, first,
            "{name}: print(read(print(read(x)))) != print(read(x))"
        );
    }
}

#[test]
fn whole_corpus_reads_with_one_shared_heap() {
    // Stress interning + allocation volume: all 106 files into one heap.
    let dir = corpus_dir();
    assert!(
        dir.exists(),
        "reference corpus {} missing (clone GNU Emacs at tag emacs-30.2 into ./emacs)",
        dir.display()
    );
    let mut heap = Heap::new();
    let mut forms_total = 0usize;
    for path in corpus_files() {
        let Ok(src) = String::from_utf8(std::fs::read(&path).unwrap()) else {
            continue;
        };
        if let Ok(forms) = read_all_forms(&mut heap, &src) {
            forms_total += forms.len();
            for f in forms {
                heap.push_root(f);
            }
        }
    }
    assert!(forms_total > 1000, "expected >1000 top-level forms");
    // Everything is rooted: a GC must free nothing of it.
    let live_before = heap.live_conses();
    heap.garbage_collect();
    assert_eq!(heap.live_conses(), live_before);
}
