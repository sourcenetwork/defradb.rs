-- A queued grant can authorize a merge only while it remains present.
-- Otherwise the normal ACP decision still applies: revocation is not a blanket denial.
-- Rust: crates/database/db/src/merge/merge_handler/replicator_grant.rs check_replicator_grant.
namespace PendingReplicatorRevocation
-- Trust needs both the original carrier flag and the transaction's current grant.
def trust (queued registered : Bool) : Bool := queued && registered
-- Either current replicator trust or ordinary ACP permission authorizes the root.
def permits (queued registered acp : Bool) : Bool := trust queued registered || acp
-- Removing a grant leaves exactly the ordinary ACP decision.
theorem revoked_uses_acp (queued acp : Bool) : permits queued false acp = acp := by
  cases queued <;> cases acp <;> rfl
-- A still-registered queued sender retains its bypass.
theorem registered_keeps_bypass (acp : Bool) : permits true true acp = true := by
  cases acp <;> rfl
-- A sender without queued trust cannot gain a bypass from a later registration.
theorem no_new_bypass (registered acp : Bool) : permits false registered acp = acp := by
  cases registered <;> cases acp <;> rfl
-- A failed commit validation publishes nothing from that attempt.
def publishes (valid admitted : Bool) : Bool := valid && admitted
-- A revoked grant detected by commit validation cannot leak a durable merge.
theorem conflict_publishes_nothing (admitted : Bool) : publishes false admitted = false := by
  cases admitted <;> rfl
end PendingReplicatorRevocation
