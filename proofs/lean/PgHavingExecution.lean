-- SQL output labels do not identify aggregates: their complete expressions do.
-- Nulls are removed before COUNT(column), and HAVING precedes the output window.
-- Rust: crates/database/pg-compat/src/handler/having/aggregate.rs accumulate.
-- Rust: crates/database/pg-compat/src/handler/having/plan.rs finish.
-- Joined paths use the same values through crates/database/pg-compat/src/handler/query_join/having.rs.
import Lean.Elab.Tactic.Omega -- Check exact integer order without floating conversion.
namespace PgHavingExecution -- Keep these SQL laws together.
-- An expression identity includes its argument, distinct flag and filter.
structure Identity where
  function : Nat -- COUNT and SUM never share an identity merely because their arguments agree.
  argument : Nat -- A structural expression slot, not an SQL label.
  distinct : Bool -- Different distinctness means a different aggregate.
  filter : Nat -- A structural predicate slot, including the absent filter.
  deriving DecidableEq -- Complete identities can be compared exactly.
-- Different function kinds cannot bind the same expression slot.
theorem different_functions (a b : Identity) (different : a.function ≠ b.function) : a ≠ b := by
  intro same -- Suppose their complete identities were the same.
  exact different (congrArg Identity.function same) -- Equal identities have equal function kinds.
-- A projection keeps the expression separate from its user-visible label.
def lookup (values : List (Identity × Nat)) (wanted : Identity) : Option Nat :=
  (values.find? (fun item => decide (item.1 = wanted))).map Prod.snd -- Bind by expression.
-- Changing labels cannot change a result because lookup never reads labels.
theorem label_independent (values : List (Identity × Nat)) (wanted : Identity)
    (first second : String) : (first, lookup values wanted).2 = (second, lookup values wanted).2 := by
  rfl -- Both result components are the identical expression lookup.
-- A HAVING threshold does not determine the selected aggregates' metadata.
def describe (projectedTypes : List Nat) (_threshold : Option Int) : List Nat := projectedTypes
-- Parse/Describe and Bind/Execute agree on those types for every threshold.
theorem threshold_independent_metadata (types : List Nat) (before after : Option Int) :
    describe types before = describe types after := by
  rfl -- Only SELECT types are returned, before or after the predicate is bound.
-- COUNT(column) counts present values, not null placeholders.
def count (values : List (Option Nat)) : Nat := (values.filterMap id).length
-- Adding a null cannot raise COUNT(column).
theorem null_does_not_count (values : List (Option Nat)) : count (none :: values) = count values := by
  simp [count] -- filterMap removes the absent value before counting.
-- Adding a non-null value raises the ordinary count by exactly one.
theorem present_counts (value : Nat) (values : List (Option Nat)) :
    count (some value :: values) = count values + 1 := by
  simp [count] -- The present value survives exactly once.
-- Distinctness is applied only after absent values have been removed.
def distinctCount (values : List (Option Nat)) : Nat := (values.filterMap id).eraseDups.length
-- Adding a null cannot raise COUNT(DISTINCT expression), either.
theorem null_does_not_count_distinct (values : List (Option Nat)) :
    distinctCount (none :: values) = distinctCount values := by
  simp [distinctCount] -- The absent value reaches neither deduplication nor counting.
-- A repeated non-null value contributes only one distinct result.
theorem repeated_distinct_value : distinctCount [none, some 7, some 7] = 1 := by
  decide -- Exhaust this concrete collision witness without numerical approximation.
-- A whole-valued float and an integer can carry the same exact group key.
inductive NumericKey where
  | integer (value : Int) -- The integer's exact value.
  | wholeFloat (value : Int) -- A float known to represent this integer exactly.
  deriving DecidableEq -- These are the two source representations.
-- Canonical keys discard representation, never numerical value.
def canonical : NumericKey → Int
  | .integer value => value -- Preserve an integer without a floating conversion.
  | .wholeFloat value => value -- Convert only a representable whole float.
-- DISTINCT and GROUP BY cannot split an exact integer from its whole float.
theorem numeric_key_agreement (value : Int) : canonical (.integer value) = canonical (.wholeFloat value) := by
  rfl -- Both carry the same exact integer key.
