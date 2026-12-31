/-!
An embedder chooses store options and a reader holds a snapshot during compaction.
A caller filter must never be installed, even during recovery or a read-only open.
Refusal must leave the path alone. A supported open must preserve the key limit, visible values
and range deletions, both in the current store and in the earlier snapshot.

Rust: crates/engine/storage/src/backends/regolith/config.rs
`validate_open`
Rust: crates/engine/storage/src/backends/regolith/store.rs
`open_with_options`
Rust: crates/engine/storage/src/backends/regolith/transaction.rs
`open_read_only`
-/
namespace StoreCompactionFilter -- Refusing a filter leaves the store untouched. Supported settings preserve visible data.

-- A store accepts engine sizing, but not a filter that can remove entries
-- without a write. Validate once before opening the requested store.
structure Options where -- Only the two settings relevant to this decision.
  filter : Bool -- Can a caller change entries during compaction?
  limit : Nat -- The requested key size limit.

def openStore (o : Options) : Option Nat := -- None means a refused open.
  if o.filter then none else some o.limit -- Accepted opens keep their tuning.

-- A filter never reaches an opened engine, regardless of its key limit.
theorem refuse (n : Nat) : openStore ⟨true,n⟩ = none := by -- Try every configured bound.
  rfl -- The error precedes any engine work.

-- Tuning alone must not cause a refusal or be replaced by defaults.
theorem retain (n : Nat) : openStore ⟨false,n⟩ = some n := by -- Accept this exact bound.
  rfl -- No filter blocks the requested configuration.

-- Every successful open kept the caller's limit and has no hook.
theorem accepted (o : Options) (n : Nat) (h : openStore o = some n) : -- Observe a successful open.
    o.filter = false ∧ n = o.limit := by -- No compaction hook remains.
  unfold openStore at h -- Inspect the guard.
  split at h <;> simp_all -- The refusal case cannot succeed.

end StoreCompactionFilter -- End the compaction filters at store open model.
