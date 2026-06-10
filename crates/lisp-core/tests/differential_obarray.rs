//! Differential tests against the GNU Emacs 30.2 oracle binary.
//!
//! These prove the obarray port end to end: `hash_string` →
//! `reduce_emacs_uint_to_hash_hash` → `knuth_hash` bucket placement,
//! front-of-chain insertion, `grow_obarray` rehashing, and
//! `DOOBARRAY`/`mapatoms` iteration order must all match the real Emacs
//! bucket-for-bucket, or these comparisons diverge.
//!
//! Skipped (with a note) when the pinned oracle binary is absent.

use std::process::Command;

use lisp_core::Heap;

const ORACLE: &str = "/opt/homebrew/opt/emacs/bin/emacs";

/// Adversarial name set: empty, 1-byte, exactly-8-byte, 9..63-byte
/// (word loop with step 8), >64-byte (step > 8), shared prefixes,
/// differing only in the final word, keyword-shaped, non-ASCII
/// multibyte. Enough names to force several grow_obarray doublings
/// starting from a 2-bucket obarray.
fn test_names() -> Vec<String> {
    let mut names: Vec<String> = [
        "",
        "a",
        ":",
        ":kw",
        "ab",
        "abc",
        "abcd",
        "abcde",
        "abcdefg",
        "exactly8",
        "ninebytes",
        "tenbytes!!",
        "sixteen-bytes-xy",
        "seventeen-bytes-x",
        "nil-like",
        "t",
        "spam",
        "λ",
        "λambda",
        "héllo-wörld",
        "ünïcödé-nämé-with-mány-chàrs",
        "prefix-prefix-prefix-a",
        "prefix-prefix-prefix-b",
        "prefix-prefix-prefix-c",
    ]
    .map(str::to_string)
    .to_vec();
    // Long names: 70 bytes (step = 70>>3 = 8), 200 bytes (step 25).
    names.push("x".repeat(70));
    names.push("y".repeat(200));
    for i in 0..20 {
        names.push(format!("generated-symbol-number-{i}"));
    }
    names
}

fn oracle_available() -> bool {
    std::path::Path::new(ORACLE).exists()
}

fn run_oracle(program: &str) -> String {
    let out = Command::new(ORACLE)
        .args(["-Q", "--batch", "--eval", program])
        .output()
        .expect("failed to run oracle emacs");
    assert!(
        out.status.success(),
        "oracle emacs failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("oracle output not UTF-8")
}

fn elisp_name_list(names: &[String]) -> String {
    let quoted: Vec<String> = names
        .iter()
        .map(|n| format!("\"{}\"", n.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("'({})", quoted.join(" "))
}

/// Build our obarray the same way the oracle program does and return
/// (heap, obarray handle).
fn build_ours(names: &[String]) -> (Heap, lisp_core::LispObject) {
    let mut heap = Heap::new();
    // Oracle uses (obarray-make 1): bits = elogb(1) + 1 = 1 → 2 buckets.
    let oa = heap.make_obarray(1);
    for n in names {
        heap.intern_in(oa, n);
    }
    (heap, oa)
}

#[test]
fn mapatoms_iteration_order_matches_oracle() {
    if !oracle_available() {
        eprintln!("SKIP: oracle {ORACLE} not present");
        return;
    }
    let names = test_names();
    let program = format!(
        r#"(let ((coding-system-for-write 'utf-8-unix)
      (o (obarray-make 1)))
  (dolist (n {names}) (intern n o))
  (let (r)
    (mapatoms (lambda (s) (push (symbol-name s) r)) o)
    (dolist (n (nreverse r)) (princ n) (terpri))))"#,
        names = elisp_name_list(&names)
    );
    let oracle_order: Vec<String> = run_oracle(&program)
        .split('\n')
        .map(str::to_string)
        .collect();
    // princ+terpri leaves one trailing empty split; drop exactly it.
    let oracle_order = &oracle_order[..oracle_order.len() - 1];

    let (heap, oa) = build_ours(&names);
    let ours: Vec<String> = heap
        .obarray_symbols(oa)
        .iter()
        .map(|&s| heap.symbol_name(s).to_string())
        .collect();

    assert_eq!(ours, oracle_order, "mapatoms order must match GNU Emacs 30.2");
}

#[test]
fn bucket_layout_matches_oracle_exactly() {
    if !oracle_available() {
        eprintln!("SKIP: oracle {ORACLE} not present");
        return;
    }
    let names = test_names();
    // One line per bucket (empty line = empty bucket), symbols in chain
    // order separated by spaces. internal--obarray-buckets returns chain
    // order per bucket, ascending buckets. Space-joining is unambiguous
    // here because no test name contains a space.
    let program = format!(
        r#"(let ((coding-system-for-write 'utf-8-unix)
      (o (obarray-make 1)))
  (dolist (n {names}) (intern n o))
  (dolist (b (internal--obarray-buckets o))
    (princ (mapconcat #'symbol-name b " "))
    (terpri)))"#,
        names = elisp_name_list(&names)
    );
    let oracle_out = run_oracle(&program);
    let oracle_buckets: Vec<&str> = {
        let mut v: Vec<&str> = oracle_out.split('\n').collect();
        assert_eq!(v.pop(), Some(""), "trailing newline");
        v
    };

    let (heap, oa) = build_ours(&names);
    let ours: Vec<String> = heap
        .obarray_buckets(oa)
        .iter()
        .map(|bucket| {
            bucket
                .iter()
                .map(|&s| heap.symbol_name(s))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();

    assert_eq!(
        ours.len(),
        oracle_buckets.len(),
        "bucket count (i.e. grow_obarray doublings) must match"
    );
    for (i, (mine, oracle)) in ours.iter().zip(&oracle_buckets).enumerate() {
        assert_eq!(mine, oracle, "bucket {i} differs");
    }
}

#[test]
fn unintern_then_layout_still_matches_oracle() {
    if !oracle_available() {
        eprintln!("SKIP: oracle {ORACLE} not present");
        return;
    }
    let names = test_names();
    // Unintern a third of the names (every 3rd), then compare the final
    // bucket layout: exercises Funintern's chain surgery against C's.
    let program = format!(
        r#"(let ((coding-system-for-write 'utf-8-unix)
      (o (obarray-make 1))
      (ns {names}))
  (dolist (n ns) (intern n o))
  (let ((i 0))
    (dolist (n ns)
      (when (= 0 (% i 3)) (unintern n o))
      (setq i (1+ i))))
  (dolist (b (internal--obarray-buckets o))
    (princ (mapconcat #'symbol-name b " "))
    (terpri)))"#,
        names = elisp_name_list(&names)
    );
    let oracle_out = run_oracle(&program);
    let oracle_buckets: Vec<&str> = {
        let mut v: Vec<&str> = oracle_out.split('\n').collect();
        assert_eq!(v.pop(), Some(""));
        v
    };

    let (mut heap, oa) = build_ours(&names);
    for (i, n) in names.iter().enumerate() {
        if i % 3 == 0 {
            heap.unintern_name(n, oa);
        }
    }
    let ours: Vec<String> = heap
        .obarray_buckets(oa)
        .iter()
        .map(|bucket| {
            bucket
                .iter()
                .map(|&s| heap.symbol_name(s))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();

    assert_eq!(ours, oracle_buckets);
}
