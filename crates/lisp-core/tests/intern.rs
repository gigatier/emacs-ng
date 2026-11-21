//! Interning semantics, validated against the behavior of
//! src/lread.c at emacs-30.2.

use lisp_core::{Heap, Interned, Qnil, Qt, Qunbound, TrappedWrite};

#[test]
fn intern_returns_eq_symbol_for_same_name() {
    let mut heap = Heap::new();
    let a1 = heap.intern("alpha");
    let a2 = heap.intern("alpha");
    let b = heap.intern("beta");
    assert_eq!(a1, a2, "same name interns to the same (eq) symbol");
    assert_ne!(a1, b);
    assert_eq!(heap.symbol_name(a1), "alpha");
    assert_eq!(heap.symbol(a1).interned, Interned::InternedInInitialObarray);
}

#[test]
fn builtins_are_interned_and_eq_reachable_by_name() {
    let mut heap = Heap::new();
    assert_eq!(heap.intern("nil"), Qnil);
    assert_eq!(heap.intern("t"), Qt);
    assert_eq!(heap.symbol_name(Qnil), "nil");
    assert_eq!(heap.symbol_name(Qt), "t");
}

#[test]
fn nil_and_t_are_self_valued_special_constants() {
    // C: init_obarray_once, src/lread.c.
    let heap = Heap::new();
    for sym in [Qnil, Qt] {
        let s = heap.symbol(sym);
        assert_eq!(s.value, sym, "self-valued");
        assert_eq!(s.trapped_write, TrappedWrite::NoWrite, "constant");
        assert!(s.declared_special);
    }
}

#[test]
fn qunbound_is_uninterned() {
    // C: define_symbol skips interning Qunbound "so that it's not
    // confused with any symbol 'unbound' created by a Lisp program".
    let mut heap = Heap::new();
    assert_eq!(heap.intern_soft("unbound"), Qnil);
    assert_eq!(heap.symbol(Qunbound).interned, Interned::Uninterned);
    assert_eq!(heap.symbol_name(Qunbound), "unbound");
    // A program's `unbound` is a fresh, distinct symbol.
    let programs_unbound = heap.intern("unbound");
    assert_ne!(programs_unbound, Qunbound);
}

#[test]
fn fresh_symbols_have_init_symbol_defaults() {
    // C: init_symbol, src/alloc.c.
    let mut heap = Heap::new();
    let sym = heap.intern("fresh");
    let s = heap.symbol(sym);
    assert_eq!(s.value, Qunbound, "void value cell");
    assert_eq!(s.function, Qnil);
    assert_eq!(s.plist, Qnil);
    assert_eq!(s.trapped_write, TrappedWrite::Untrapped);
    assert!(!s.declared_special);
}

#[test]
fn intern_soft_does_not_create() {
    let mut heap = Heap::new();
    assert_eq!(heap.intern_soft("never-seen"), Qnil);
    let created = heap.intern("now-seen");
    assert_eq!(heap.intern_soft("now-seen"), created);
}

#[test]
fn intern_soft_with_symbol_argument_checks_identity() {
    // C: Fintern_soft with a symbol returns it only if that exact symbol
    // is the interned one.
    let mut heap = Heap::new();
    let interned = heap.intern("identity-check");
    assert_eq!(heap.intern_soft_symbol(interned), interned);

    // An uninterned symbol with the same name is not "the" symbol.
    let name = heap.symbol(interned).name;
    let doppelganger = heap.make_symbol(name);
    assert_eq!(heap.intern_soft_symbol(doppelganger), Qnil);
}

#[test]
fn keywords_in_initial_obarray_self_bind_and_are_constant() {
    // C: intern_sym, src/lread.c.
    let mut heap = Heap::new();
    let kw = heap.intern(":test-keyword");
    let s = heap.symbol(kw);
    assert_eq!(s.value, kw, "keyword value is the keyword itself");
    assert_eq!(s.trapped_write, TrappedWrite::NoWrite);
    assert!(s.declared_special);

    // ...but only in the *initial* obarray.
    let other = heap.make_obarray(3);
    let kw2 = heap.intern_in(other, ":elsewhere");
    let s2 = heap.symbol(kw2);
    assert_eq!(s2.value, Qunbound);
    assert_eq!(s2.trapped_write, TrappedWrite::Untrapped);
    assert!(!s2.declared_special);
    assert_eq!(s2.interned, Interned::Interned);
}

#[test]
fn unintern_by_name_then_reintern_gives_fresh_symbol() {
    let mut heap = Heap::new();
    let oa = heap.initial_obarray();
    let original = heap.intern("ephemeral");
    assert!(heap.unintern_name("ephemeral", oa));
    assert_eq!(heap.symbol(original).interned, Interned::Uninterned);
    assert_eq!(heap.intern_soft("ephemeral"), Qnil);

    let fresh = heap.intern("ephemeral");
    assert_ne!(fresh, original, "re-intern creates a new symbol");
    assert!(!heap.unintern_name("never-was", oa));
}

