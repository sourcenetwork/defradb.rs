-- A sum tests a book, a publisher joined to it, or a number in an array.
-- A logical wrapper must never change whose number we read, and a broken
-- condition must stop the sum, not quietly cost it a row.
-- Rust: crates/engine/query/src/mapper/filter/json_match.rs matches_json_object_at_depth, matches_scalar_value_at_depth
-- Rust: crates/engine/query/src/plan/aggregate/target_items.rs select_target_items
namespace AggregatePredicate -- Keep these small examples together.

-- A book and a publisher have fields; an array entry is already a number.
inductive Target where -- The target identifies the matcher before we read the filter.
  | book (score : Nat) -- The book supplies its score.
  | publisher (rank : Nat) -- Its joined publisher supplies a rank, not the book's score.
  | inline (value : Nat) -- An array supplies a raw number.

-- Each leaf asks for a particular kind of value.
inductive Test where -- Use an arbitrary cutoff for each comparison.
  | score (cutoff : Nat) -- Look up the book's score.
  | rank (cutoff : Nat) -- Look up the publisher's rank.
  | number (cutoff : Nat) -- Compare the array element itself.

-- Only a compatible matcher can answer the question.
def compareTarget : Target → Test → Option Bool -- None means an evaluation error.
  | .book n, .score k => some (decide (n > k)) -- Read a score from a book.
  | .publisher n, .rank k => some (decide (n > k)) -- Read a rank from a publisher.
  | .inline n, .number k => some (decide (n > k)) -- Compare a scalar directly.
  | _, _ => none -- A field name is not a scalar operator.

-- Single-clause wrappers can be nested any number of times.
inductive Filter where -- These are the shapes under test, not the whole query language.
  | leaf (test : Test) -- Ask one question.
  | all (child : Filter) -- Require the single clause to pass.
  | any (child : Filter) -- Require at least one of the one clause to pass.
  | negate (child : Filter) -- Reverse a successful answer.
  | ignored -- A null logical operand is absent.

-- Keep the target fixed as we descend through each logical wrapper.
def evaluate (target : Target) : Filter → Option Bool -- Return an answer or the original error.
  | .leaf test => compareTarget target test -- Only the leaf reads a value.
  | .all child => (evaluate target child).map (true && ·) -- Start a conjunction with true.
  | .any child => (evaluate target child).map (false || ·) -- Start a disjunction with false.
  | .negate child => (evaluate target child).map (!·) -- Do not reverse an error.
  | .ignored => some true -- The null clause adds no restriction.

-- A single conjunction or disjunction leaves any answer, even an error, alone.
theorem wrappers (t : Target) (p : Filter) : -- Choose any target and nested predicate.
    evaluate t (.all p) = evaluate t p ∧ -- The conjunction has the same answer.
    evaluate t (.any p) = evaluate t p := by -- So does the disjunction.
  simp [evaluate] -- Simplify both Boolean identities under the optional answer.

-- Negating a failed comparison cannot turn it into a successful match.
theorem error_stays_error (t : Target) (p : Filter) (h : evaluate t p = none) : -- Start with a failure.
    evaluate t (.negate p) = none := by -- Negation still fails.
  simp [evaluate, h] -- There is no Boolean to reverse.

-- A selected book contributes its score; only an actual nonmatch contributes zero.
def contribution (score : Nat) (answer : Option Bool) : Option Nat := -- Preserve errors through selection.
  answer.map (fun keep => if keep then score else 0) -- A false answer skips the book.

-- Correct dispatch uses the publisher's rank but sums the book's own score.
theorem joined (score rank cutoff : Nat) : -- The two numbers need not be equal.
    contribution score (evaluate (.publisher rank) (.negate (.all (.leaf (.rank cutoff))))) = -- Negate the wrapped rank test.
    some (if rank ≤ cutoff then score else 0) := by -- Keep exactly the complementary books.
  simp [contribution, evaluate, compareTarget] -- Reduce the comparison and its negation.

-- Sending a rank test to a number must fail, not produce a zero subtotal.
theorem wrong_dispatch (score : Nat) : -- Pick any book score.
    contribution score (evaluate (.inline score) (.any (.leaf (.rank 2)))) = none := by -- No rank exists on a number.
  rfl -- Following the mismatched branch gives no answer.
end AggregatePredicate -- Finish the matcher laws.
