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

The hash also says which collections were hashed before this one under a name
that starts with its name, its heads: `AuthorContact` is a head of `Author` when
one SDL creates both. An app adds `Author` beside an `AuthorContact` it keeps.
The kept one is not created, so it is no head, and `Author` has the ID it has on
its own (`added_beside_kept_is_alone`). The new collections are hashed first, in
the order they have without the kept ones, because a new one does not wait for a
kept one, whose ID is known from the start.

What must never happen: a kept collection is a head of a new one, which gives
the new one another ID than it has on its own (`kept_head_is_wrong`).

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

-- The heads of collection `c` among the collections hashed before it: those
-- whose name starts with its name.
def headsOf (starts : Nat → Nat → Bool) (c : Nat) (before : List Nat) : List Nat :=
  -- Keep the ones that collide with it.
  before.filter (starts c)

-- What is hashed for collection `c`: its heads and its relations' IDs.
def hashedOf (starts : Nat → Nat → Bool) (relations : Nat → List Nat) (before : List Nat)
    (c : Nat) : Nat × List Nat × List Nat :=
  -- Its name, its heads, its relations.
  (c, headsOf starts c before, relations c)

-- What comes before the next collection once `c` is hashed: a kept one is left out.
def after (isKept : Nat → Bool) (before : List Nat) (c : Nat) : List Nat :=
  -- Only a collection this SDL creates becomes a head.
  if isKept c then before else before ++ [c]

-- What is hashed for each collection of an SDL, in the order they are hashed.
def hashAll (starts : Nat → Nat → Bool) (isKept : Nat → Bool) (relations : Nat → List Nat) :
    List Nat → List Nat → List (Nat × List Nat × List Nat)
  -- Nothing is left.
  | _, [] => []
  -- Hash one, then the rest after it.
  | before, c :: rest =>
    hashedOf starts relations before c ::
      hashAll starts isKept relations (after isKept before c) rest

-- What is hashed for the first collections does not depend on those hashed later.
theorem hash_prefix (starts : Nat → Nat → Bool) (isKept : Nat → Bool)
    (relations : Nat → List Nat) (new rest before : List Nat) :
    (hashAll starts isKept relations before (new ++ rest)).take new.length =
      hashAll starts isKept relations before new := by
  -- One collection at a time, whatever came before.
  induction new generalizing before with
  -- No collection: nothing is taken.
  | nil => simp [hashAll]
  -- One more: it is hashed alike, and so are the others after it.
  | cons c new ih => simp [hashAll, ih]

-- A kept collection leaves no head behind, wherever it is hashed.
theorem kept_is_no_head (isKept : Nat → Bool) (before : List Nat) (c : Nat)
    (h : isKept c = true) : after isKept before c = before := by
  -- That is what leaving it out means.
  simp [after, h]

-- Promise (added_beside_kept_is_alone): the new collections of an SDL, hashed
-- before its kept ones, are hashed with exactly what they are hashed with when
-- the SDL has no kept collection.
theorem added_beside_kept_is_alone (starts : Nat → Nat → Bool) (isKept : Nat → Bool)
    (relations : Nat → List Nat) (new kept : List Nat) :
    (hashAll starts isKept relations [] (new ++ kept)).take new.length =
      hashAll starts isKept relations [] new := by
  -- The new ones are the first ones.
  exact hash_prefix starts isKept relations new kept []

-- Promise (kept_head_is_wrong): a kept collection whose name starts with a new
-- one's, counted as its head, gives the new one another hash than it has alone.
theorem kept_head_is_wrong (starts : Nat → Nat → Bool) (relations : Nat → List Nat)
    (hash : Nat × List Nat × List Nat → Nat) (hinj : ∀ a b, hash a = hash b → a = b)
    (new kept : Nat) (h : starts new kept = true) :
    hash (hashedOf starts relations [kept] new) ≠ hash (hashedOf starts relations [] new) := by
  -- Equal hashes would mean equal heads,
  intro e
  have := hinj _ _ e
  -- but one list of heads has the kept collection and the other is empty.
  simp [hashedOf, headsOf, h] at this

end KeptRelationIdentity
