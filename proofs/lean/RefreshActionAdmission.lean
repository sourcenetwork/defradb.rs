/-! A refused selector or permission check owns no refresh action outcome.
Rust: crates/database/db/src/view/builds.rs register_build_actions validates and claims in one transaction. -/
namespace RefreshActionAdmission
-- Rejected requests preserve the old action; admitted ones may start a new one.
def claim {Record : Type} (admitted : Bool) (previous started : Record) : Record :=
  if admitted then started else previous
-- A refusal leaves every part of the previous action record unchanged.
theorem refusal_preserves_previous {Record : Type} (previous started : Record) :
    claim false previous started = previous := by
  -- Refusal selects the original record, not a new error.
  rfl
-- A new action can only come from an admitted request or an identical old record.
theorem changed_requires_admission {Record : Type} (admitted : Bool) (previous started : Record)
    (changed : claim admitted previous started ≠ previous) : admitted = true := by
  -- The rejected branch cannot change the previous record.
  cases admitted <;> simp_all [claim]
end RefreshActionAdmission
