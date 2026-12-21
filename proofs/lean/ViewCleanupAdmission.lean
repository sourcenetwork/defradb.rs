/-! A live cleanup marker must be rejected before requesting external input.
Rust: txn/view_acp.rs prepare_view_collection_registrations. -/
namespace ViewCleanupAdmission
-- The marker decides whether provider preparation is permitted.
def permitsProvider (cleaning : Bool) : Bool := !cleaning
-- A live claim never admits provider preparation.
theorem cleaning_refuses : permitsProvider true = false := by
  -- Negating the live-claim flag refuses admission.
  rfl
-- Every admitted request observed no live cleanup marker.
theorem admitted_has_no_claim (cleaning : Bool)
    (admitted : permitsProvider cleaning = true) : cleaning = false := by
  -- Only the absent-claim branch admits the provider.
  cases cleaning <;> simp_all [permitsProvider]
end ViewCleanupAdmission
