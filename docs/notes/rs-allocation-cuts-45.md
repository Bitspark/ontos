# Rust allocation cuts on shallow walks (Bitspark/ontos#45)

Status: on main since v0.18.0, not yet released. These figures go into the
next release notes, and logos must be told them before that release, because logos pins exact
allocation controls (logos#4056 retuned them against v0.17's figures).

Only `bitspark-ontos-core` and `bitspark-ontos-codec` change, and only in what they allocate.
The `ontos-codec-v1` bytes, equality, the `Hash` write sequence, `measure`'s results and stack
safety are unchanged. No vector, spec or other face is touched.

## What changed

- **Walks keep their open tuples in place.** `Clone`, `PartialEq` and `Hash` in core, and the one
  pre-order walk that `encode`, its length and `measure` share in the codec, read a tuple's items
  with a `slice::Iter` and keep the iterators of the tuples still open in a small LIFO. Its first
  four slots (`INLINE_FRAMES`) are an array on the native stack; only a fifth open tuple moves
  the walk onto a heap `Vec`, allocated once. The slots hold `Default` values while free, so
  there is no `unsafe` and no `Option`. A value nested up to five tuples deep needs no heap work
  stack.
- **No pre-scan.** `Value::is_shallow` and the codec's inline copy of it are gone, so each trait
  has one code path, a wide tuple that isn't shallow is read once, and `deep == shallow` no
  longer allocates (equality is symmetric in cost).
- **A last item is entered in place of its parent.** `PartialEq`, `Hash` and the codec walk keep
  a frame only for a tuple that still has items to visit, so a chain of one-item tuples needs no
  frame however deep it is. They therefore never hold more entries than the stack of values
  still to visit that they replace. `Clone` can't do this, because it finishes each parent's item
  vector after its last child; it was already O(depth) before.
- **`encode` sizes its output once.** It adds up the exact length in a first walk (`uvarint_len`
  per head), which allocates nothing for a value within the in-place frames, then writes into
  `Vec::with_capacity(exact)`. No realloc.
- **`measure` uses the same walk**, so it allocates nothing for an atom, an atom-only tuple or
  anything else within the in-place frames, unless a bound is exceeded (the error lists the
  measures).
- **`Drop`** pushes only a nested tuple's tuple items onto its stack and drops atoms where it
  meets them. Its stack, the tuple's own item vector, can then grow, and allocate, only when a
  tuple holds a tuple that holds tuples.
- **Tests.** The counting allocator is shared: `core/rs/tests/support/counting_alloc.rs`,
  included by both crates' `tests/allocations.rs` through `#[path]`. It counts allocs, bytes,
  reallocs and frees, and the tests pin reallocs at 0. The derive-mirror corpus now includes
  values nested past the in-place frames, and a codec unit test compares `encode`, its exact
  capacity and `measure` with recursive references on such values. Mutating the heap spill (FIFO
  instead of LIFO) or the in-place descent fails both.

Why an in-place array and not only "the current frame as a local": with one local frame, a tuple
of pairs or a key with one composite argument still allocates the heap stack on its first
descent. #36 turned down an inline stack because it needed `MaybeUninit` or `Option` slots and a
second copy in the codec. `Default` slots avoid the first. The second remains: the codec has its
own 30-line `Frames`, because a shared helper would have to be public API on the frozen core.

## Figures

Allocator calls (alloc + realloc), bytes requested (alloc sizes plus realloc new sizes, as #36
counted them) and frees, x86_64, `size_of::<Value>()` = 32, before = main at 8ee46e7 (v0.18.0),
after = this branch. Debug and release builds give the same numbers.

### logos's canonical key

Clone two atoms of 16 and 24 bytes, put them in a tuple, encode it (the case #31 reported):

|            | calls             | bytes | frees |
|------------|-------------------|-------|-------|
| v0.16      | 13                | 580 B | 5     |
| v0.17-0.18 | 7 (4 + 3 realloc) | 252 B | 0     |
| after #45  | 4 (no realloc)    | 150 B | 0     |

The 4 are exactly what is kept: the two atom buffers (16 + 24 B), the tuple's item buffer
(2 × 32 B) and the output (46 B, allocated once at its exact length).

### Per operation, before → after (calls / bytes; frees where they change)

| value                              | clone            | `==`        | hash        | encode          | measure     | drop |
|------------------------------------|------------------|-------------|-------------|-----------------|-------------|------|
| atom (16 B)                        | 1/16 → same      | 0 → 0       | 0 → 0       | 2/26 → 1/18     | 1/16 → 0    | 0 → 0 |
| tuple of 2 atoms (16, 16)          | 3/96 → same      | 0 → 0       | 0 → 0       | 3/68 → 1/38     | 2/80 → 0    | 0 → 0 |
| tuple of 8 atoms                   | 8/536 → same     | 0 → 0       | 0 → 0       | 7/1016 → 1/298  | 2/144 → 0   | 0 → 0 |
| tuple of 2 pairs of atoms          | 11/544 → 7/208   | 2/80 → 0    | 2/40 → 0    | 5/96 → 1/30     | 2/80 → 0    | 1/128 → 0 |
| key (atom, (atom, atom))           | 8/368 → 5/160    | 2/80 → 0    | 2/40 → 0    | 6/188 → 1/42    | 2/80 → 0    | 1/128 → 0 |
| ((a, (a, a)), a)                   | 11/532 → 7/196   | 2/80 → 0    | 2/40 → 0    | 5/96 → 1/18     | 2/80 → 0    | 1/128 → 0 |
| chain of 5 one-item tuples         | 10/497 → 6/161   | 1/16 → 0    | 1/8 → 0     | 3/32 → 1/13     | 1/16 → 0    | 0 → 0 |
| chain of 20                        | 27/1745 → 24/1761 | 1/16 → 0   | 1/8 → 0     | 5/128 → 1/43    | 1/16 → 0    | 0 → 0 |
| comb of 6 (`(next, atom)` per level) | 18/983 → 14/551 | 3/208 → 1/128 | 3/104 → 1/64 | 7/224 → 3/225 | 2/80 → 1/96 | 0 → 0 |
| comb of 20                         | 48/3429 → 44/2421 | 5/976 → 3/896 | 5/488 → 3/448 | 10/736 → 7/1447 | 2/80 → 3/672 | 0 → 0 |

Clone's figures include the clone's own buffers, which are the same before and after; for every
value up to five tuples deep, clone now allocates exactly those and nothing else. Comparing in
either direction (`shallow == deep` and `deep == shallow`) allocates nothing; before, `deep ==
shallow` allocated 1 call / 16 B.

**Past the in-place frames** (the combs) each walk allocates one heap stack, which grows as a
`Vec` does (from four frames) when the walk goes deeper still. `encode` makes two walks (length,
then bytes) plus its output, so 3 allocations and 2 frees. Calls are fewer than before everywhere except `measure` on a comb (2 → 3), and bytes can
be higher, because a frame (an iterator, 16-32 B) is larger than the reference the old stack
held, and the old `measure` happened to visit a comb's atom sibling first and keep its stack at
two entries. Which order keeps the smaller stack depends on the shape: for `(atom, next)` per
level, the old `measure` held every atom and the new walk holds nothing. Both are O(depth) at
worst, and stack safety is unchanged: 10^6-deep values still go through `Clone`, `==` (equal,
and differing only at the bottom), `Hash`, `Drop`, `Display`, `Debug`, `encode` and `measure`
on the default test-thread stack.

### Decoding

`decode` used to allocate, and free, a small buffer for every length and arity it read: its
canonicality check re-encoded the value and compared the bytes. It now compares lengths. A
uvarint's bytes are its value's base-128 digits with fixed continuation bits, so the value and
the length together determine them, and the read is the shortest form exactly when its length
is `uvarint_len` of its value. A unit test checks that the two checks agree on every input of up
to two bytes and on about 47,000 longer ones. Decoding now allocates exactly the buffers the
value keeps, plus, for a non-empty tuple, one stack of the tuples still open, which it frees
before it returns. Before → after (calls / bytes, frees):

| value                     | decode                    |
|---------------------------|---------------------------|
| atom (16 B)               | 2/24, 1 free → 1/16, 0    |
| tuple of 2 atoms (16, 16) | 7/248, 4 → 4/224, 1       |
| logos's key (16, 24)      | 7/256, 4 → 4/232, 1       |
| tuple of 8 atoms (8 B)    | 19/520, 10 → 10/448, 1    |
| key (atom, (atom, atom))  | 11/328, 6 → 6/288, 1      |

## Not done

- `Debug` and `Display` still allocate their work stacks. They are diagnostic, not on a hot
  path, and #45 doesn't list them.
- The decoder's stack of open tuples is still a heap `Vec`, allocated once per non-empty tuple
  decoded. Keeping it in place as the walks do would save one more allocation per decode.
