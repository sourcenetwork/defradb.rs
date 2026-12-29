/-!
Two types can be linked twice. The librarian checks each matching pair from
one end, never treating the first link's primary as permission for the next.
This models SdlParser::validate_types in crates/engine/query/src/sdl_parse/validation.rs.
-/
namespace NamedPrimary

-- The two flags say which endpoints of a matched relation are primary.
abbrev Pair := Bool × Bool

-- A pair has one primary if the two answers differ.
def valid (p : Pair) : Bool := p.1 != p.2

-- Checking only one direction is enough: the other end gets the same answer.
theorem symmetric (a b : Bool) : valid (a,b) = valid (b,a) := by
  -- Try each possible marking of the two fields.
  cases a <;> cases b <;> decide

-- The whole schema passes exactly when each relation has one primary.
theorem each_pair (pairs : List Pair) :
    -- Every pair must have different marks at its two ends.
    pairs.all valid = true ↔ ∀ p ∈ pairs, p.1 ≠ p.2 := by
  -- Unpack the list check into one check for each entry.
  simp [List.all_eq_true, valid]

-- Swapping two named relations cannot change acceptance.
theorem order_independent (p q : Pair) (rest : List Pair) :
    -- Check the same list with the first two links reversed.
    (p :: q :: rest).all valid = (q :: p :: rest).all valid := by
  -- Both orders demand the same two checks and the same remaining checks.
  simp [List.all_cons, Bool.and_left_comm]

-- Any later relation marked on neither or both ends still fails.
theorem invalid_after_prefix (earlier rest : List Pair) (flag : Bool) :
    -- Matching marks anywhere in the list make the whole check fail.
    (earlier ++ (flag,flag) :: rest).all valid = false := by
  -- Split off the earlier relations; their result cannot cancel the failure.
  simp [List.all_append, valid]

-- This completes the per-relation checks.
end NamedPrimary