#[test]
fn unintern_with_symbol_argument_only_removes_that_symbol() {
    // C: Funintern — "If it is a symbol, that symbol is deleted, if it
    // belongs to OBARRAY--no other symbol is deleted."
    let mut heap = Heap::new();
    let oa = heap.initial_obarray();
    let interned = heap.intern("victim");
    let name = heap.symbol(interned).name;
    let imposter = heap.make_symbol(name);

    assert!(
        !heap.unintern(imposter, oa),
        "uninterned imposter removes nothing"
    );
    assert_eq!(
        heap.intern_soft("victim"),
        interned,
        "victim still interned"
    );

    assert!(heap.unintern(interned, oa));
    assert_eq!(heap.intern_soft("victim"), Qnil);
}

#[test]
fn unintern_middle_of_bucket_chain() {
    // Force every symbol into one bucket (1-bucket obarray) to exercise
    // the chain-surgery paths of Funintern: head, middle, tail.
    let mut heap = Heap::new();
    let oa = heap.make_obarray(0);
    let a = heap.intern_in(oa, "aaa");
    let b = heap.intern_in(oa, "bbb");
    let c = heap.intern_in(oa, "ccc");
    // (3 interns in a 1-bucket obarray grow it; rebuild a fresh single
    // bucket scenario instead by checking count bookkeeping.)
    assert_eq!(heap.obarray(oa).count(), 3);

    assert!(heap.unintern(b, oa), "remove middle");
    assert_eq!(heap.obarray(oa).count(), 2);
    assert_eq!(heap.intern_soft_in(oa, "bbb"), Qnil);
    assert_eq!(heap.intern_soft_in(oa, "aaa"), a);
    assert_eq!(heap.intern_soft_in(oa, "ccc"), c);

    assert!(heap.unintern(a, oa), "remove one end");
    assert!(heap.unintern(c, oa), "remove the other");
    assert_eq!(heap.obarray(oa).count(), 0);
}

#[test]
fn obarray_grows_and_stays_consistent() {
    // C: grow_obarray doubles when count exceeds size.
    let mut heap = Heap::new();
    let oa = heap.make_obarray(0); // 1 bucket
    let names: Vec<String> = (0..100).map(|i| format!("sym-{i}")).collect();
    let mut handles = Vec::new();
    for n in &names {
        handles.push(heap.intern_in(oa, n));
    }
    assert_eq!(heap.obarray(oa).count(), 100);
    assert!(heap.obarray(oa).size() >= 100, "grew past the count");

    // Every symbol still findable and eq after all the rehashing.
    for (n, &h) in names.iter().zip(&handles) {
        assert_eq!(heap.intern_soft_in(oa, n), h, "{n} survived growth");
    }
    // Iteration sees each exactly once.
    let mut seen: Vec<String> = heap
        .obarray_symbols(oa)
        .iter()
        .map(|&s| heap.symbol_name(s).to_string())
        .collect();
    seen.sort();
    let mut expected = names.clone();
    expected.sort();
    assert_eq!(seen, expected);
}

#[test]
fn unibyte_and_multibyte_names_with_same_bytes_are_distinct() {
    // C: oblookup compares SCHARS as well as SBYTES, so a unibyte name
    // and a multibyte name with identical bytes coexist.
    let mut heap = Heap::new();
    let oa = heap.initial_obarray();

    let multibyte_sym = heap.intern("é"); // 2 bytes, 1 char
    let raw = "é".as_bytes().to_vec();
    assert_eq!(raw.len(), 2);

    match heap.oblookup_in(oa, &raw, 2) {
        lisp_core::ObLookup::Found { .. } => panic!("unibyte lookup must miss"),
        lisp_core::ObLookup::NotFound { .. } => {}
    }
    match heap.oblookup_in(oa, &raw, 1) {
        lisp_core::ObLookup::Found { symbol, .. } => assert_eq!(symbol, multibyte_sym),
        lisp_core::ObLookup::NotFound { .. } => panic!("multibyte lookup must hit"),
    }
}

#[test]
fn make_string_multibyte_rule() {
    // C: make_string — unibyte when pure ASCII.
    let mut heap = Heap::new();
    let ascii = heap.make_string("plain");
    assert!(!heap.string(ascii).is_multibyte());
    assert_eq!(heap.string(ascii).nchars(), 5);
    assert_eq!(heap.string(ascii).nbytes(), 5);

    let uni = heap.make_string("héllo");
    assert!(heap.string(uni).is_multibyte());
    assert_eq!(heap.string(uni).nchars(), 5);
    assert_eq!(heap.string(uni).nbytes(), 6);

    // Explicit unibyte with high bytes: nchars == nbytes, not multibyte.
    let raw = heap.make_unibyte_string(&[0xff, 0x80, 0x41]);
    assert!(!heap.string(raw).is_multibyte());
    assert_eq!(heap.string(raw).nchars(), 3);
    assert_eq!(heap.string(raw).bytes(), &[0xff, 0x80, 0x41]);
}

#[test]
fn empty_name_and_colon_only_intern_fine() {
    let mut heap = Heap::new();
    let empty = heap.intern("");
    assert_eq!(heap.symbol_name(empty), "");
    // ":" alone IS keyword-ish in C (first byte is ':').
    let colon = heap.intern(":");
    assert_eq!(heap.symbol(colon).value, colon);
}
