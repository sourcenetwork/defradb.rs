import AggregateExtremum

/-!
A query compares a field against a filter or against the next row's sort key.
A group, joined child, or commit can also carry that key. Two neighboring
large integers must not become a tie just because they share a float spelling.
A relation MAX with no numeric input is null, not zero: it sorts below even
negative numbers, fails numeric range filters, and is unequal to every number.

The model starts at the comparison branches, after values have been decoded
and keys resolved. It uses AggregateExtremum's exact numbers and float grid;
NaN, mixed nonnumeric types, missing keys, and planner arithmetic are outside
this domain. Direct and post-aggregate order use the first non-tied clause.

Rust owners (under `crates/engine/query/src/`):
* `mapper/filter/eval/operators.rs`: `compare`, `values_equal`, `eval_op`;
* `plan/orderby.rs`: `compare_non_null`, `compare_by_condition_static`, `compare_docs_static`;
* `plan/groupby/node.rs`: `compare_field_values`;
* `plan/type_join/type_join_many/compare.rs`: `compare_json_values`;
* `runner/commits/grouping.rs`: `compare_json_values`;
* `runner/commits/nested_filter.rs`: `numeric_order`, `check_filter_op` (inequalities only);
* `runner/query/relation_aggregate.rs`: `order`, `same_value`, `matches_alias_condition`,
  `compute_relation_aggregates` (rendering an empty MAX, then comparing its alias).
-/
namespace QueryNumericComparison
open AggregateExtremum

-- Direct/group/join/commit sorts and commit nested inequalities hand both numbers to the helper.
theorem number_branch_exact (r : Rounding) (a b : Num) (ha : onGrid r a) (hb : onGrid r b) :
    cmpNum r a b = ord a.val b.val :=
  -- The helper already proves exactness for all stored numbers in this domain.
  cmpNum_exact r a b ha hb

-- The scalar filter's order branch uses the helper for Int/Int and on a float tie.
def scalarNumberOrder (r : Rounding) (a b : Num) : Ordering :=
  -- The both-Int branch does not upcast at all.
  if a.isFloat || b.isFloat then
    -- With a Float operand, only a tie in float order needs a closer look.
    match ord (r.round a.val) (r.round b.val) with
    | .eq => cmpNum r a b
    | o => o
  else cmpNum r a b

-- The scalar filter's ordered predicates see the exact order, even when one operand is a Float.
theorem scalar_order_exact (r : Rounding) (a b : Num) (ha : onGrid r a) (hb : onGrid r b) :
    scalarNumberOrder r a b = ord a.val b.val := by
  -- First show that both paths deliver the same answer as the helper.
  suffices h : scalarNumberOrder r a b = cmpNum r a b by
    exact h.trans (cmpNum_exact r a b ha hb)
  -- See which operand, if any, was stored as Float; it was already on the grid.
  cases hfa : a.isFloat <;> cases hfb : b.isFloat
  · simp [scalarNumberOrder, hfa, hfb]
  · simp only [scalarNumberOrder, cmpNum, hfa, hfb, Bool.false_or, if_true, hb hfb]
    -- The helper settles that same tie when comparing an Int to a Float.
    unfold intFloat
    cases ord (r.round a.val) b.val <;> rfl
  · simp only [scalarNumberOrder, cmpNum, hfa, hfb, Bool.true_or, if_true, ha hfa]
    -- Reverse the helper's rounded comparison because the Float is on the left.
    rw [← ord_swap a.val (r.round b.val)]
    unfold intFloat
    cases ord (r.round b.val) a.val <;> rfl
  · simp only [scalarNumberOrder, cmpNum, hfa, hfb, Bool.true_or, if_true, ha hfa, hb hfb]
    -- Two Floats are already being compared on the grid.
    cases ord a.val b.val <;> rfl

-- Scalar numeric equality (including membership) compares numbers, not their spellings.
-- The signed-Int shortcut of `values_equal` is already the same exact equality test.
theorem scalar_equality_exact (r : Rounding) (a b : Num) (ha : onGrid r a) (hb : onGrid r b) :
    (cmpNum r a b = .eq) ↔ a.val = b.val := by
  -- The exact order is equal precisely when neither number is smaller.
  rw [cmpNum_exact r a b ha hb]
  unfold ord
  split <;> rename_i h
  · simp; omega
  · split <;> rename_i h'
    · simp; omega
    · simp; omega

