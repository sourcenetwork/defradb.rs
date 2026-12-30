/-!
A store waits for a transaction and a scan that can outlive it. The parent
may release its slot first. Shutdown must never close with either owner alive,
restart the deadline for scans, or miss the last reader releasing its pin.

Rust: crates/engine/storage/src/backends/regolith/slots.rs
`TxnSlots::quiesce`
-/
namespace SnapshotDrain -- A store waits for a transaction and a scan that can outlive it. The parent

def idle (slots pins : Nat) : Prop := slots = 0 ∧ pins = 0 -- No transaction or surviving scan may still own storage.

-- Returning the parent slot does not make a pinned scan idle.
theorem pinned (n : Nat) : ¬ idle 0 (n+1) := by -- Any positive number of readers suffices.
  intro h -- Suppose close could finish.
  exact Nat.succ_ne_zero n h.2 -- That contradicts the scan count.

-- The other direction matters too: a live transaction can create its snapshot later.
theorem active (n m : Nat) : ¬ idle (n+1) m := by -- A write can hold a slot without a current scan.
  intro h -- Suppose no transaction was using the store.
  exact Nat.succ_ne_zero n h.1 -- Its live slot rules that out.

-- Releasing both owners permits immediate close.
theorem clear : idle 0 0 := ⟨rfl, rfl⟩ -- Both counts really are zero.

end SnapshotDrain -- Drain slots and snapshot pins within the same deadline.
