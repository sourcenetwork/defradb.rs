import Std

/-!
# SetCrdt: the LWW-element set's per-element winner laws

The story, in plain words. A set field keeps one winning operation for each
element. A winning operation has a priority and an ID. Joining two states keeps,
for each element, the operation with the higher priority, then the higher ID.
Applying an operation changes one element to the join of the old winner and the
operation's winner.

This file proves the algebra of that join and the one-element update:
commutativity, associativity, idempotence, and that another element is left
alone. The temporal story, including add/remove tombstones, delivery order and
a full replacement (one operation that adds every element it names and removes
the visible ones it omits), is `proofs/tla/SetCrdt.tla`; this file does not
model a replacement.

Rust anchors: `crates/building-blocks/crdt/src/field/set.rs`
`SetField::merge`, `SetField::effect`, `SetField::materialize`.
-/

namespace SetCrdt

-- What a state keeps for one element: the winning operation's priority and ID.
structure Key where
  -- The block's height in the document DAG.
  priority : Nat
  -- The operation ID, a digest of priority, parents and operation data.
  id : Nat
  deriving DecidableEq, Repr

-- Key a is at least key b: a higher priority, or the same priority and an ID
-- at least as high.
def ge (a b : Key) : Prop :=
  -- Priority first; ID breaks a tie.
  a.priority > b.priority ∨ (a.priority = b.priority ∧ a.id ≥ b.id)

-- The comparison can always be decided.
instance (a b : Key) : Decidable (ge a b) :=
  -- It is an "or" of decidable natural-number comparisons.
  inferInstanceAs (Decidable (a.priority > b.priority ∨ (a.priority = b.priority ∧ a.id ≥ b.id)))

-- The winner of two operations: the one whose key is at least the other's.
def pick (a b : Key) : Key :=
  -- Keep a when it wins or ties, otherwise b.
  if ge a b then a else b

-- Two keys with the same priority and ID are the same key.
theorem key_ext {a b : Key} (hp : a.priority = b.priority) (hi : a.id = b.id) : a = b := by
  -- Take both records apart and compare the fields.
  cases a; cases b; simp_all

/-- Picking a winner does not depend on which operation is presented first. -/
theorem pick_comm (a b : Key) : pick a b = pick b a := by
  -- Unfold the comparison and inspect both outcomes.
  unfold pick ge
  split <;> split
  -- Both sides say "I win", so their order fields are equal.
  · exact key_ext (by omega) (by omega)
  -- The same operation wins either way.
  · rfl
  · rfl
  -- Two operations cannot both lose to each other.
  · exfalso; omega

/-- Picking a winner does not depend on how three operations are grouped. -/
theorem pick_assoc (a b c : Key) : pick (pick a b) c = pick a (pick b c) := by
  -- Try every order of the three comparisons.
  unfold pick
  by_cases h1 : ge a b <;> by_cases h2 : ge b c <;> by_cases h3 : ge a c <;>
    simp only [h1, h2, h3, if_true, if_false] <;>
    unfold ge at h1 h2 h3 <;>
    -- Each case is the same key, an impossible order, or a full tie.
    first
      | rfl
      | (exfalso; omega)
      | exact key_ext (by omega) (by omega)

/-- Picking an operation against itself leaves it unchanged. -/
theorem pick_idem (a : Key) : pick a a = a := by
  -- A key is at least itself.
  unfold pick ge; simp

-- A set state maps every element to its winning operation key.
abbrev State := Nat → Key

-- Join two states element by element.
def join (left right : State) : State :=
  -- Each element keeps the winner of its two keys.
  fun element => pick (left element) (right element)

/-- Joining two states gives the same state in either order. -/
theorem join_comm (left right : State) : join left right = join right left := by
  -- Compare the function point by point.
  funext element
  exact pick_comm (left element) (right element)

/-- Joining three states gives the same state in either grouping. -/
theorem join_assoc (a b c : State) : join (join a b) c = join a (join b c) := by
  -- Compare the function point by point.
  funext element
  exact pick_assoc (a element) (b element) (c element)

/-- Joining a state with itself changes nothing, as when a block arrives twice. -/
theorem join_idem (state : State) : join state state = state := by
  -- Compare the function point by point.
  funext element
  exact pick_idem (state element)

-- Apply one operation's key to one element.
def apply (state : State) (element : Nat) (op : Key) : State :=
  -- Only the named element changes; every other element keeps its key.
  fun other => if other = element then pick op (state other) else state other

/-- Applying one element's operation leaves every other element's key alone. -/
theorem apply_other (state : State) (element other : Nat) (op : Key)
    (hne : other ≠ element) : apply state element op other = state other := by
  -- The update guard is false for a different element.
  simp [apply, hne]

end SetCrdt
