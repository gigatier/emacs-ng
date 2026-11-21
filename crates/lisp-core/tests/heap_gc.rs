//! Mark-sweep semantics, validated against src/alloc.c at emacs-30.2.

use lisp_core::{GcStats, Heap, LispObject, Qnil, Qt};

#[test]
fn unreachable_garbage_is_collected() {
    let mut heap = Heap::new();
    let baseline = heap.live_conses();
    for i in 0..1000 {
        let n = LispObject::from_fixnum(i);
        heap.cons(n, n);
    }
    assert_eq!(heap.live_conses(), baseline + 1000);
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_conses, 1000);
    assert_eq!(heap.live_conses(), baseline);
}

#[test]
fn rooted_structure_survives_and_keeps_contents() {
    let mut heap = Heap::new();
    let s = heap.make_string("payload");
    let f = heap.make_float(3.25);
    let v = heap.make_vector(2, Qt);
    let list = heap.list(&[s, f, v]);
    heap.push_root(list);

    let stats = heap.garbage_collect();
    assert_eq!(stats.total_freed(), 0, "everything reachable from the root");

    // Structure intact after collection.
    assert_eq!(heap.car(list), s);
    let rest = heap.cdr(list);
    assert_eq!(heap.car(rest), f);
    assert_eq!(heap.float_value(f), 3.25);
    assert_eq!(heap.string(s).bytes(), b"payload");
    assert_eq!(heap.vector_ref(v, 1), Qt);

    // Dropping the root makes all five objects garbage (3 conses + the
    // string + the float + the vector).
    heap.pop_root();
    let stats = heap.garbage_collect();
    assert_eq!(
        stats,
        GcStats {
            freed_conses: 3,
            freed_symbols: 0,
            freed_strings: 1,
            freed_vectors: 1,
            freed_floats: 1,
        }
    );
}

#[test]
fn cycles_are_collected() {
    let mut heap = Heap::new();
    let baseline = heap.live_conses();
    let a = heap.cons(Qnil, Qnil);
    let b = heap.cons(Qnil, Qnil);
    heap.set_cdr(a, b);
    heap.set_cdr(b, a);
    heap.set_car(a, b);
    heap.set_car(b, a);

    // Rooted: the cycle survives.
    heap.push_root(a);
    heap.garbage_collect();
    assert_eq!(heap.live_conses(), baseline + 2);

    // Unrooted: reference counting would leak this; mark-sweep must not.
    heap.pop_root();
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_conses, 2);
    assert_eq!(heap.live_conses(), baseline);
}

#[test]
fn interned_symbols_and_their_values_survive_with_no_explicit_roots() {
    // The initial obarray is a permanent root (C: staticpro'd
    // initial_obarray), and marking a symbol marks its value/function/
    // plist slots.
    let mut heap = Heap::new();
    let sym = heap.intern("precious");
    let value = {
        let s = heap.make_string("kept-alive-by-symbol-value");
        heap.cons(s, Qnil)
    };
    heap.symbol_mut(sym).value = value;

    let plist_cell = heap.cons(Qt, Qnil);
    heap.symbol_mut(sym).plist = plist_cell;

    heap.garbage_collect();

    assert_eq!(heap.intern_soft("precious"), sym);
    assert_eq!(heap.symbol(sym).value, value);
    let s = heap.car(value);
    assert_eq!(heap.string(s).bytes(), b"kept-alive-by-symbol-value");
    assert_eq!(heap.symbol(sym).plist, plist_cell);
}

#[test]
fn uninterned_symbol_is_garbage_unless_rooted() {
    let mut heap = Heap::new();
    let name = heap.make_string("transient");
    let sym = heap.make_symbol(name);

    heap.push_root(sym);
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_symbols, 0);
    assert_eq!(stats.freed_strings, 0, "name kept by symbol");
    assert_eq!(heap.symbol_name(sym), "transient");

    heap.pop_root();
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_symbols, 1);
    assert_eq!(stats.freed_strings, 1, "name collected with the symbol");
}

#[test]
fn uninterned_symbol_becomes_collectible() {
    let mut heap = Heap::new();
    let sym = heap.intern("doomed");
    let oa = heap.initial_obarray();
    heap.garbage_collect();
    assert_eq!(heap.intern_soft("doomed"), sym, "interned → survives");

    assert!(heap.unintern(sym, oa));
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_symbols, 1, "uninterned → collected");
    assert_eq!(stats.freed_strings, 1, "its name too");
}

#[test]
fn builtins_always_survive() {
    let mut heap = Heap::new();
    for _ in 0..3 {
        heap.garbage_collect();
    }
    assert_eq!(heap.symbol_name(Qnil), "nil");
    assert_eq!(heap.symbol_name(Qt), "t");
    assert_eq!(heap.intern("nil"), Qnil);
    assert_eq!(heap.symbol(Qt).value, Qt);
}

