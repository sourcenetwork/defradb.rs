/-!+An explicit transaction keeps prepared ACP registrations on commit and
hands them to conditional cleanup on abort. An object a committed twin uses
is retained in either case. Rust: `txn/registry/views.rs` `add_view_attempt`.
-/
namespace ViewAcpAbort
-- The callback leaves an object only if this transaction or a twin committed.
def retained (committed twinUses : Bool) : Bool := committed || twinUses
-- A committed transaction always retains its registration.
theorem commit_keeps (twinUses : Bool) : retained true twinUses = true := by
  -- The commit bit alone is sufficient.
  cases twinUses <;> rfl
-- An aborted transaction with no committed twin leaves no registration.
theorem abort_cleans_unused : retained false false = false := by
  -- Neither transaction needs the object.
  rfl
-- An aborted transaction never unregisters a committed twin's object.
theorem abort_keeps_twin : retained false true = true := by
  -- The twin still owns a use of this object.
  rfl
end ViewAcpAbort
