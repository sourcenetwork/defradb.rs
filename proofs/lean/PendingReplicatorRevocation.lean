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
-- collection.rs passes the same grant request through every enclosing parent.
def forward {α : Type} : Nat → Except α Unit → Except α Unit
  | 0, result => result -- The caller receives the result at the root.
  | depth + 1, .error request => forward depth (.error request) -- Keep the exact request.
  | _ + 1, .ok () => .ok () -- A successful link needs no input.
-- No number of enclosing collections can turn a missing input into success.
theorem linked_request_reaches_caller {α : Type} (depth : Nat) (request : α) :
    forward depth (.error request) = .error request := by
  induction depth with
  | zero => rfl -- The root already has the request.
  | succ _ ih => exact ih -- Each parent preserves it.
end PendingReplicatorRevocation
