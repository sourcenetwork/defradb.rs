-- Rust: crates/engine/storage/src/index/matcher/mod.rs, like_match.
-- In one row of the prefix table, the left cell has already matched the
-- current text. The cell above has matched one byte less with the wildcard.
namespace LikePercent -- One percent column of the in-place prefix table.

def wildcard (left above : Bool) : Bool := left || above -- Consume zero bytes or extend a previous match.

-- A wildcard can follow the current literal without consuming another byte.
theorem empty (above : Bool) : wildcard true above = true := rfl -- The left prefix is enough.

-- A wildcard may consume another byte without matching the preceding literal again.
theorem extend (left : Bool) : wildcard left true = true := by -- The previous row can always continue.
  cases left <;> rfl -- Both values of the left cell work.

-- A failed prefix cannot become a match out of nothing.
theorem exact (left above : Bool) : wildcard left above = true ↔ left = true ∨ above = true := by -- Characterize both choices.
  cases left <;> cases above <;> decide -- Four rows of the truth table.

end LikePercent -- Native cases check complete patterns and negation.
