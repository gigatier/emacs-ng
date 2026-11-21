//! Differential tests: identical sources through our read→prin1 and the
//! GNU Emacs 30.2 oracle's, compared byte-for-byte.
//!
//! The oracle is located by the `test-oracle` crate. An absent oracle
//! makes these tests FAIL (never silently pass); `EMACS_ORACLE=skip` is
//! the explicit opt-out.

use lisp_core::Heap;
use reader::{PrintFlags, prin1_to_bytes, read_all_forms};
use test_oracle::Oracle;

/// Oracle: print every form of SRC with prin1, newline-separated.
fn oracle_print_forms(oracle: &Oracle, src: &str) -> Vec<u8> {
    let program = format!(
        r#"(with-temp-buffer
  (insert {src:?})
  (goto-char (point-min))
  (let ((coding-system-for-write 'utf-8-unix))
    (condition-case nil
        (while t (prin1 (read (current-buffer))) (terpri))
      (end-of-file nil))))"#
    );
    oracle.eval_stdout(&program)
}

fn ours_print_forms(src: &str) -> Vec<u8> {
    let mut heap = Heap::new();
    let forms = read_all_forms(&mut heap, src).unwrap_or_else(|e| panic!("read {src:?}: {e}"));
    let mut out = Vec::new();
    for f in forms {
        out.extend_from_slice(&prin1_to_bytes(&heap, f, &PrintFlags::default()));
        out.push(b'\n');
    }
    out
}

fn check_sources(oracle: &Oracle, sources: &[&str]) {
    let mut failures = Vec::new();
    for src in sources {
        let ours = ours_print_forms(src);
        let expected = oracle_print_forms(oracle, src);
        if ours != expected {
            failures.push(format!(
                "SOURCE {src:?}\n  ours:   {}\n  oracle: {}",
                String::from_utf8_lossy(&ours).trim_end(),
                String::from_utf8_lossy(&expected).trim_end(),
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} divergences from oracle:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn edge_cases_match_oracle() {
    let Some(oracle) = test_oracle::oracle() else {
        return;
    };
    check_sources(
        &oracle,
        &[
            // Numbers.
            "42 -7 +15 1. -0 #x10 #o777 #b101 #24r1k #x-1f",
            "2305843009213693951 -2305843009213693952",
            "1.5 .5 -0.0 1e3 1.5e-5 1e21 1e-5 0.0001 100.0 1.0e+INF -1.0e+INF",
            "0.0e+NaN 1.0e+NaN -0.0e+NaN 0.1 0.30000000000000004 3.14159265358979",
            "1.7976931348623157e308 4.9406564584124654e-324 2.2250738585072014e-308",
            "12345678901234567.0 123456789012345678.0 9007199254740993.0",
            // Characters.
            "?a ?\\n ?\\s ?\\d ?\\e ?\\C-a ?\\^a ?\\C-? ?\\C-1 ?\\M-a ?\\M-\\C-b",
            "?\\s-a ?\\H-a ?\\A-a ?\\S-a ?\\S-z ?\\0 ?\\101 ?\\377 ?\\x41 ?\\xe9",
            "?\\u00E9 ?\\U0001F980 ?\\N{U+2603} ?é ?λ ?? ?\\( ?\\C-\\M-x ?\\M-\\377",
            // Strings.
            r#""hello" "a\nb" "q\"b\\s" "a\sb" "héllo λ 🦀" "\xff" "\377""#,
            r#""é\377" "é\3777" "\C-a" "\C- " "\M-a" "\^@" "tab\there""#,
            r#""é" "\U0001F980" "\N{U+2603}" "mixed é \xe9 done""#,
            "\"backslash-newline\\\n continues\"",
            // Symbols.
            "foo foo-bar?baz 1+ \\1 \\12 1.5x \\.foo \\?foo foo\\ bar foo\\;bar",
            "λambda ## |pipe| @at -foo +bar -1x +2y a.b.c ._x",
            "\\#x10 \\#1 x\\#y",
            // Lists / vectors / quote family.
            "(1 2 3) (a . b) (a b . c) (()) [] [1 [2] 3] (1 . 2.5)",
            "'foo ''foo #'car `(a ,b ,@c) `,x ,x ,@y '(quote a b) '(quote . a)",
            "``(,a ,,b) `(1 `(2 ,(3 ,(4))))",
            "(a .)",
            // Circular / shared.
            "(#1=a #1#) #1=(a #1#) (#1=(x) #1#) #1=[#1# b] #1=(a . #1#)",
            "#1=(a #2=(b #1# #2#))",
            // Empty-ish.
            "() (())",
            // Propertized strings: ordering, overlap split/override, nil
            // removal, no merging of equal or eq plists, non-list plist
            // wrapping, dotted plist tolerance.
            r#"#("ab" 0 1 (ses (A1 nil nil)) 1 2 (ses (A2 nil nil)))"#,
            r#"#("a\nb" 0 1 (ses (A1 nil nil)) 2 3 (ses (A3 nil nil)))"#,
            r#"#("abcd" 2 4 (x 2) 0 2 (x 1)) #("abcd" 0 3 (x 1) 1 2 (y 2))"#,
            r#"#("ab" 0 2 (x 1) 0 2 (x 2)) #("ab" 0 1 (x 1) 1 2 (x 1))"#,
            r#"#("ab" 0 1 #1=(x 1) 1 2 #1#) #("ab" 0 2 nil) #("abc" 0 3 (x 1) 1 2 nil)"#,
            // (dotted plists make the oracle error at read time; we match
            // that with a ReadError — unit-tested, not byte-comparable here)
            r#"#("ab" 0 2 sym) #("éz" 0 2 (x 1)) #("" )"#,
            r#"(a #("b" 0 1 (p (q))) . #("c" 0 1 (r 2)))"#,
            // Records and closure objects (Phase 2 object types).
            r#"#s(foo 1 "two") #s(a) #s(nil) #s(#s(x) y) (#s(r 1) . #s(r 2))"#,
            "#[(x) (x) (t)] #[(x) (x) (t) nil \"doc\"] #[(x) (x) (t) nil nil \"p\"]",
            "#[nil (x) ((x . 7))] #[(a &optional b &rest c) ((list a b c)) nil]",
            "#[257 \"\\300\\207\" [] 2] #[(x) \"\\300\\207\" [car] 3 \"doc\" nil]",
            "#[(x) ((+ x #1=(1 2)) #1#) (t)]",
        ],
    );
}

#[test]
fn print_flags_match_oracle() {
    let Some(oracle) = test_oracle::oracle() else {
        return;
    };
    // print-length / print-level against the oracle.
    let cases: &[(&str, Option<i64>, Option<i64>)] = &[
        ("(1 2 3 4 5)", Some(3), None),
        ("(1 2 3)", Some(3), None),
        ("[1 2 3 4 5]", Some(2), None),
        ("(1 (2 (3 (4))))", None, Some(2)),
        ("(1 (2 (3 (4))))", Some(2), Some(2)),
        ("((((((1))))))", None, Some(3)),
        ("(1 2 (3 4 5 6) 7)", Some(3), Some(1)),
    ];
    let mut failures = Vec::new();
    for &(src, length, level) in cases {
        let lisp_len = length.map_or("nil".into(), |v| v.to_string());
        let lisp_lvl = level.map_or("nil".into(), |v| v.to_string());
        let program = format!(
            r#"(let ((print-length {lisp_len}) (print-level {lisp_lvl})
      (coding-system-for-write 'utf-8-unix))
  (prin1 (read {src:?})) (terpri))"#
        );
        let expected = oracle.eval_stdout(&program);

        let mut heap = Heap::new();
        let forms = read_all_forms(&mut heap, src).unwrap();
        let flags = PrintFlags {
            length,
            level,
            ..Default::default()
        };
        let mut ours = prin1_to_bytes(&heap, forms[0], &flags);
        ours.push(b'\n');

        if ours != expected {
            failures.push(format!(
                "SOURCE {src:?} length={length:?} level={level:?}\n  ours:   {}\n  oracle: {}",
                String::from_utf8_lossy(&ours).trim_end(),
                String::from_utf8_lossy(&expected).trim_end(),
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
