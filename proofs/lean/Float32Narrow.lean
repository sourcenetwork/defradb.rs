/-
# Float32Narrow — a Float32 field stores the float32 value it was given

The story. A caller hands a document a `float64` number for a field declared
`Float32`. The document does not keep the wide number: `Document::set` narrows
it to `float32` first, and only then stores it, and the document ID is computed
over that stored, already-narrowed value. `Document::load` narrows again on the
way out, so a read can never hand back precision the field cannot hold. The
consequence is the one that matters for identity: `0.1` and the `float64`
widening of the same `float32` narrow to the same stored value, so they are one
document and one document ID, not two. Had the ID been computed over the raw,
un-narrowed number, a single stored value would have split into several
documents.

The ID itself is not modelled: it enters every theorem as an arbitrary function
`id : Wide → Nat` from a value to an ID. `docId id n` is what Rust computes, the
ID over the stored value; `rawId id n` is what Rust does not compute, the ID
over the raw value. Since `id` is any function at all, the results below hold
however a real document ID is derived from the value it identifies.

This file models narrowing with a single bit. A "wide" number is a natural
number, and narrowing it drops its low bit — that one dropped bit stands in for
every mantissa bit `float32` cannot keep. No floating-point library is needed:
two wide numbers that narrow to the same value are, by construction, the same
stored value, which is exactly what the ID has to agree on.

Rust anchors: `crates/building-blocks/document/src/document.rs` `Document::set`
and `Document::load` (both narrow); `crates/building-blocks/document/src/encoding.rs`
`retype_float32` (the narrowing itself, `value as f32`).
-/

-- Everything below lives in this namespace, so the names stay short and nothing
-- leaks out to other files.
namespace Float32Narrow

-- A wide number: the `float64` the caller passes in. It is a natural number
-- because the proof only needs the low bit to stand for "precision beyond
-- `float32`", and naturals keep the arithmetic checkable by `omega`.
abbrev Wide := Nat

-- Narrowing: drop the low bit. This is our stand-in for `retype_float32`'s
-- `value as f32` — the value that survives is the one the field can hold.
def narrow (n : Wide) : Wide := n - n % 2

-- What `Document::set` keeps: the value is narrowed on the way in, so what is
-- stored is already a `float32`-precision number.
def store (n : Wide) : Wide := narrow n

-- What `Document::load` gives back: it narrows again on the way out, so a read
-- never reintroduces precision the field cannot hold.
def load (n : Wide) : Wide := narrow n

-- What the document ID is computed over: the *stored* value, whatever function
-- turns a value into an ID. This is why a wide number and its narrow form share
-- one ID.
def docId (id : Wide → Nat) (n : Wide) : Nat := id (store n)

-- What an ID over the raw, un-narrowed value would be computed over: the value
-- the caller passed in. This is what Rust must never do.
def rawId (id : Wide → Nat) (n : Wide) : Nat := id n

/-- The arithmetic fact the two idempotence proofs rest on, stated over plain
naturals: dropping the low bit twice is the same as dropping it once, because
the second pass finds no low bit left to drop. It is written on bare `Nat`
rather than on `Wide` because that is the form the arithmetic tactic `omega`
can read. -/
theorem narrow_even_nat (n : Nat) : n - n % 2 - (n - n % 2) % 2 = n - n % 2 := by
  -- Hand the whole goal to `omega`, which decides linear arithmetic over `Nat`
  -- including remainders by the constant `2`.
  omega

/-- GREEN: narrowing twice changes nothing — the second pass has no low bit left
to drop, so narrowing is idempotent. -/
theorem narrow_idem (n : Wide) : narrow (narrow n) = narrow n := by
  -- Unfold `narrow`; the goal becomes the plain-natural arithmetic fact above.
  unfold narrow
  -- Which the helper lemma states verbatim.
  exact narrow_even_nat n

/-- GREEN: reading back a stored value returns exactly what was stored — load
narrows again, but the stored value had nothing left to narrow. -/
theorem load_after_store (n : Wide) : load (store n) = store n := by
  -- Unfold the three definitions until both sides are "drop the low bit twice"
  -- against "drop it once".
  unfold load store narrow
  -- Which is the helper lemma again.
  exact narrow_even_nat n

/-- GREEN: a reader that recomputes the ID from the value it loads back gets the
stored document's own ID, for every way of computing an ID. -/
theorem id_survives_reload (id : Wide → Nat) (n : Wide) :
    docId id n = id (load (store n)) := by
  -- The stored document's ID is the ID over the stored value.
  unfold docId
  -- And loading that stored value back gives the stored value itself.
  rw [load_after_store]

/-- GREEN: two values that narrow to the same stored value get the same document
ID, for every way of computing an ID, so a `float64` and its `float32` form are
one document, not two. -/
theorem same_narrow_same_id (id : Wide → Nat) (a b : Wide) (h : narrow a = narrow b) :
    docId id a = docId id b := by
  -- The ID is computed over the stored value, and storing is narrowing, so both
  -- sides are the ID applied to one of the two narrowed values.
  unfold docId store
  -- Which the hypothesis makes the same narrowed value.
  rw [h]

/-- GREEN: the same fact element by element. For a `[Float32]` field, if two
lists narrow to the same list of stored values then both inputs describe one
document, so both carry one document ID, for every way of computing an ID. -/
theorem list_same_narrow_same_id (id : Wide → Nat) (xs ys : List Wide)
    (h : List.map narrow xs = List.map narrow ys) :
    List.map (docId id) xs = List.map (docId id) ys := by
  -- Applying the ID to both narrowed lists keeps them equal.
  have same := congrArg (List.map id) h
  -- Storing *is* narrowing, so the two ID lists are that same map composed with
  -- narrowing, and the goal is `same`.
  simpa only [docId, store, List.map_map] using same

/-- RED: an ID computed over the raw, un-narrowed value would not match the ID a
reader recomputes from the value it loads back, so a document would be stored
under one ID and looked for under another. The identity ID and the value `1`
show it. -/
theorem raw_id_breaks_reload :
    ∃ (id : Wide → Nat) (n : Wide), rawId id n ≠ id (load (store n)) := by
  -- Witnesses: the identity as the ID, and `1`, whose low bit narrowing drops.
  refine ⟨fun n => n, 1, ?_⟩
  -- The raw ID keeps `1`, while the reader recomputes over the stored `0`.
  decide

-- Close the namespace.
end Float32Narrow

-- Axiom audit: each line reports the axioms the theorem rests on. Only Lean's
-- own built-in axioms (`propext`, `Quot.sound`, or none at all) may appear. The
-- placeholder axiom Lean inserts for an unfinished proof must never show up
-- here: its presence would mean the proof was assumed rather than made.
#print axioms Float32Narrow.narrow_even_nat
#print axioms Float32Narrow.narrow_idem
#print axioms Float32Narrow.load_after_store
#print axioms Float32Narrow.id_survives_reload
#print axioms Float32Narrow.same_narrow_same_id
#print axioms Float32Narrow.list_same_narrow_same_id
#print axioms Float32Narrow.raw_id_breaks_reload