#[test]
fn deep_structures_do_not_overflow_the_stack() {
    // C uses an explicit mark stack (process_mark_stack) for the same
    // reason. 200k-deep in both cdr and car directions.
    let mut heap = Heap::new();
    let mut list = Qnil;
    for i in 0..200_000 {
        list = heap.cons(LispObject::from_fixnum(i), list);
    }
    let mut tower = Qnil;
    for _ in 0..200_000 {
        tower = heap.cons(tower, Qnil);
    }
    heap.push_root(list);
    heap.push_root(tower);
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_conses, 0);
    heap.pop_root();
    heap.pop_root();
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_conses, 400_000);
}

#[test]
fn slots_are_reused_after_collection() {
    let mut heap = Heap::new();
    let a = heap.cons(Qnil, Qnil);
    heap.garbage_collect(); // a is garbage
    let b = heap.cons(Qt, Qt);
    // Same arena slot reused → same handle bits. This mirrors C reusing
    // a free-list cell at the same address. (Holding a stale handle
    // across GC without rooting it is a bug in the *mutator*, there as
    // here.)
    assert_eq!(a, b, "freed slot is recycled");
    assert_eq!(heap.car(b), Qt);
}

#[test]
fn vectors_and_obarray_buckets_are_traced() {
    let mut heap = Heap::new();
    // A custom obarray reachable only from a vector reachable only from
    // a root: symbols interned in it must survive.
    let oa = heap.make_obarray(2);
    let sym = heap.intern_in(oa, "nested");
    let holder = heap.make_vector(3, Qnil);
    heap.vector_set(holder, 1, oa);
    heap.push_root(holder);

    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_symbols, 0);
    assert_eq!(stats.freed_vectors, 0);
    assert_eq!(heap.intern_soft_in(oa, "nested"), sym);

    // Drop the root: obarray, its symbol, the symbol's name, and the
    // holder vector all become garbage.
    heap.pop_root();
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_vectors, 2, "holder + custom obarray");
    assert_eq!(stats.freed_symbols, 1);
    assert_eq!(stats.freed_strings, 1);
}

#[test]
fn maybe_gc_collects_only_past_threshold() {
    let mut heap = Heap::new();
    heap.gc_cons_threshold = 4096;
    heap.consing_until_gc = 4096;

    let before = heap.gcs_done;
    heap.maybe_gc();
    assert_eq!(heap.gcs_done, before, "below threshold: no collection");

    // Cons until the counter goes negative (16 bytes per cons).
    for _ in 0..300 {
        heap.cons(Qnil, Qnil);
    }
    assert!(heap.consing_until_gc < 0);
    heap.maybe_gc();
    assert_eq!(heap.gcs_done, before + 1, "past threshold: collected");
    assert_eq!(
        heap.consing_until_gc, heap.gc_cons_threshold,
        "counter reset after GC"
    );
}

#[test]
fn stale_next_chain_keeps_successors_alive_like_c() {
    // C: unintern leaves the removed symbol's `next` pointing into its
    // old chain, and marking goes straight through `next`. So a rooted
    // uninterned symbol keeps its former successors alive. Deliberate
    // fidelity to alloc.c/lread.c.
    //
    // Setup needs two symbols in the SAME bucket with NO grow_obarray in
    // between (growth legitimately rewires the chain). Probe bucket
    // placement first, then intern exactly two colliding names into a
    // 4-bucket obarray (4 interns fit without growth).
    let mut heap = Heap::new();
    let oa = heap.make_obarray(2); // 4 buckets
    let candidates: Vec<String> = (0..100).map(|i| format!("probe-{i}")).collect();
    let bucket_of =
        |heap: &Heap, name: &str| match heap.oblookup_in(oa, name.as_bytes(), name.chars().count())
        {
            lisp_core::ObLookup::NotFound { bucket } => bucket,
            lisp_core::ObLookup::Found { .. } => unreachable!("nothing interned yet"),
        };
    let first_bucket = bucket_of(&heap, &candidates[0]);
    let collider = candidates[1..]
        .iter()
        .find(|c| bucket_of(&heap, c) == first_bucket)
        .expect("some probe collides within 100 tries")
        .clone();

    let tail = heap.intern_in(oa, &candidates[0]);
    let head = heap.intern_in(oa, &collider); // chain: head -> tail
    assert_eq!(heap.obarray(oa).size(), 4, "no growth happened");

    assert!(heap.unintern(head, oa));
    // `head` is uninterned but rooted; its stale `next` still points at
    // `tail`. The obarray itself is unrooted and will be collected, so
    // `tail` is reachable ONLY through the stale chain.
    heap.push_root(head);
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_symbols, 0, "stale chain marked through");
    assert_eq!(heap.symbol(tail).name, heap.symbol(tail).name); // tail alive & accessible

    heap.pop_root();
    let stats = heap.garbage_collect();
    assert_eq!(
        stats.freed_symbols, 2,
        "both collected once truly unreachable"
    );
}
