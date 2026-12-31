-- A scan through age 7 must keep every row at 7, even if the next field
-- starts with the largest byte. The exclusive stop moves past the whole prefix.
-- Rust: crates/engine/storage/src/index/range_iterator.rs prefix_successor, RangeIterator::new_range
namespace CompositeRangeEnd

-- Starting on the right, skip full bytes and increment the first byte with room.
def afterPrefix : List Nat → Option (List Nat)
  | [] => none -- No byte left: there is no finite stop.
  -- First try to move the stop within the bytes to the right.
  | b :: bs => match afterPrefix bs with
    | some stop => some (b :: stop) -- The carry stopped inside the tail.
    | none => if b < 255 then some [b + 1] else none -- Carry through a full byte.

-- A finite stop lies strictly above every extension, however long it is.
theorem every_tail (p tail stop : List Nat) (h : afterPrefix p = some stop) :
    -- Compare the entire extended key against the exclusive stop in byte order.
    List.Lex (· < ·) (p ++ tail) stop := by
  -- Peel off one leading byte at a time.
  induction p generalizing stop with
  | nil => simp [afterPrefix] at h -- No finite stop for the empty prefix.
  | cons b bs ih => -- There is a leading byte and a shorter prefix.
    cases ht : afterPrefix bs with -- Can the shorter prefix advance?
    | some rest => -- Keep the common leading byte and compare what follows.
      simp [afterPrefix, ht] at h -- The full stop keeps the leading byte.
      subst stop -- Use its known value.
      exact List.Lex.cons (ih rest ht) -- Equal leading bytes preserve tail order.
    | none => -- The carry must have increased this byte, so later bytes cannot matter.
      by_cases hb : b < 255 -- Is there room at the front?
      · simp [afterPrefix, ht, hb] at h -- Only the increased byte remains.
        subst stop -- Use the one-byte stop.
        exact List.Lex.rel (Nat.lt_succ_self b) -- The first byte alone decides.
      · simp [afterPrefix, ht, hb] at h -- A full byte could not have stopped it.

-- The old stop is before, not after, a descending null followed by the document suffix.
theorem sentinel_loses_null : List.Lex (· < ·) [7, 255] [7, 255, 47, 1] := by
  -- The two leading bytes match, but the stop runs out first.
  exact List.Lex.cons (List.Lex.cons List.Lex.nil)

-- This completes the bound comparison.
end CompositeRangeEnd
