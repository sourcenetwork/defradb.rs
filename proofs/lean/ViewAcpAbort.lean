/-! An explicit transaction keeps prepared ACP registrations on commit and
hands them to conditional cleanup on abort. An object a committed twin uses
is retained in either case. Cleanup asks the provider to undo the
registration; when the provider cannot (an error, or a provider whose default
`undo_attributed_view_registration` answers `UnsupportedArchive`), the object
stays registered and its cleanup stays owed in a durable checkpoint.
Rust: `txn/registry/views.rs` `add_view_attempt` and the abort cleanup that
checkpoints an outstanding obligation.
-/
namespace ViewAcpAbort
-- What is left of one prepared registration after the transaction ends.
inductive Outcome where
  -- The object stays registered because something committed uses it.
  | kept
  -- The provider removed the object.
  | removed
  -- The provider could not remove it; a durable checkpoint still owes cleanup.
  | owed
  deriving DecidableEq
-- The callback leaves an object only if this transaction or a twin committed.
def retained (committed twinUses : Bool) : Bool := committed || twinUses
-- The end state, given whether the provider's undo succeeded.
def outcome (committed twinUses undone : Bool) : Outcome :=
  -- A use that committed keeps the object; otherwise the undo decides.
  if retained committed twinUses then .kept
  else if undone then .removed else .owed
-- The object is still at the provider unless the undo removed it.
def registered : Outcome → Bool
  -- Removed is the only state with no object left.
  | .removed => false
  | _ => true
-- A committed transaction always retains its registration.
theorem commit_keeps (twinUses : Bool) : retained true twinUses = true := by
  -- The commit bit alone is sufficient.
  cases twinUses <;> rfl
-- An aborted transaction with no committed twin asks for cleanup.
theorem abort_cleans_unused : retained false false = false := by
  -- Neither transaction needs the object.
  rfl
-- An aborted transaction never unregisters a committed twin's object.
theorem abort_keeps_twin : retained false true = true := by
  -- The twin still owns a use of this object.
  rfl
-- A successful undo after an unused abort leaves no registration.
theorem abort_undone_removes : outcome false false true = .removed := by
  -- No use is retained and the provider confirmed the removal.
  rfl
-- A failed undo after an unused abort leaves the object, with cleanup owed.
theorem abort_failed_undo_owes : outcome false false false = .owed := by
  -- No use is retained and the provider kept the object.
  rfl
-- An aborted, unused registration that is still present is always owed:
-- it is never silently forgotten.
theorem abort_present_is_owed (undone : Bool)
    (h : registered (outcome false false undone) = true) :
    outcome false false undone = .owed := by
  -- Check both provider answers.
  cases undone <;> simp_all [outcome, retained, registered]
end ViewAcpAbort
