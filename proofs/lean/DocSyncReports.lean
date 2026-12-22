-- A sync closes its subscription and reads the remaining confirmations.
-- If reports were lost, only a fully confirmed result is safe to return.
-- Rust: crates/surfaces/p2p-adapter/src/doc_sync/sync.rs, finish_reports.
namespace DocSyncReports

-- Each natural number names one requested document in sync_documents.
def confirmed (read queued : Nat → Prop) (id : Nat) :=
  read id ∨ queued id -- The confirmation either arrived earlier or was drained.

-- A missing result is safe only when no reports were lost.
def safe (lost : Prop) (asked read queued : Nat → Prop) :=
  lost → ∀ id, asked id → confirmed read queued id -- All requested IDs must be accounted for.

-- An incomplete result after overflow must be refused.
theorem uncertain (lost : Prop) (asked read queued : Nat → Prop) (id : Nat)
    (overflow : lost) (wanted : asked id) (absent : ¬ confirmed read queued id) :
    ¬ safe lost asked read queued := by
  intro accepted -- Suppose the result was accepted despite the loss.
  exact absent (accepted overflow id wanted) -- That would require the missing confirmation.

-- A report already in the queue confirms the requested document.
theorem drain (read queued : Nat → Prop) (id : Nat) (pending : queued id) :
    confirmed read queued id := by
  exact Or.inr pending -- It need not have been read by the main loop.

end DocSyncReports
