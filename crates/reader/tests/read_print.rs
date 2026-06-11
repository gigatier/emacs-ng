//! Reader/printer unit tests with expectations hand-derived from the
//! emacs-30.2 C source (validated wholesale by the differential tests).

use lisp_core::{Heap, Qnil};
use reader::{prin1_to_bytes, prin1_to_string, read_all_forms, read_from_string, PrintFlags};

fn rt(src: &str) -> String {
    let mut heap = Heap::new();
    let (obj, _) = read_from_string(&mut heap, src).expect(src);
    prin1_to_string(&heap, obj, &PrintFlags::default())
}

fn rt_bytes(src: &str) -> Vec<u8> {
    let mut heap = Heap::new();
    let (obj, _) = read_from_string(&mut heap, src).expect(src);
    prin1_to_bytes(&heap, obj, &PrintFlags::default())
}

#[test]
fn integers() {
    assert_eq!(rt("42"), "42");
    assert_eq!(rt("-7"), "-7");
    assert_eq!(rt("+15"), "15");
    assert_eq!(rt("1."), "1");
    assert_eq!(rt("-0"), "0");
    assert_eq!(rt("#x10"), "16");
    assert_eq!(rt("#X1f"), "31");
    assert_eq!(rt("#o777"), "511");
    assert_eq!(rt("#b101"), "5");
    assert_eq!(rt("#b-101"), "-5");
    assert_eq!(rt("#24r1k"), "44");
    assert_eq!(rt("#36rZZ"), "1295");
    assert_eq!(rt("2305843009213693951"), "2305843009213693951");
    assert_eq!(rt("-2305843009213693952"), "-2305843009213693952");
}

#[test]
fn floats() {
    assert_eq!(rt("1.5"), "1.5");
    assert_eq!(rt("1.0"), "1.0");
    assert_eq!(rt(".5"), "0.5");
    assert_eq!(rt("-0.0"), "-0.0");
    assert_eq!(rt("1e3"), "1000.0");
    assert_eq!(rt("1.5e-5"), "1.5e-05");
    assert_eq!(rt("1.0e+INF"), "1.0e+INF");
    assert_eq!(rt("-1.0e+INF"), "-1.0e+INF");
    assert_eq!(rt("0.0e+NaN"), "0.0e+NaN");
    assert_eq!(rt("1.0e+NaN"), "1.0e+NaN");
    assert_eq!(rt("-0.0e+NaN"), "-0.0e+NaN");
}

#[test]
fn char_literals() {
    // C: read_char_literal / read_char_escape semantics.
    assert_eq!(rt("?a"), "97");
    assert_eq!(rt("?A"), "65");
    assert_eq!(rt("?\\n"), "10");
    assert_eq!(rt("?\\t"), "9");
    assert_eq!(rt("?\\e"), "27");
    assert_eq!(rt("?\\d"), "127");
    assert_eq!(rt("?\\s"), "32");
    assert_eq!(rt("?\\C-a"), "1");
    assert_eq!(rt("?\\^a"), "1");
    assert_eq!(rt("?\\C-?"), "127");
    // Control on non-letter: the CHAR_CTL bit.
    assert_eq!(rt("?\\C-1"), (0x4000000 + 0x31).to_string());
    // Meta: CHAR_META bit.
    assert_eq!(rt("?\\M-a"), (0x8000000 + 97).to_string());
    assert_eq!(rt("?\\M-\\C-b"), (0x8000000 + 2).to_string());
    // Super/hyper/alt/shift.
    assert_eq!(rt("?\\s-a"), (0x800000 + 97).to_string());
    assert_eq!(rt("?\\H-a"), (0x1000000 + 97).to_string());
    assert_eq!(rt("?\\A-a"), (0x400000 + 97).to_string());
    assert_eq!(rt("?\\S-a"), (0x2000000 + 97).to_string());
    // Octal and hex; 0x80..0xFF are raw bytes.
    assert_eq!(rt("?\\0"), "0");
    assert_eq!(rt("?\\101"), "65");
    assert_eq!(rt("?\\377"), "255");
    assert_eq!(rt("?\\x41"), "65");
    assert_eq!(rt("?\\xe9"), "233");
    assert_eq!(rt("?\\x2603"), "9731");
    // Unicode escapes and U+ names.
    assert_eq!(rt("?\\u00E9"), "233");
    assert_eq!(rt("?\\U0001F980"), "129408");
    assert_eq!(rt("?\\N{U+2603}"), "9731");
    // Multibyte literal char.
    assert_eq!(rt("?é"), "233");
    // ?? and ?\) etc.
    assert_eq!(rt("??"), "63");
    assert_eq!(rt("?\\("), "40");
}

