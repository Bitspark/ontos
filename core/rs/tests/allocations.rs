//! Walking a value up to five tuples deep costs no work stack (Bitspark/ontos#31,
//! Bitspark/ontos#45).
//!
//! `Clone`, `PartialEq`, `Hash` and dropping walk a value with an explicit stack, so a value of
//! any depth is safe (ontos-internal#340). The walks keep their first four open tuples in place
//! (`INLINE_FRAMES` in `src/lib.rs`), so for a value nested up to five tuples deep, cloning
//! allocates exactly the buffers the clone owns, comparing (either way round) and hashing
//! allocate nothing, and dropping allocates nothing and frees exactly the value's own buffers. A
//! deeper value allocates one work stack, once; comparing and hashing keep a frame only for a
//! tuple with items still to visit, so a chain of one-item tuples needs none. The counting allocator is shared with
//! codec/rs/tests/allocations.rs.

#[path = "support/counting_alloc.rs"]
mod counting_alloc;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::hint::black_box;

use counting_alloc::{measure, Counts};
use ontos_core::Value;

/// `INLINE_FRAMES` in src/lib.rs: the open tuples a walk keeps in place.
const INLINE_FRAMES: usize = 4;

/// The heap buffers a value owns, as (count, bytes): one per non-empty atom, holding its bytes,
/// and one per non-empty tuple, holding its items. Empty ones own no buffer.
fn owned_buffers(value: &Value) -> (usize, usize) {
    match value {
        Value::Atom(atom) if atom.is_empty() => (0, 0),
        Value::Atom(atom) => (1, atom.len()),
        Value::Tuple(tuple) => {
            let own = if tuple.is_empty() {
                (0, 0)
            } else {
                (1, tuple.len() * size_of::<Value>())
            };
            tuple
                .items()
                .iter()
                .map(owned_buffers)
                .fold(own, |a, b| (a.0 + b.0, a.1 + b.1))
        }
    }
}

/// `depth` one-item tuples around the atom "a".
fn chain(depth: usize) -> Value {
    let mut v = Value::atom([0x61]);
    for _ in 0..depth {
        v = Value::tuple([v]);
    }
    v
}

/// `depth` tuples, each holding the next and then an atom, around the atom "a": every tuple has
/// an item still to visit after the nested one, so a walk keeps a frame for each.
fn comb(depth: usize) -> Value {
    let mut v = Value::atom([0x61]);
    for _ in 0..depth {
        v = Value::tuple([v, Value::atom([0x62])]);
    }
    v
}

fn atoms() -> Vec<Value> {
    vec![
        Value::atom([]),
        Value::atom([0x61]),
        Value::atom([0x62; 32]),
        Value::atom([0x63; 300]),
    ]
}

/// Values up to `INLINE_FRAMES + 1` tuples deep: atoms; tuples of atoms (the empty tuple, a
/// single item, the canonical-key pair a consumer builds per fact, a wider tuple that includes
/// the empty atom); a tuple of pairs; a key with one composite argument; a tuple with a nested
/// tuple before an atom; and the deepest comb that stays in place.
fn values() -> Vec<Value> {
    let mut values = atoms();
    values.push(Value::tuple([]));
    values.push(Value::tuple([Value::atom([0x61])]));
    values.push(Value::tuple([
        Value::atom([0x6b; 16]),
        Value::atom([0x76; 16]),
    ]));
    values.push(Value::tuple(atoms().into_iter().chain(atoms())));
    values.push(Value::tuple([
        Value::tuple([Value::atom([1; 4]), Value::atom([2; 4])]),
        Value::tuple([Value::atom([3; 4]), Value::atom([4; 4])]),
    ]));
    values.push(Value::tuple([
        Value::atom([0x6b; 16]),
        Value::tuple([Value::atom([1; 8]), Value::atom([2; 8])]),
    ]));
    values.push(Value::tuple([
        Value::tuple([
            Value::atom([1]),
            Value::tuple([Value::atom([2]), Value::atom([3])]),
        ]),
        Value::atom([4]),
    ]));
    values.push(comb(INLINE_FRAMES + 1));
    values
}

