/-!
# GeneralJoin: arbitrary equality joins keep every parent and only matching children

The story, in plain words. A query can join one collection to another by
fields that are not declared relations:

    Book {
      title
      authors: _join(collection: "Author", on: {authorKey: "key"}) { name }
    }

Who acts: the query planner, which names one or more parent fields and one or
more target fields; then the join node, which indexes target documents by the
target fields and attaches the matching target documents to each parent.

What can happen: a parent has a key, a target has a key, and the join compares
the whole key. A key component may be null (a field that is unset). Each
parent's matches are then paged by the selection's `offset` and `limit`.

What must never happen: a parent disappears, the parent order changes, a
target document whose key differs is attached, a key with a null component
matches anything (two nulls included), or one parent's page skips more than
`offset` of its own matches.

Not modelled: the node buckets targets by `serde_json::to_string` of the key
values; the model compares the value lists themselves, which assumes that
encoding gives distinct strings for distinct value lists.

Rust anchors: `GeneralJoinNode::build_cache` and `GeneralJoinNode::attach_children`
in `crates/engine/query/src/plan/general_join/node.rs`; `Planner::apply_general_join`
in `crates/engine/query/src/planner/joins/general_join.rs`.
-/

namespace GeneralJoin

-- A join key is the ordered list of field values named by `on`; `none` is a
-- null field.
abbrev Key := List (Option Nat)

-- A parent document has an identity and the key its local fields produce.
structure Parent where
  -- The parent's document identity, kept so the result order is observable.
  id : Nat
  -- The values of every parent-side join field.
  key : Key
  deriving DecidableEq

-- A target document has an identity and the key its target fields produce.
structure Child where
  -- The target's document identity.
  id : Nat
  -- The values of every target-side join field.
  key : Key
  deriving DecidableEq

-- A key takes part in matching only when no component is null.
def complete (key : Key) : Bool :=
  -- every component must hold a value
  key.all Option.isSome

-- Two documents match exactly when both keys are complete and equal.
def keyMatches (parent : Parent) (child : Child) : Bool :=
  -- A null component on either side never matches; otherwise the whole lists
  -- must be equal.
  complete parent.key && complete child.key && parent.key == child.key

-- The target documents attached to one parent, in target scan order.
def childrenOf (children : List Child) (parent : Parent) : List Child :=
  -- Keep only the target documents whose complete key equals the parent's.
  children.filter (keyMatches parent)

-- One result row: the parent identity and its matching target documents.
abbrev Row := Nat × List Child

-- One parent's page of matches: skip `offset` of its own matches, keep `limit`.
def page (offset limit : Nat) (found : List Child) : List Child :=
  -- the page is applied once, to this parent's matches only
  (found.drop offset).take limit

-- Run the join over every parent, preserving parent order, and page each
-- parent's matches.
def joinRows (offset limit : Nat) (parents : List Parent) (children : List Child) :
    List Row :=
  -- Each parent becomes exactly one row, even when it has no matches.
  parents.map fun parent => (parent.id, page offset limit (childrenOf children parent))

-- The join returns one row per parent, so no parent is dropped or duplicated.
theorem every_parent_survives (offset limit : Nat) (parents : List Parent)
    (children : List Child) :
    (joinRows offset limit parents children).length = parents.length := by
  -- `map` has the same length as its input.
  simp [joinRows]

-- Every target document attached to a parent has that parent's complete key.
theorem only_matching_children (parent : Parent) (children : List Child) (child : Child)
    (present : child ∈ childrenOf children parent) : keyMatches parent child = true := by
  -- Membership in `filter` carries the predicate that kept the element.
  exact (List.mem_filter.mp present).2

-- A target with a different key is not attached.
theorem mismatched_child_is_absent :
    childrenOf [⟨1, [some 2]⟩] ⟨10, [some 1]⟩ = [] := by
  -- The keys differ, so the filter keeps nothing.
  decide

-- A parent whose key has a null component matches nothing, not even a target
-- whose key is null in the same place.
theorem null_key_matches_nothing (parent : Parent) (child : Child)
    (hasNull : none ∈ parent.key) : keyMatches parent child = false := by
  -- the parent's key is not complete, so the conjunction is false
  have incomplete : complete parent.key = false := by
    -- some component is `none`, so `all isSome` fails
    simp only [complete, List.all_eq_false]
    exact ⟨none, hasNull, by simp⟩
  simp [keyMatches, incomplete]

-- Two null keys do not match each other.
theorem nulls_do_not_match : keyMatches ⟨1, [none]⟩ ⟨2, [none]⟩ = false := by
  -- both keys are incomplete
  decide

-- Each parent's row is exactly its own matches with the page applied once.
theorem row_is_paged_once (offset limit : Nat) (parents : List Parent)
    (children : List Child) (row : Row)
    (present : row ∈ joinRows offset limit parents children) :
    ∃ parent ∈ parents,
      row = (parent.id, ((childrenOf children parent).drop offset).take limit) := by
  -- a row of `map` comes from one parent, built with `page`
  simp only [joinRows, List.mem_map, page] at present
  obtain ⟨parent, held, built⟩ := present
  exact ⟨parent, held, built.symm⟩

-- Paging a parent's matches twice skips its offset twice: with one parent of
-- three matches, offset 1 and limit 1 keep the second match, but a second
-- pass of the same page keeps the third. This is the fault the single page
-- in `joinRows` avoids.
theorem paging_twice_differs :
    page 1 1 (page 1 1 [⟨1, [some 0]⟩, ⟨2, [some 0]⟩, ⟨3, [some 0]⟩]) ≠
      page 1 1 [⟨1, [some 0]⟩, ⟨2, [some 0]⟩, ⟨3, [some 0]⟩] := by
  -- the single page holds child 2; the double page is empty
  decide

end GeneralJoin
