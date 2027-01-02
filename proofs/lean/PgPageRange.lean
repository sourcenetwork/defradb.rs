/-!
A PostgreSQL client requests a page of one table or a join.
An oversized offset must not restart the page or reach another parser.
Only an omitted or null bound may leave that side of the page open.

Rust: crates/database/pg-compat/src/bridge/mod.rs
`page_number`
-/
namespace PgPageRange -- A PostgreSQL client requests a page of one table or a join.

inductive Outcome where -- Distinguish an open window from a concrete bound or a refusal.
  | openEnd -- The caller supplied no bound.
  | size (value : Nat) -- Keep this exact number, including zero.
  | overflow -- A numeric range error stops the request.

def maximum := 9223372036854775807 -- PostgreSQL interprets row counts as signed bigint values.

def bind : Option Nat → Outcome -- Bind an uncast, nonnegative SQL window operand.
  | none => .openEnd -- An absent clause and SQL NULL are both omitted.
  | some n => if n ≤ maximum then .size n else .overflow -- Never substitute the default for overflow.

-- Every accepted number is passed through unchanged, including the inclusive upper boundary.
theorem exactSize (n : Nat) (fits : n ≤ maximum) : bind (some n) = .size n := by -- Pick any in-range integer.
  simp [bind, fits] -- The numeric branch retains the caller's full count.

-- An oversized value must be refused, never treated as zero or as an open end.
theorem refuse (n : Nat) (big : maximum < n) : bind (some n) = .overflow := by -- The claim covers numbers larger than a machine word too.
  simp [bind, Nat.not_le_of_lt big] -- Failing the inclusive test forces refusal.

-- Only an omitted operand can open the window.
theorem omitted (arg : Option Nat) : bind arg = .openEnd ↔ arg = none := by -- Inspect the caller's optional count.
  cases arg with -- Split omitted and supplied requests.
  | none => simp [bind] -- An omitted count leaves this side open.
  | some n => by_cases h : n ≤ maximum <;> simp [bind, h] -- Both numeric outcomes differ from omission.

end PgPageRange -- Only uncast overflow reports a range error and no rejected page starts execution.