/// Also the positive control: these counts are not zero, so the counter is live on this thread.
#[test]
fn cloning_allocates_only_the_clone() {
    for value in values() {
        let (clone, counts) = measure(|| black_box(&value).clone());
        let (buffers, bytes) = owned_buffers(&value);
        assert_eq!(
            counts,
            Counts {
                allocs: buffers,
                alloc_bytes: bytes,
                reallocs: 0,
                deallocs: 0,
            },
            "clone of {value}"
        );
        assert!(clone == value);
    }
}

#[test]
fn comparing_allocates_nothing_either_way_round() {
    let values = values();
    // A value far deeper than the in-place frames, on either side: the walk stops at the first
    // difference, before it could need the heap.
    let deep = chain(100);
    for a in &values {
        for b in &values {
            let (equal, counts) = measure(|| black_box(a) == black_box(b));
            assert_eq!(counts, Counts::default(), "{a} == {b}");
            assert_eq!(equal, std::ptr::eq(a, b), "{a} == {b}");
        }
        let copy = a.clone();
        let (equal, counts) = measure(|| black_box(a) == black_box(&copy));
        assert_eq!(counts, Counts::default(), "{a} == its clone");
        assert!(equal);
        let (equal, counts) = measure(|| black_box(a) == black_box(&deep));
        assert_eq!(counts, Counts::default(), "{a} == deep");
        assert!(!equal);
        let (equal, counts) = measure(|| black_box(&deep) == black_box(a));
        assert_eq!(counts, Counts::default(), "deep == {a}");
        assert!(!equal);
    }
}

#[test]
fn hashing_allocates_nothing() {
    for value in values() {
        let mut hasher = DefaultHasher::new();
        let ((), counts) = measure(|| black_box(&value).hash(&mut hasher));
        assert_eq!(counts, Counts::default(), "hash of {value}");
        black_box(hasher.finish());
    }
}

#[test]
fn dropping_only_frees_the_value_own_buffers() {
    for value in values() {
        let (buffers, _) = owned_buffers(&value);
        let shown = value.to_string();
        let ((), counts) = measure(|| drop(black_box(value)));
        assert_eq!(
            counts,
            Counts {
                deallocs: buffers,
                ..Counts::default()
            },
            "drop of {shown}"
        );
    }
}

/// One tuple deeper than the in-place frames hold: each walk allocates one work stack (a
/// `Vec`'s first capacity, four frames), never grows it, and frees it before it returns.
/// Dropping needs none: it reuses the value's own item vectors.
#[test]
fn one_tuple_past_the_in_place_frames_costs_one_work_stack() {
    let value = comb(INLINE_FRAMES + 2);
    let (buffers, bytes) = owned_buffers(&value);
    let (clone, counts) = measure(|| black_box(&value).clone());
    assert_eq!(
        (counts.allocs, counts.reallocs, counts.deallocs),
        (buffers + 1, 0, 1),
        "{counts:?}"
    );
    assert!(counts.alloc_bytes > bytes);
    let (equal, counts) = measure(|| black_box(&value) == black_box(&clone));
    assert!(equal);
    assert_eq!(
        (counts.allocs, counts.reallocs, counts.deallocs),
        (1, 0, 1),
        "{counts:?}"
    );
    let mut hasher = DefaultHasher::new();
    let ((), counts) = measure(|| black_box(&value).hash(&mut hasher));
    assert_eq!(
        (counts.allocs, counts.reallocs, counts.deallocs),
        (1, 0, 1),
        "{counts:?}"
    );
    let ((), counts) = measure(|| drop(black_box(clone)));
    assert_eq!(
        counts,
        Counts {
            deallocs: buffers,
            ..Counts::default()
        }
    );
}

/// A tuple that is its parent's last item is entered in place of the parent, so a chain of
/// one-item tuples needs no frame at all: comparing and hashing one allocate nothing however
/// deep it is. Cloning keeps every open tuple, so it is not covered here.
#[test]
fn a_chain_needs_no_work_stack_to_compare_or_hash() {
    let value = chain(10_000);
    let clone = value.clone();
    let (equal, counts) = measure(|| black_box(&value) == black_box(&clone));
    assert_eq!(counts, Counts::default());
    assert!(equal);
    let mut hasher = DefaultHasher::new();
    let ((), counts) = measure(|| black_box(&value).hash(&mut hasher));
    assert_eq!(counts, Counts::default());
}
