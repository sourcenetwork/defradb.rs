/-!
A reader builds a coarser view from one-second summaries. Each summary is
indivisible: no parent may report a sum that includes readings outside its
window. The widths here are positive durations after parsing, not unit strings.

Rust: crates/database/db/src/downsample/plan.rs
`build_downsample_plan_with`
Rust: crates/database/db/src/downsample/parse.rs
`parse_positive_interval_nanos`
Rust: crates/database/db/src/downsample/aggregate.rs
`aggregate_samples_into_windows`
-/
namespace RollupGrid -- Use one time unit for both parsed widths.

def aligned (child parent : Nat) : Prop := -- decide whether the grid can be reused
  parent % child = 0 -- no leftover fraction of a child interval

-- The remainder test is equivalent to fitting whole children.
theorem whole (child parent : Nat) : -- arithmetic test used by the planner
    aligned child parent ↔ child ∣ parent := by -- a whole number of children fills the parent
  exact Nat.dvd_iff_mod_eq_zero.symm -- the remainder criterion is exact

-- Every boundary on an accepted grid is also a child boundary.
theorem boundaries (child parent n : Nat) (h : aligned child parent) : -- intervals start at the same epoch
    child ∣ parent * n := by -- every parent edge is a child edge
  exact Nat.dvd_trans ((whole child parent).mp h) (Nat.dvd_mul_right parent n) -- multiply an aligned width

-- A positive parent smaller than one child cannot be accepted.
theorem shorter (child parent : Nat) (positive : 0 < parent) (short : parent < child) : -- narrower than a single child
    ¬ aligned child parent := by -- no positive shorter parent can fit
  unfold aligned -- expose the remainder
  rw [Nat.mod_eq_of_lt short] -- dividing a smaller number leaves all of it
  exact Nat.ne_of_gt positive -- it cannot be zero

end RollupGrid -- No child straddles a parent boundary.
