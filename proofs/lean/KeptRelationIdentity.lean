/-!
# KeptRelationIdentity: a collection added beside a kept one has its own identity

The story, in plain words. A collection's ID is a hash of what it says, and a
relation says the ID of the collection it points to. An app adds `Users` and
`Book`, where a book's owner is a user. `Users` exists already and was patched,
so it keeps the ID its history gave it, while the app's SDL parses to another.
`Book` is new. Its ID must be the hash of what is stored for it: a relation to
the ID `Users` keeps. Then `Book` has the ID it would have if it were added on
its own, after `Users`.

What must never happen: `Book` is hashed with the ID the SDL parses `Users` to
and then stored with the ID `Users` keeps. Its stored ID would no longer be the
hash of its stored definition, so a peer that asks for it by ID finds nothing
(`remapped_after_is_wrong`).

Collections are numbered, and a collection's relations are a list of the numbers
it points to. `hash` is any function no two inputs share a result of.

Rust anchors: `SdlParser::with_kept_collections` in
`crates/engine/query/src/sdl_parse/parser.rs`, `SdlParser::build_collections` in
`crates/engine/query/src/sdl_parse/builder.rs`.
-/

namespace KeptRelationIdentity

-- The ID a relation to collection `c` commits to: the one it keeps, else the one
-- the SDL parses it to.
def target (kept : Nat → Option Nat) (parsed : Nat → Nat) (c : Nat) : Nat :=
  -- A kept ID wins.
  (kept c).getD (parsed c)

-- What is stored for a collection: the IDs its relations name.
def stored (kept : Nat → Option Nat) (parsed : Nat → Nat) (relations : List Nat) : List Nat :=
  -- Each relation by its target's ID.
  relations.map (target kept parsed)

-- The ID a collection gets: the hash of the targets it was parsed with.
def identity (hash : List Nat → Nat) (kept : Nat → Option Nat) (parsed : Nat → Nat)
    (relations : List Nat) : Nat :=
  -- Parsing already knows the kept IDs.
  hash (stored kept parsed relations)

-- Promise (identity_is_hash_of_stored): a collection's ID is the hash of what is
-- stored for it.
theorem identity_is_hash_of_stored (hash : List Nat → Nat) (kept : Nat → Option Nat)
    (parsed : Nat → Nat) (relations : List Nat) :
    identity hash kept parsed relations = hash (stored kept parsed relations) := by
  -- Both use the same targets.
  rfl

-- Promise (same_as_added_alone): when every target is kept, the ID is the one the
-- collection has when it is added on its own, whatever the SDL parses its
-- targets to.
theorem same_as_added_alone (hash : List Nat → Nat) (kept : Nat → Option Nat)
    (beside alone : Nat → Nat) (relations : List Nat)
    (h : ∀ c ∈ relations, (kept c).isSome) :
    identity hash kept beside relations = identity hash kept alone relations := by
  -- The two differ only in what the SDL parses, which no target uses.
  unfold identity stored
  -- So the lists of targets are equal.
  congr 1
  apply List.map_congr_left
  -- Take one relation: its target is kept.
  intro c hc
  obtain ⟨id, hid⟩ := Option.isSome_iff_exists.mp (h c hc)
  -- Both sides are that kept ID.
  simp [target, hid]

-- Promise (remapped_after_is_wrong): hashing with the parsed IDs and storing the
-- kept ones gives an ID that is not the hash of what is stored, as soon as one
-- target keeps another ID than the SDL parses it to.
theorem remapped_after_is_wrong (hash : List Nat → Nat)
    (hinj : ∀ a b, hash a = hash b → a = b) (parsed : Nat → Nat) (c id : Nat)
    (h : id ≠ parsed c) :
    hash [parsed c] ≠ hash (stored (fun _ => some id) parsed [c]) := by
  -- Equal hashes would mean equal targets.
  intro e
  have := hinj _ _ e
  -- But the two targets differ.
  simp [stored, target] at this
  exact h this.symm

end KeptRelationIdentity
