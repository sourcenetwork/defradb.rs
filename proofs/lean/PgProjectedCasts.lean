/-!
A projected SQL cast must check the source type before reading and convert
every non-null cell before comparing the resulting rows.

Rust: crates/database/pg-compat/src/bridge/expr.rs
`translate_projection`.
Rust: crates/database/pg-compat/src/encode.rs
`projection_schema`.
Rust: crates/database/pg-compat/src/encode/projected_cast.rs
`integer_value`.
Rust: crates/database/pg-compat/src/handler/mod.rs
`handle_query_single`.
-/
namespace PgProjectedCasts -- Integer projections after reading the source value.

-- A SQL projection may narrow an integer more than once. A later wide cast must
-- not hide a previous overflow. A null cell, unlike an overflow, is a real answer.
-- A bound b denotes the interval from -b through b-1, just as for a signed type.
def fits (b : Nat) (x : Int) : Bool :=                -- test membership in a signed range
  decide (-(b : Int) ≤ x ∧ x < (b : Int))  -- the negative end alone is inclusive

-- Start with the exact integer source or the result of rounding the float once.
def convert (x : Int) : List Nat → Option Int         -- visit targets in execution order
  | [] => some x                            -- all the checks have passed
  | b :: rest => if fits b x then convert x rest else none -- stop at first overflow

-- Successful casts preserve the exact value and satisfy every intermediate bound.
theorem checked (x y : Int) (widths : List Nat) :     -- arbitrary input, result and chain
    convert x widths = some y ↔ x = y ∧ ∀ b ∈ widths, fits b x = true := by -- no skipped guard
  induction widths with                      -- expose the first requested width
  | nil => simp [convert]                    -- no targets can change an integer
  | cons b rest ih =>                        -- combine one guard with the remaining ones
    cases h : fits b x <;> simp [convert, h, ih] -- failure stops, success keeps x

-- Round a magnitude expressed as a whole part plus a fraction. At an exact
-- half, only an odd whole part moves. For negatives the sign is restored last.
def nearest (whole remainder denominator : Nat) : Nat := -- round just the magnitude
  if 2 * remainder < denominator then whole          -- nearer the smaller magnitude
  else if denominator < 2 * remainder then whole + 1 -- nearer the larger magnitude
  else whole + whole % 2                             -- choose the even neighbour

-- Every exact half rounds to an even integer, on either side of zero.
theorem half_even (whole half : Nat) :                -- put the fraction at a tie
    nearest whole half (2 * half) % 2 = 0 := by       -- dividing by two leaves no remainder
  simp only [nearest, Nat.lt_irrefl, if_false]        -- both strict tests fail
  omega                                               -- an odd plus one is even

-- At either signed boundary an overrun is refused before a second cast can widen it.
theorem boundaries (b : Nat) (positive : 0 < b) (rest : List Nat) : -- any nonempty signed range
    convert (-(b : Int)) [b] = some (-(b : Int)) ∧     -- accept the most negative number
    convert (b : Int) (b :: rest) = none ∧             -- reject one above the maximum
    convert (-(b : Int) - 1) (b :: rest) = none := by  -- reject one below the minimum
  simp [convert, fits]                                -- expand the three comparisons
  <;> omega                                           -- use positivity of the half-range

end PgProjectedCasts -- End of the conversion rules.
