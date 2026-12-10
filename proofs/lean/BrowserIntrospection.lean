/-!
The browser must validate a whole document before executing its chosen query.
A missing directive value may use a default; an invalid supplied value may not.
Field nesting is independent of fragment nesting. Shared fragment bodies are
remembered, but a skipped occurrence must not suppress an included occurrence.
This models `runner/introspection_disabled.rs` and its `document` module,
and `query_parse/fragment_depth.rs` in `crates/engine/query/src`.
-/
namespace BrowserIntrospection
-- A supplied directive value is absent, a Boolean, or an invalid value.
inductive Supplied where
  -- The request contains no entry for the variable.
  | absent
  -- The request contains a Boolean entry.
  | boolean (value : Bool)
  -- Null and values of another type are not Booleans.
  | invalid
-- Only an absent entry may inherit its declaration's default.
def resolve (supplied : Supplied) (fallback : Option Bool) : Option Bool :=
  -- Preserve a supplied Boolean and reject an invalid supplied value.
  match supplied with
  -- The request omitted this variable, so inheritance is allowed.
  | .absent => fallback
  -- This supplied value overrides any declaration default.
  | .boolean value => some value
  -- A supplied invalid value must remain an error.
  | .invalid => none
-- An invalid value never becomes valid through a default.
theorem invalid_never_defaults (fallback : Option Bool) :
    resolve .invalid fallback = none := by
  -- The invalid branch ignores the fallback.
  rfl
-- A supplied Boolean takes precedence over every possible default.
theorem supplied_wins (value : Bool) (fallback : Option Bool) :
    resolve (.boolean value) fallback = some value := by
  -- The supplied branch returns that value unchanged.
  rfl
-- An absent value uses exactly its default, including an absent default.
theorem absent_uses_default (fallback : Option Bool) :
    resolve .absent fallback = fallback := by
  -- Only this branch reads the fallback.
  rfl
-- A small selection tree captures fields, fragments and shared branches.
inductive Plan where
  -- A scalar selection contains no fragment.
  | leaf
  -- Entering a field does not enter a fragment.
  | field (child : Plan)
  -- Entering a spread or inline fragment adds one nesting level.
  | fragment (child : Plan)
  -- Both branches must respect the same depth limit.
  | branches (left right : Plan)
-- The longest fragment chain ignores field edges and keeps the deepest branch.
def depth : Plan → Nat
  -- A scalar contributes no spread or inline fragment.
  | .leaf => 0
  -- A field edge preserves the child's fragment depth.
  | .field child => depth child
  -- A fragment edge adds exactly one level.
  | .fragment child => depth child + 1
  -- Both branches count, even if one reaches an already shared body.
  | .branches left right => max (depth left) (depth right)
-- Adding fields never consumes the fragment budget.
theorem fields_do_not_count (child : Plan) : depth (.field child) = depth child := by
  -- The field case forwards its child's fragment depth.
  rfl
-- Adding a fragment consumes exactly one level.
theorem fragments_count (child : Plan) : depth (.fragment child) = depth child + 1 := by
  -- Named and inline fragments share this recurrence.
  rfl
-- A second, deeper path cannot be hidden by a previously visited path.
theorem deeper_branch_preserved (left right : Plan) :
    depth right ≤ depth (.branches left right) := by
  -- The maximum is at least either branch's depth.
  exact Nat.le_max_right _ _
-- A cache records an expanded fragment and its total expansion count together.
def remember (fragment : Nat) (seen : List Nat) (count : Nat) : List Nat × Nat :=
  -- A cache hit does no work; a miss adds one name and one expansion.
  if fragment ∈ seen then (seen, count) else (fragment :: seen, count + 1)
-- Expanding a fragment twice has the same result as expanding it once.
theorem remember_idempotent (fragment : Nat) (seen : List Nat) (count : Nat) :
    remember fragment (remember fragment seen count).1 (remember fragment seen count).2 =
      remember fragment seen count := by
  -- Either the first visit was already cached or its insertion makes the next one a hit.
  by_cases present : fragment ∈ seen <;> simp [remember, present]
-- Counting expansions never exceeds the number of recorded names.
theorem remembered_count_bounded (fragment : Nat) (seen : List Nat) (count : Nat)
    (bounded : count ≤ seen.length) :
    (remember fragment seen count).2 ≤ (remember fragment seen count).1.length := by
  -- A hit preserves the bound; a miss increments both sides once.
  by_cases present : fragment ∈ seen
  · simpa [remember, present] using bounded
  · simpa [remember, present] using Nat.succ_le_succ bounded
-- A skipped occurrence does not mark the fragment as expanded.
def includeFragment (included : Bool) (fragment : Nat) (seen : List Nat) (count : Nat) :=
  -- Only an included occurrence reaches the expansion cache.
  if included then remember fragment seen count else (seen, count)
-- Skipping a fragment leaves a later included visit exactly as it was.
theorem skipped_does_not_hide (fragment : Nat) (seen : List Nat) (count : Nat) :
    includeFragment true fragment (includeFragment false fragment seen count).1
      (includeFragment false fragment seen count).2 = remember fragment seen count := by
  -- The skipped occurrence changed neither the cache nor its count.
  rfl
-- A scalar field has no arguments and no child selections.
def scalarFieldValid (arguments children : Nat) : Bool := arguments == 0 && children == 0
-- A child selection makes a scalar field invalid regardless of its arguments.
theorem scalar_children_refused (arguments children : Nat) :
    scalarFieldValid arguments (children + 1) = false := by
  -- A positive child count cannot equal zero.
  simp [scalarFieldValid]
-- Operation selection can return only a name the document defines.
def choose (names : List String) (target : String) : Option String :=
  -- An unknown name is refused instead of selecting a different operation.
  if target ∈ names then some target else none
-- An unknown operation is always refused.
theorem unknown_operation_refused (names : List String) (target : String)
    (absent : target ∉ names) : choose names target = none := by
  -- The lookup's refusal branch follows from the absence proof.
  simp [choose, absent]
end BrowserIntrospection
