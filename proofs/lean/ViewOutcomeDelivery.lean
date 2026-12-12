/-!
A durable action outcome can outlive the process that published it. Within
one live process, recovery must distinguish that outcome from its send
receipt. A bounded recovery turn must also carry its place past a leased
prefix rather than restarting at the beginning.

Rust anchors: `crates/database/db/src/database/action/view_outcome.rs`
`DB::reconcile_view_action_batch`;
`crates/database/db/src/database/action/view_recovery/drive.rs`
`DB::resume_view_actions`.
-/

namespace ViewOutcomeDelivery

-- A settled outcome can publish only if the live bus has no receipt.
def shouldPublish (settled sent : Bool) : Bool :=
  settled && !sent

-- After a send, retaining its receipt suppresses a replay on that bus.
theorem sentSuppressesReplay (settled : Bool) :
    shouldPublish settled true = false := by
  cases settled <;> rfl

-- A settled outcome with no send receipt still needs its notification.
theorem settledWithoutReceiptPublishes :
    shouldPublish true false = true := by
  rfl

-- A receipt suppresses delivery only for the batch it names.
def receiptMatches (current : Nat) (receipt : Option Nat) : Bool :=
  receipt == some current

-- After a committed replacement starts, dropping an older batch's receipt
-- cannot change whether the new batch should publish.
theorem staleReceiptMayBeDropped (current previous : Nat) (replaced : previous ≠ current) :
    receiptMatches current (some previous) = receiptMatches current none := by
  simp [receiptMatches, replaced]

-- Continue after every examined entry, including those with active leases.
def nextOffset (offset examined : Nat) : Nat :=
  offset + examined

-- Any turn that examined entries advances its cursor.
theorem examinedAdvances (offset examined : Nat) (nonempty : 0 < examined) :
    offset < nextOffset offset examined := by
  simpa [nextOffset] using Nat.add_lt_add_left nonempty offset

end ViewOutcomeDelivery