-- A predicate has an unknown result when SQL null participates in comparison.
inductive Truth where
  | yes | no | unknown -- Unknown is not the same as true or false.
  deriving DecidableEq -- Truth tables can be checked by cases.
-- WHERE and HAVING retain only true, not unknown.
def keeps : Truth → Bool
  | .yes => true -- A true comparison retains the group.
  | _ => false -- False and unknown both discard it.
-- Negating unknown still leaves it unknown.
def negate : Truth → Truth
  | .yes => .no -- Negation reverses a known true result.
  | .no => .yes -- Negation reverses a known false result.
  | .unknown => .unknown -- Missing information is still missing.
-- An unknown comparison cannot pass HAVING even under NOT.
theorem unknown_never_passes : keeps .unknown = false ∧ keeps (negate .unknown) = false := by
  decide -- Both cases follow the explicit SQL truth table.
-- Filter first, then take the client's window.
def window (passes : Nat → Bool) (limit : Nat) (groups : List Nat) : List Nat :=
  (groups.filter passes).take limit -- A rejected group spends no output allowance.
-- A rejected first group never consumes LIMIT.
theorem rejected_prefix (passes : Nat → Bool) (limit group : Nat) (groups : List Nat)
    (rejected : passes group = false) : window passes limit (group :: groups) = window passes limit groups := by
  simp [window, rejected] -- Filtering removes it before pagination sees the list.
-- Adjacent integers above the floating exactness boundary remain distinct.
theorem exact_large_integer : (9007199254740993 : Int) > 9007199254740992 := by
  omega -- Integer comparison preserves the low bit rather than rounding it away.
-- An absent operand produces unknown before negation can affect the answer.
def patternTruth (present negated matched : Bool) : Truth :=
  if !present then .unknown else if negated == matched then .no else .yes
-- Neither form of LIKE keeps a group with a missing operand.
theorem missing_pattern (negated matched : Bool) :
    keeps (patternTruth false negated matched) = false := by
  rfl -- The missing input branch ignores the match result.
-- Expression::evaluate in handler/having/expression.rs prepares the pattern first.
-- None marks an error; unknown is SQL NULL, which is not an error.
def checkedLike (pattern value : Bool) (escape : List Char) (result : Option Truth) : Option Truth :=
  if !pattern then some .unknown -- A missing pattern needs no escape string.
  else if escape.length > 1 then none -- pattern.rs escape_char rejects a second character.
  else if !value then some .unknown -- Missing text never enters the matcher.
  else result -- Only matching can report a dangling escape.
-- A missing pattern bypasses every escape and match error.
theorem absent_pattern (v : Bool) (e : List Char) (r : Option Truth) :
    checkedLike false v e r = some .unknown := rfl -- The first guard decides.
-- With a pattern but no text, precisely the invalid escapes still fail.
theorem absent_text (e : List Char) (r : Option Truth) :
    checkedLike true false e r = (if e.length > 1 then none else some .unknown) := by
  simp [checkedLike] -- The matcher result cannot affect either branch.
-- Parentheses do not start a new page. Offset precedes the limit.
theorem combined_page : (([1, 2, 3] : List Nat).drop 1).take 2 = [2, 3] := by
  rfl -- Skip the first group and retain both remaining groups.
-- An empty page needs no projection, including a fallible one.
theorem zero_page (rows : List Nat) (project : Nat → Option Nat) :
    (rows.take 0).map project = [] := by
  simp -- There is no input to the projection.
-- A SQL-only predicate must see the original rows, not a narrower candidate set.
theorem local_filter (rows : List Nat) (matchesSql : Nat → Bool) :
    (rows.filter (fun _ => true)).filter matchesSql = rows.filter matchesSql := by
  simp -- Keeping every candidate preserves every SQL match.
-- Pagination can only remove rows from the completed groups.
theorem outer_page (rows : List Nat) (skip limit : Nat) :
    ((rows.drop skip).take limit).length ≤ rows.length := by
  simp -- Taking and dropping cannot make a list longer.
  omega -- Compare the remaining lengths as natural numbers.
end PgHavingExecution -- Finish the execution laws.
