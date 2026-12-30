-- Rust: crates/foundation/defra-core/src/vector/metric.rs, Metric::similarity.
-- Model the order of scores, not the floating-point kernels. The descending
-- sort key places an undefined comparison below even a negative finite score.
namespace UndefinedScore -- Reason about a larger-is-nearer ranking.

inductive Score where -- Abstract unbounded scores.
  | last -- Negative infinity.
  | finite (value : Int) -- Arbitrary signed finite score.
  | first -- Positive infinity.

def rank : Option Score → Score -- None models a NaN kernel result.
  | none => .last -- Undefined ranks behind all finite scores.
  | some x => x -- Keep every defined score unchanged.

def above : Score → Score → Prop -- Strict descending comparison.
  | .first, .finite _ => True -- Positive infinity outranks finite scores.
  | .first, .last => True -- Extreme scores have opposite rank.
  | .finite _, .last => True -- Every finite score outranks negative infinity.
  | .finite x, .finite y => x > y -- Compare signed values normally.
  | _, _ => False -- No other pair is strictly ordered this way.

-- Even the most negative finite score ranks ahead of an undefined result.
theorem last (x : Int) : above (rank (some (.finite x))) (rank none) := by -- Compare the two tags.
  exact True.intro -- Finite outranks last by definition.

-- Defined scores keep their sign and any already ordered infinities.
theorem unchanged (x : Score) : rank (some x) = x := rfl -- No sentinel replaces a defined score.

-- The relative order of all finite scores is preserved.
theorem ordered (x y : Int) : above (rank (some (.finite x))) (rank (some (.finite y))) ↔ x > y := by -- Compare finite values.
  exact Iff.rfl -- Neither is mapped to the last rank.

end UndefinedScore -- Native tests exercise both element widths and metrics.
