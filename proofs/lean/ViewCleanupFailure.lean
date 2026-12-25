/-! A stale cleanup write can fail. Its typed error must reach the caller,
not turn into permission to retry. Rust: txn/registry/views.rs
`wait_for_view_acp_cleanup` and `mark_stale_view_acp_cleanup_claims`. -/
namespace ViewCleanupFailure
-- A settlement either grants permission to continue or preserves its error.
def permission {Error : Type} (settled : Except Error Bool) : Except Error Unit :=
  settled.map fun _ => ()
-- Every failed write keeps exactly its original typed error.
theorem failure_preserves_error {Error : Type} (error : Error) :
    permission (.error error) = .error error := by
  -- Mapping success cannot change an error.
  rfl
-- A successful settlement permits the caller to proceed.
theorem success_permits_retry {Error : Type} (cleared : Bool) :
    permission (Error := Error) (.ok cleared) = .ok () := by
  -- Both successful results carry no failure.
  rfl
end ViewCleanupFailure