-- The alias holds either a number or a present JSON null; a missing key is different.
def aliasOrder (r : Rounding) : Option Num → Option Num → Ordering
  -- Compare null with null, then null with number in both directions.
  | none, none => .eq
  | none, some _ => .lt
  | some _, none => .gt
  -- For two numbers use the already-proven number comparator.
  | some a, some b => cmpNum r a b

-- Null against a numeric bound has no order for range predicates.
def aliasRangeOrder (r : Rounding) (a b : Option Num) : Option Ordering :=
  match a, b with
  | none, some _ => none
  | _, _ => some (aliasOrder r a b)

-- Alias `_eq` follows the numeric branch or compares null as JSON, not as a number.
def aliasEqual (r : Rounding) : Option Num → Option Num → Prop
  -- Two numbers with the same value are equal even with different representations.
  | some a, some b => cmpNum r a b = .eq
  -- Null equals itself only.
  | none, none => True
  | _, _ => False

-- Numeric alias sort, range and equality filters all use the exact number value.
theorem numeric_alias_exact (r : Rounding) (a b : Num) (ha : onGrid r a) (hb : onGrid r b) :
    aliasOrder r (some a) (some b) = ord a.val b.val ∧
      aliasRangeOrder r (some a) (some b) = some (ord a.val b.val) ∧
      (aliasEqual r (some a) (some b) ↔ a.val = b.val) := by
  -- Reuse the exact order and equality results for the number branches.
  have h := cmpNum_exact r a b ha hb
  exact ⟨h, congrArg some h, scalar_equality_exact r a b ha hb⟩

-- An empty MAX sorts before any number, matches no numeric range filter,
-- and matches `_eq` against null, never against a number.
theorem empty_max_alias (r : Rounding) (vs : List Value) (h : nums vs = []) (n : Num) :
    let m := extremum r .max vs
    aliasOrder r m (some n) = .lt ∧ aliasOrder r (some n) m = .gt ∧
      aliasOrder r m none = .eq ∧ aliasRangeOrder r m (some n) = none ∧
      ¬ aliasEqual r m (some n) ∧ aliasEqual r m none := by
  -- The old MAX proof supplies the empty accumulator, which the renderer makes null.
  dsimp only
  rw [extremum_none r .max vs h]
  simp [aliasOrder, aliasRangeOrder, aliasEqual]

-- Apply order clauses from left to right, after each clause has applied ASC or DESC.
def firstOrder : List Ordering → Ordering
  -- All clauses tied (or there were no clauses).
  | [] => .eq
  -- Only a tied clause can pass the decision to the next one.
  | .eq :: rest => firstOrder rest
  | o :: _ => o

-- A sort uses the first difference; preceding ties and later clauses cannot hide it.
theorem first_difference (prior rest : List Ordering) (o : Ordering)
    (ties : ∀ p ∈ prior, p = .eq) (different : o ≠ .eq) :
    firstOrder (prior ++ o :: rest) = o := by
  -- Skip the tied prefix one clause at a time.
  induction prior with
  | nil => cases o <;> simp_all [firstOrder]
  | cons p ps ih =>
    have hp : p = .eq := ties p (by simp)
    have hps : ∀ q ∈ ps, q = .eq := fun q hq => ties q (by simp [hq])
    subst p
    exact ih hps

-- Promise: distinct neighboring Ints remain distinct to a filter and to an alias sort.
theorem adjacent_ints (r : Rounding) (i : Int) :
    scalarNumberOrder r ⟨i + 1, false⟩ ⟨i, false⟩ = .gt ∧
      aliasOrder r (some ⟨i, false⟩) (some ⟨i + 1, false⟩) = .lt := by
  -- Both numbers are Ints; strict order does not depend on the float grid.
  have hlt : i < i + 1 := by omega
  have hnot : ¬ i + 1 < i := by omega
  simp [scalarNumberOrder, aliasOrder, cmpNum, ord, hlt, hnot]

end QueryNumericComparison
