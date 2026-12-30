-- Rust: cli/src/config/workers.rs. A YAML integer and its quoted text
-- enter the same Workers parser; do not silently turn invalid input into Auto.
namespace WorkerCount -- The platform supplies a positive upper bound.

inductive Setting where -- Distinguish omission, integers and other YAML scalars.
  | absent -- Keep the configured default.
  | auto -- Explicit automatic sizing.
  | numeric (n : Int) -- YAML integer.
  | textNumber (n : Int) -- The decimal spelling of an integer.
  | invalid -- E.g. fractional and boolean values.

def parse (limit n : Int) : Option Int :=
  if 0 < n ∧ n ≤ limit then some n else none -- Zero is not an explicit worker count.

def resolve (limit fallback : Int) : Setting → Option Int
  | .absent => some fallback -- Only omission selects the default.
  | .auto => some 0 -- Abstract automatic sizing as zero, not an accepted literal.
  | .numeric n | .textNumber n => parse limit n -- Preserve range validation.
  | .invalid => none -- Do not truncate or fall back.

theorem same (limit fallback n : Int) :
    resolve limit fallback (.numeric n) = resolve limit fallback (.textNumber n) := by
  rfl -- Same parser, independent of the default.

theorem accepted (limit fallback n : Int) :
    resolve limit fallback (.numeric n) = some n ↔ 0 < n ∧ n ≤ limit := by
  simp [resolve, parse] -- The pool admits exactly its positive domain.

theorem refuse (limit fallback n : Int) (bad : n ≤ 0 ∨ limit < n) :
    resolve limit fallback (.numeric n) = none := by
  change parse limit n = none -- A numeric input always reaches the range check.
  exact if_neg (by omega) -- Neither zero nor an oversized value is admitted.

theorem omitted (limit fallback : Int) : resolve limit fallback .absent = some fallback := by
  rfl -- Unset counts still use the pool default.

end WorkerCount -- Parsing never starts a worker pool.
