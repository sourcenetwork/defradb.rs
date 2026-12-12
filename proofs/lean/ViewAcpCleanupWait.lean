/-! An explicit AddView cannot refresh its transaction's snapshot by waiting.
When that snapshot names an ACP cleanup claim it returns a typed cleanup
error; an autocommit request can wait and try a fresh transaction.
Rust: `txn/registry/views.rs` `add_view_collections`, and the
`ViewCollectionAcpCleanup` error in `error/mod.rs`.
-/
namespace ViewAcpCleanupWait
-- The only responses to a claim already read from the request's snapshot.
inductive Response where
  | returnCleanupError | waitForCleanup
  deriving DecidableEq
-- A caller-owned transaction cannot replace its snapshot inside this statement.
def onClaim (explicit : Bool) : Response :=
  if explicit then .returnCleanupError else .waitForCleanup
-- Every explicit request returns the cleanup error rather than waiting.
theorem explicit_returns : onClaim true = .returnCleanupError := by
  -- The explicit branch is the terminal response.
  rfl
-- Waiting belongs only to autocommit, whose next transaction has a fresh snapshot.
theorem waiting_is_autocommit (explicit : Bool)
    (waits : onClaim explicit = .waitForCleanup) : explicit = false := by
  -- Only the false branch constructs the waiting response.
  cases explicit <;> simp_all [onClaim]
end ViewAcpCleanupWait