#[test]
fn strings() {
    assert_eq!(rt(r#""hello""#), r#""hello""#);
    // Default flags: newline prints literally.
    assert_eq!(rt("\"a\\nb\""), "\"a\nb\"");
    assert_eq!(rt(r#""quote\"backslash\\""#), r#""quote\"backslash\\""#);
    // \s is space; \SPC and \LF vanish.
    assert_eq!(rt(r#""a\sb""#), "\"a b\"");
    assert_eq!(rt("\"a\\\nb\""), "\"ab\"");
    assert_eq!(rt("\"a\\ b\""), "\"ab\"");
    // Multibyte text round-trips as UTF-8.
    assert_eq!(rt("\"héllo λ 🦀\""), "\"héllo λ 🦀\"");
    // \xff makes a unibyte string; the byte prints in the internal
    // overlong form (oracle-verified: emacs -batch emits C1 BF).
    assert_eq!(rt_bytes("\"\\xff\""), vec![b'"', 0xC1, 0xBF, b'"']);
    assert_eq!(rt_bytes("\"\\377\""), vec![b'"', 0xC1, 0xBF, b'"']);
    // Raw byte in otherwise-multibyte string prints as octal escape.
    assert_eq!(rt("\"é\\377\""), "\"é\\377\"");
    // Octal-escape digit disambiguation: \3777 would misread.
    assert_eq!(rt("\"é\\3777\""), "\"é\\3777\"");
    // Control chars in strings: \C-a is char 1, printed literally.
    assert_eq!(rt_bytes("\"\\C-a\""), vec![b'"', 1, b'"']);
    // ?\C-SPC inconsistency: in strings, \C-SPC is NUL.
    assert_eq!(rt_bytes("\"\\C- \""), vec![b'"', 0, b'"']);
    // Meta in strings sets the 0x80 bit, making a unibyte string;
    // byte 0xE1 prints as internal form C1 A1.
    assert_eq!(rt_bytes("\"\\M-a\""), vec![b'"', 0xC1, 0xA1, b'"']);
}

#[test]
fn symbols() {
    assert_eq!(rt("foo"), "foo");
    assert_eq!(rt("foo-bar?baz"), "foo-bar?baz");
    assert_eq!(rt("1+"), "1+");
    assert_eq!(rt("\\1"), "\\1");
    assert_eq!(rt("\\12"), "\\12");
    assert_eq!(rt("1.5x"), "1.5x");
    // Number-confusable names get a leading backslash on output.
    {
        let mut heap = Heap::new();
        let name = heap.make_string("1");
        let sym = heap.make_symbol(name);
        assert_eq!(
            prin1_to_string(&heap, sym, &PrintFlags::default()),
            "\\1"
        );
    }
    // Leading dot / question mark.
    assert_eq!(rt("\\.foo"), "\\.foo");
    assert_eq!(rt("\\?foo"), "\\?foo");
    // Specials inside names stay escaped.
    assert_eq!(rt("foo\\ bar"), "foo\\ bar");
    assert_eq!(rt("foo\\;bar"), "foo\\;bar");
    assert_eq!(rt("foo\\#bar"), "foo\\#bar");
    // Non-ASCII symbol.
    assert_eq!(rt("λambda"), "λambda");
    // Empty symbol prints ##; ## reads as it.
    assert_eq!(rt("##"), "##");
    // t and nil.
    assert_eq!(rt("t"), "t");
    assert_eq!(rt("nil"), "nil");
    assert_eq!(rt("()"), "nil");
}

#[test]
fn gensyms() {
    let mut heap = Heap::new();
    let (obj, _) = read_from_string(&mut heap, "#:wobble").unwrap();
    // Default print-gensym nil: prints bare.
    assert_eq!(prin1_to_string(&heap, obj, &PrintFlags::default()), "wobble");
    // print-gensym t: #: prefix.
    let flags = PrintFlags {
        gensym: true,
        ..Default::default()
    };
    assert_eq!(prin1_to_string(&heap, obj, &flags), "#:wobble");
    // It is uninterned and distinct from the interned symbol.
    let interned = heap.intern("wobble");
    assert_ne!(obj, interned);
    // #: with no name.
    let (empty, _) = read_from_string(&mut heap, "#:").unwrap();
    assert_eq!(prin1_to_string(&heap, empty, &flags), "#:");
}

#[test]
fn lists_and_vectors() {
    assert_eq!(rt("(1 2 3)"), "(1 2 3)");
    assert_eq!(rt("(a . b)"), "(a . b)");
    assert_eq!(rt("(a b . c)"), "(a b . c)");
    assert_eq!(rt("(a . nil)"), "(a)");
    assert_eq!(rt("(())"), "(nil)");
    assert_eq!(rt("[1 2 3]"), "[1 2 3]");
    assert_eq!(rt("[]"), "[]");
    assert_eq!(rt("[a [b [c]]]"), "[a [b [c]]]");
    assert_eq!(rt("(1 . 2.5)"), "(1 . 2.5)");
    // Dot followed by ')' is C-faithfully a symbol.
    assert_eq!(rt("(a .)"), "(a \\.)");
}

#[test]
fn quote_family() {
    assert_eq!(rt("'foo"), "'foo");
    assert_eq!(rt("''foo"), "''foo");
    assert_eq!(rt("#'car"), "#'car");
    assert_eq!(rt("`(a ,b ,@c)"), "`(a ,b ,@c)");
    assert_eq!(rt("`(,@x)"), "`(,@x)");
    assert_eq!(rt("`,x"), "`,x");
    // Comma outside backquote prints as a plain list.
    assert_eq!(rt(",x"), "(\\, x)");
    // (quote a b) is not 'a.
    assert_eq!(rt("(quote a b)"), "(quote a b)");
    assert_eq!(rt("(quote . a)"), "(quote . a)");
    assert_eq!(rt("(function)"), "(function)");
    // Nested backquotes.
    assert_eq!(rt("``(,a ,,b)"), "``(,a ,,b)");
}

#[test]
fn circular_reads() {
    // #N= / #N# with the placeholder-repurposing optimization.
    assert_eq!(rt("(#1=a #1#)"), "(a a)");
    assert_eq!(rt("#1=(a #1#)"), "(a #0)");
    // Shared (non-circular) structure prints duplicated with
    // print-circle nil.
    assert_eq!(rt("(#1=(x) #1#)"), "((x) (x))");
    // Self-referential cdr: tortoise == head, so the very first cdr
    // advance trips the hare check (C prints "(a . #0)").
    let mut heap = Heap::new();
    let a = heap.intern("a");
    let cell = heap.cons(a, Qnil);
    heap.set_cdr(cell, cell);
    let printed = prin1_to_string(&heap, cell, &PrintFlags::default());
    assert_eq!(printed, "(a . #0)");
}

#[test]
fn print_length_and_level() {
    let mut heap = Heap::new();
    let (l, _) = read_from_string(&mut heap, "(1 2 3 4 5)").unwrap();
    let flags = PrintFlags {
        length: Some(3),
        ..Default::default()
    };
    assert_eq!(prin1_to_string(&heap, l, &flags), "(1 2 3 ...)");

    let (v, _) = read_from_string(&mut heap, "[1 2 3 4 5]").unwrap();
    assert_eq!(prin1_to_string(&heap, v, &flags), "[1 2 3 ...]");

    let (deep, _) = read_from_string(&mut heap, "(1 (2 (3 (4))))").unwrap();
    let flags = PrintFlags {
        level: Some(2),
        ..Default::default()
    };
    assert_eq!(prin1_to_string(&heap, deep, &flags), "(1 (2 ...))");
}

#[test]
fn comments_and_whitespace() {
    let mut heap = Heap::new();
    let forms = read_all_forms(
        &mut heap,
        "; leading comment\n  1 ;; mid\n 2\n;trailing\n",
    )
    .unwrap();
    let printed: Vec<String> = forms
        .iter()
        .map(|&f| prin1_to_string(&heap, f, &PrintFlags::default()))
        .collect();
    assert_eq!(printed, ["1", "2"]);

    // Comment inside a list, and before a dotted tail.
    assert_eq!(rt("(a ;; c\n b)"), "(a b)");
    assert_eq!(rt("(a . ;; c\n b)"), "(a . b)");
}

#[test]
fn multiple_forms_and_offsets() {
    let mut heap = Heap::new();
    let (obj, end) = read_from_string(&mut heap, "(a) (b)").unwrap();
    assert_eq!(prin1_to_string(&heap, obj, &PrintFlags::default()), "(a)");
    assert_eq!(end, 3);
}

#[test]
fn interning_during_read_is_shared() {
    let mut heap = Heap::new();
    let forms = read_all_forms(&mut heap, "foo foo").unwrap();
    assert_eq!(forms[0], forms[1], "same symbol object");
    assert_eq!(forms[0], heap.intern("foo"));
}

#[test]
fn errors() {
    use reader::ReadError;
    let mut heap = Heap::new();
    for (src, what) in [
        ("(a", "EOF in list"),
        ("\"abc", "EOF in string"),
        (")", "stray close"),
        ("]", "stray bracket"),
        ("(a . b c)", "two after dot"),
        ("#1#", "undefined label"),
        ("#1=#1#", "self ref"),
        ("?\\x", "x without digits"),
        ("#xg", "bad radix digit"),
        ("#(\"ab\" 0 2 (x 1 . y))", "dotted plist (oracle errors too)"),
        ("#(\"ab\" 0 5 (x 1))", "props end out of range"),
        ("#(\"ab\" 0 2)", "incomplete props triple"),
        ("#(1 0 1 nil)", "props head not a string"),
    ] {
        let r = read_from_string(&mut heap, src);
        assert!(r.is_err(), "{what}: {src} should fail, got {r:?}");
    }
    assert_eq!(
        read_from_string(&mut heap, ""),
        Err(ReadError::EndOfFile)
    );
    // But next_form treats pure-whitespace input as a clean end.
    let mut r = reader::Reader::new(&mut heap, "  ;; nothing\n");
    assert_eq!(r.next_form(), Ok(None));
}
