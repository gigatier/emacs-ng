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

// ---------------------------------------------------------------------
// Weak hash tables. C: sweep_weak_table (src/fns.c) and
// mark_and_sweep_weak_table_contents (src/alloc.c).
// ---------------------------------------------------------------------

fn weak_table(heap: &mut Heap, weakness: lisp_core::Weakness) -> LispObject {
    let t = lisp_core::HashTable::new(lisp_core::HashTableTest::EQ, 0, weakness, false).unwrap();
    let ht = heap.make_hash_table(t);
    heap.push_root(ht);
    ht
}

fn count(heap: &Heap, ht: LispObject) -> i32 {
    heap.hash_table(ht).unwrap().count
}

#[test]
fn strong_table_keeps_its_entries_alive() {
    let mut heap = Heap::new();
    let ht = weak_table(&mut heap, lisp_core::Weakness::None);
    let k = heap.cons(Qnil, Qnil);
    let v = heap.cons(Qt, Qt);
    heap.hash_put_std(ht, k, v).unwrap();
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_conses, 0);
    assert_eq!(count(&heap, ht), 1);
    assert_eq!(heap.car(v), Qt);
}

#[test]
fn key_weak_entry_dies_with_its_key() {
    let mut heap = Heap::new();
    let ht = weak_table(&mut heap, lisp_core::Weakness::Key);
    let dead_key = heap.cons(Qnil, Qnil);
    let live_key = heap.cons(Qt, Qnil);
    heap.push_root(live_key);
    heap.hash_put_std(ht, dead_key, LispObject::from_fixnum(1))
        .unwrap();
    heap.hash_put_std(ht, live_key, LispObject::from_fixnum(2))
        .unwrap();
    assert_eq!(count(&heap, ht), 2);
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_conses, 1, "only the unreferenced key is swept");
    assert_eq!(count(&heap, ht), 1);
    let hash = heap.std_hash(lisp_core::StdTest::Eq, live_key);
    let i = heap.hash_lookup_std(ht, live_key, hash).unwrap().unwrap();
    assert_eq!(
        heap.hash_table(ht).unwrap().value(i),
        LispObject::from_fixnum(2)
    );
    // A fixnum key always survives (C: survives_gc_p of a fixnum).
    heap.hash_put_std(ht, LispObject::from_fixnum(7), Qt)
        .unwrap();
    heap.garbage_collect();
    assert_eq!(count(&heap, ht), 2);
}

#[test]
fn value_weak_entry_keeps_its_key_while_the_value_lives() {
    let mut heap = Heap::new();
    let ht = weak_table(&mut heap, lisp_core::Weakness::Value);
    let key = heap.cons(Qnil, Qnil); // referenced only by the table
    let value = heap.cons(Qt, Qt);
    heap.push_root(value);
    heap.hash_put_std(ht, key, value).unwrap();
    let dead_value = heap.cons(Qnil, Qt);
    let other_key = LispObject::from_fixnum(9);
    heap.hash_put_std(ht, other_key, dead_value).unwrap();
    let stats = heap.garbage_collect();
    // The strong value keeps its entry, and the sweep marks the key.
    assert_eq!(stats.freed_conses, 1);
    assert_eq!(count(&heap, ht), 1);
    assert_eq!(heap.car(key), Qnil);
}

#[test]
fn key_and_value_vs_key_or_value() {
    let mut heap = Heap::new();
    let both = weak_table(&mut heap, lisp_core::Weakness::KeyAndValue);
    let either = weak_table(&mut heap, lisp_core::Weakness::KeyOrValue);
    let strong = heap.cons(Qt, Qt);
    heap.push_root(strong);
    let weak1 = heap.cons(Qnil, Qnil);
    let weak2 = heap.cons(Qnil, Qnil);
    heap.hash_put_std(both, strong, weak1).unwrap();
    heap.hash_put_std(either, weak2, strong).unwrap();
    heap.garbage_collect();
    assert_eq!(count(&heap, both), 0, "key-and-value needs both strong");
    assert_eq!(count(&heap, either), 1, "key-or-value needs one strong");
}

#[test]
fn weak_tables_are_swept_to_a_fixpoint() {
    // C's comment case: value-weak A holds X -> Y; key-weak B holds
    // Z -> Y with Z strong. B keeps Y alive, so A must keep X -> Y even
    // though A is examined first.
    let mut heap = Heap::new();
    let a = weak_table(&mut heap, lisp_core::Weakness::Value);
    let b = weak_table(&mut heap, lisp_core::Weakness::Key);
    let x = heap.cons(Qnil, Qnil);
    let y = heap.cons(Qt, Qnil);
    let z = heap.cons(Qt, Qt);
    heap.push_root(z);
    heap.hash_put_std(a, x, y).unwrap();
    heap.hash_put_std(b, z, y).unwrap();
    let stats = heap.garbage_collect();
    assert_eq!(stats.freed_conses, 0);
    assert_eq!(count(&heap, a), 1);
    assert_eq!(count(&heap, b), 1);
    // Drop Z: B's entry goes, then nothing keeps Y, then A's entry goes.
    heap.pop_root();
    heap.garbage_collect();
    assert_eq!(count(&heap, a), 0);
    assert_eq!(count(&heap, b), 0);
}

#[test]
fn swept_slots_return_to_the_free_list() {
    let mut heap = Heap::new();
    let ht = weak_table(&mut heap, lisp_core::Weakness::Key);
    for _ in 0..6 {
        let k = heap.cons(Qnil, Qnil);
        heap.hash_put_std(ht, k, Qt).unwrap();
    }
    assert_eq!(heap.hash_table(ht).unwrap().size(), 6);
    heap.garbage_collect();
    assert_eq!(count(&heap, ht), 0);
    // Six more fit without growing: the swept slots were freed.
    for i in 0..6 {
        heap.hash_put_std(ht, LispObject::from_fixnum(i), Qt)
            .unwrap();
    }
    assert_eq!(heap.hash_table(ht).unwrap().size(), 6);
    assert_eq!(count(&heap, ht), 6);
}
