/-!
A migration author tries a finite lens offline before using it in a database.
The host must enforce the same per-document limits, not report success for a
transform that exhausted its budget. Empty lists must still pass through.

Rust: tools/lens-host/src/main.rs
`run`
-/
namespace LensHostLimits -- A migration author tries a finite lens offline before using it in a database.

def permit (empty : Bool) (used limit : Nat) : Bool := -- Is the document ready to return?
  empty || decide (used ≤ limit) -- No guest runs for an empty list.

-- Running a real module cannot return a successful document over budget.
theorem bounded (used limit : Nat) (over : limit < used) : -- The work needs more fuel than supplied.
    permit false used limit = false := by -- Refuse the output instead of publishing it.
  exact decide_eq_false (Nat.not_le_of_gt over) -- The budget comparison must fail.

-- An empty list has no runtime work and cannot fail a guest limit.
theorem passthrough (used limit : Nat) : permit true used limit = true := by -- No module starts.
  rfl -- The input is already the output.

end LensHostLimits -- Use database limits for every real pipeline and skip the runtime for empty lists.
