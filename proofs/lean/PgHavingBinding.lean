-- The legacy grouped GraphQL adapter puts aggregates on the result list and asks HAVING to
-- compare one of them. The grouped row has one slot per function kind, so the
-- bridge must refuse a missing or ambiguous slot or a different argument.
-- Then it must keep the AND/OR tree that the SQL parser gave it.
-- This model covers that single-key adapter only; PgHavingExecution covers
-- the expression-slot executor used by SQL HAVING queries.
-- Rust: crates/database/pg-compat/src/bridge/aggregate.rs
-- parse_having_aggregate and translate_having, and
-- crates/database/pg-compat/src/handler/query_aggregate.rs evaluate_having.
-- We start with supported functions and argument shapes; SQL text parsing,
-- syntax rejection, and numeric evaluation of comparison leaves are separate.

namespace PgHavingBinding

-- These are the five keys that a grouped row can return.
inductive Kind where
  | count | sum | avg | min | max
  deriving DecidableEq

-- A column name is not the same as the wildcard of COUNT(*).
inductive Argument where
  | column (name : String)
  | countStar
  deriving DecidableEq

-- Binding uses the function and the argument, not its result alias.
structure Identity where
  kind : Kind
  arg : Argument

-- The parser may wrap either a function call or its argument in parentheses.
inductive Wrapped (α : Type) where
  | plain (value : α)
  | nested (inner : Wrapped α)

-- Read through any number of redundant wrappers around a name or call.
def peel : Wrapped α → α
  | .plain value => value
  | .nested inner => peel inner

-- Strip syntax wrappers from the function and its argument to get the identity.
def identity (call : Wrapped (Kind × Wrapped Argument)) : Identity :=
  let (kind, arg) := peel call
  ⟨kind, peel arg⟩

-- Parenthesizing a call and its argument does not change the key it asks for.
theorem parentheses_preserve_identity (kind : Kind) (arg : Wrapped Argument) :
    identity (.nested (.plain (kind, .nested arg))) = identity (.plain (kind, arg)) := by
  -- Both extra wrappers peel off by definition.
  rfl

-- Keep all projections with this function kind in the order we saw them.
def byKind (projection : List Identity) (kind : Kind) : List Identity :=
  projection.filter (fun entry => decide (entry.kind = kind))

-- The bridge needs one hit by function kind, and that hit must use the same argument.
def binds (projection : List Identity) (wanted : Identity) : Bool :=
  match byKind projection wanted.kind with
  | [only] => decide (only.arg = wanted.arg)
  | _ => false

-- Binding succeeds exactly when the requested kind's entire list of arguments
-- contains a single occurrence of the requested argument. A duplicate still
-- counts twice, even if both occurrences name the same column.
theorem binds_iff_unique_argument (projection : List Identity) (wanted : Identity) :
    binds projection wanted = true ↔
      (byKind projection wanted.kind).map Identity.arg = [wanted.arg] := by
  -- Split on how many projected entries share the requested kind.
  unfold binds
  cases byKind projection wanted.kind with
  | nil => simp
  | cons first rest =>
      cases rest with
      -- With one entry, both tests ask for equality of the two arguments.
      | nil => simp
      -- With at least two entries, neither side accepts.
      | cons second tail => simp

-- A projection of a different kind does not compete for this slot.
theorem unrelated_projection_does_not_change_binding
    (entry wanted : Identity) (projection : List Identity) (different : entry.kind ≠ wanted.kind) :
    binds (entry :: projection) wanted = binds projection wanted := by
  -- Filtering drops the unrelated entry before binding sees the list.
  simp [binds, byKind, different]

-- COUNT(column) cannot stand in for COUNT(*), even as the only COUNT.
theorem column_count_does_not_bind_star (column : String) :
    binds [⟨.count, .column column⟩] ⟨.count, .countStar⟩ = false := by
  -- The kind matches, but the argument constructors are different.
  simp [binds, byKind]

-- In the parsed SQL, leaves identify already supported comparisons.
-- A nested wrapper tells us that the parser saw parentheses around a subtree.
inductive Parsed where
  | compare (leaf : Nat)
  | both (left right : Parsed)
  | either (left right : Parsed)
  | nested (inner : Parsed)

-- The execution tree keeps both Boolean operators but needs no wrapper.
inductive Predicate where
  | compare (leaf : Nat)
  | both (left right : Predicate)
  | either (left right : Predicate)

-- Translate by walking the parsed tree without reordering its branches.
def translate : Parsed → Predicate
  | .compare leaf => .compare leaf
  | .both left right => .both (translate left) (translate right)
  | .either left right => .either (translate left) (translate right)
  | .nested inner => translate inner

-- The meaning of the parsed tree for one group whose comparisons are already known.
def meaning (passes : Nat → Bool) : Parsed → Bool
  | .compare leaf => passes leaf
  | .both left right => meaning passes left && meaning passes right
  | .either left right => meaning passes left || meaning passes right
  | .nested inner => meaning passes inner

-- The handler evaluates a binary node using the translated children.
def evaluate (passes : Nat → Bool) : Predicate → Bool
  | .compare leaf => passes leaf
  | .both left right => evaluate passes left && evaluate passes right
  | .either left right => evaluate passes left || evaluate passes right

-- Every translated tree keeps exactly the groups that its original parsed tree keeps.
theorem translation_preserves_truth (passes : Nat → Bool) (parsed : Parsed) :
    evaluate passes (translate parsed) = meaning passes parsed := by
  -- Follow the tree: each branch agrees by the result for its children.
  induction parsed <;> simp_all [translate, evaluate, meaning]

-- For A OR B AND C, the SQL parser places both B and C below the OR.
theorem and_before_or (passes : Nat → Bool) :
    evaluate passes (translate (.either (.compare 0) (.both (.compare 1) (.compare 2)))) =
      (passes 0 || (passes 1 && passes 2)) := by
  -- The handler follows that shape directly.
  rfl

-- For (A OR B) AND C, removing the parentheses node must not move the OR.
theorem parentheses_override_precedence (passes : Nat → Bool) :
    evaluate passes (translate (.both (.nested (.either (.compare 0) (.compare 1))) (.compare 2))) =
      ((passes 0 || passes 1) && passes 2) := by
  -- Only the wrapper goes away: the AND still combines the OR with C.
  rfl

end PgHavingBinding

-- Show which foundations the proof checker used for the main guarantees.
#print axioms PgHavingBinding.parentheses_preserve_identity
#print axioms PgHavingBinding.binds_iff_unique_argument
#print axioms PgHavingBinding.translation_preserves_truth
