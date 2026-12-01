-- Merges leave a durable token. A rebuild may clear only its own token.
-- Rust: crates/database/db/src/definition/migration/reindex/owed.rs,
-- owed_under and clear_owed_reindex compare the token; failure keeps debt.
-- Rust: crates/database/db/src/index/deferred/requests.rs,
-- DrainRequests::request_reindex occupies one map entry per collection.
namespace OwedReindexSettlement
-- Settlement compares the captured token with the durable token.
def settle (owed : Option Nat) (captured : Nat) : Option Nat :=
  if owed = some captured then none else owed -- A mismatching token must remain owed.
-- A newer token survives a stale completion unchanged.
theorem newer_retained (newer captured : Nat) (different : newer ≠ captured) :
    settle (some newer) captured = some newer := by
  simp [settle, different] -- Different tokens force the branch that keeps debt.
-- Completing the current token clears its debt.
theorem current_cleared (token : Nat) : settle (some token) token = none := by
  simp [settle] -- Equal tokens select the branch that clears debt.
-- Failure makes no durable change, so any token remains retryable.
def failed (owed : Option Nat) : Option Nat := owed
-- A failed rebuild preserves exactly the debt it saw.
theorem failure_retryable (owed : Option Nat) : failed owed = owed := rfl
-- A collection's request occupies one map entry, regardless of its old presence.
def request (_queued : Bool) : Bool := true
-- Repeated requests coalesce into the same single entry.
theorem requests_coalesce (queued : Bool) : request (request queued) = request queued := rfl
-- Taking that entry lets the next request re-arm it.
theorem request_rearms : request false = true := rfl
end OwedReindexSettlement
