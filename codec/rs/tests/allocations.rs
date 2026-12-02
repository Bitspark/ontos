//! Encoding and measuring a value up to five tuples deep costs no work stack, and `encode`
//! allocates its output once (Bitspark/ontos#31, Bitspark/ontos#45).
//!
//! `encode` and `measure` walk with an explicit stack, so a value of any depth is safe
//! (ontos-internal#340). The walk keeps its first four open tuples in place (`INLINE_FRAMES` in
//! `src/lib.rs`), and `encode` adds up the exact length before it writes. So for a value nested
//! up to five tuples deep, encoding allocates its output buffer, at its exact length, and
//! nothing else, and measuring allocates nothing. The counting allocator is ontos-core's
//! (core/rs/tests/support/counting_alloc.rs).

#[path = "../../../core/rs/tests/support/counting_alloc.rs"]
mod counting_alloc;

use std::hint::black_box;

use counting_alloc::{measure as count, Counts};
use ontos_codec::{decode, encode, measure, MeasureBounds};
use ontos_core::Value;

/// `INLINE_FRAMES` in src/lib.rs: the open tuples a walk keeps in place.
const INLINE_FRAMES: usize = 4;

const UNBOUNDED: MeasureBounds = MeasureBounds {
    max_encoded_bytes: u64::MAX,
    max_occurrences: u64::MAX,
    max_height: u64::MAX,
};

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
/// the empty atom); a tuple of pairs; a key with one composite argument; and the deepest comb
/// that stays in place.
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
    values.push(comb(INLINE_FRAMES + 1));
    values
}

/// One allocation of exactly the output's length, no realloc and no free: the only buffer
/// encode creates is the one it returns, sized once. A work stack would be a second
/// allocation, freed before encode returns.
#[test]
fn encoding_allocates_only_its_output_once() {
    for value in values() {
        let (bytes, counts) = count(|| encode(black_box(&value)));
        assert_eq!(
            counts,
            Counts {
                allocs: 1,
                alloc_bytes: bytes.len(),
                reallocs: 0,
                deallocs: 0,
            },
            "encoding {value}"
        );
        assert_eq!(bytes.capacity(), bytes.len());
        assert!(decode(&bytes).unwrap() == value);
    }
}

#[test]
fn measuring_allocates_nothing() {
    for value in values() {
        let (measures, counts) = count(|| measure(black_box(&value), UNBOUNDED));
        assert_eq!(counts, Counts::default(), "measuring {value}");
        assert_eq!(measures.unwrap().encoded_bytes, encode(&value).len() as u64);
    }
}

/// One tuple deeper than the in-place frames hold: the length walk and the writing walk each
/// allocate one work stack and free it, and the output is still allocated once. `measure`
/// allocates one work stack.
#[test]
fn one_tuple_past_the_in_place_frames_costs_one_work_stack_per_walk() {
    let value = comb(INLINE_FRAMES + 2);
    let (bytes, counts) = count(|| encode(black_box(&value)));
    assert_eq!(
        (counts.allocs, counts.reallocs, counts.deallocs),
        (3, 0, 2),
        "{counts:?}"
    );
    assert_eq!(bytes.capacity(), bytes.len());
    let (_, counts) = count(|| measure(black_box(&value), UNBOUNDED));
    assert_eq!(
        (counts.allocs, counts.reallocs, counts.deallocs),
        (1, 0, 1),
        "{counts:?}"
    );
}

/// The heap buffers a value owns, as (count, bytes): one per non-empty atom, holding its bytes,
/// and one per non-empty tuple, holding its items.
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

/// The most tuples the decoder has open at once: the non-empty tuples on the deepest path,
/// because a tuple stays open until its last item is read.
fn open_tuples(value: &Value) -> usize {
    match value {
        Value::Tuple(tuple) if !tuple.is_empty() => {
            1 + tuple.items().iter().map(open_tuples).max().unwrap_or(0)
        }
        _ => 0,
    }
}

/// Decoding allocates the buffers the value keeps and, for a non-empty tuple, one stack of the
/// tuples still being filled, freed before it returns; the stack's first push reserves four
/// (Vec<Value>, usize) slots, and a fifth open tuple grows it once. Reading a length or an
/// arity allocates nothing: its canonicality check compares lengths, not bytes
/// (Bitspark/ontos#45).
#[test]
fn decoding_allocates_only_what_it_keeps_and_its_stack() {
    let slot = size_of::<(Vec<Value>, usize)>();
    for value in values() {
        let bytes = encode(&value);
        let (decoded, counts) = count(|| decode(black_box(&bytes)).unwrap());
        assert!(decoded == value);
        let (buffers, kept) = owned_buffers(&value);
        let open = open_tuples(&value);
        let stack = usize::from(open > 0);
        assert_eq!(
            counts,
            Counts {
                allocs: buffers + stack,
                alloc_bytes: kept + stack * 4 * slot,
                reallocs: usize::from(open > 4),
                deallocs: stack,
            },
            "decoding {value}"
        );
    }
}

/// The per-fact path a consumer reported (Bitspark/ontos#31): clone two atom arguments, put them
/// in a tuple and encode it. What survives is exactly the two atoms' buffers, the tuple's item
/// buffer and the output; nothing is created and freed, or grown, along the way.
#[test]
fn a_canonical_key_allocates_only_what_it_keeps() {
    let subject = Value::atom([0x73; 16]);
    let object = Value::atom([0x6f; 24]);
    let (kept, counts) = count(|| {
        let key = Value::tuple([black_box(&subject).clone(), black_box(&object).clone()]);
        let bytes = encode(&key);
        (key, bytes)
    });
    let (key, bytes) = kept;
    assert_eq!(bytes.len(), 2 + (2 + 16) + (2 + 24));
    assert_eq!(
        counts,
        Counts {
            allocs: 4,
            alloc_bytes: 16 + 24 + 2 * size_of::<Value>() + bytes.len(),
            reallocs: 0,
            deallocs: 0,
        }
    );
    assert!(decode(&bytes).unwrap() == key);
}

/// A tuple that is its parent's last item is entered in place of the parent, so a chain of
/// one-item tuples needs no frame at all: encoding one allocates only its output, and measuring
/// one nothing, however deep it is.
#[test]
fn a_chain_needs_no_work_stack() {
    let value = chain(10_000);
    let (bytes, counts) = count(|| encode(black_box(&value)));
    assert_eq!(
        counts,
        Counts {
            allocs: 1,
            alloc_bytes: 2 * 10_000 + 3,
            reallocs: 0,
            deallocs: 0,
        }
    );
    assert_eq!(bytes.len(), 2 * 10_000 + 3);
    let (measures, counts) = count(|| measure(black_box(&value), UNBOUNDED));
    assert_eq!(counts, Counts::default());
    assert_eq!(measures.unwrap().height, 10_000);
}
