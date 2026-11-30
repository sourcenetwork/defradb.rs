/-!
# StoreMemoryBudget: the store memory budget split fits inside the budget

The story, in plain words. An operator gives a store one memory budget. The
store gives half of it to the block cache and gives each of six write buffers
one sixteenth of the total, but no write buffer is larger than 64 MiB.

What must never happen:
* the block cache plus the six reserved write buffers asks for more memory
  than the operator's budget.

The model counts memory in MiB because the public minimum, split and cap are
all whole MiB values. The Rust arithmetic uses bytes with the same divisions
and the same cap.

Rust anchor: `MemoryBudget::of` in
`crates/engine/storage/src/backends/regolith/tuning.rs`.
-/

namespace StoreMemoryBudget

-- The smallest store memory budget, in MiB.
def minBudgetMiB : Nat := 16

-- The largest write buffer the automatic split creates, in MiB.
def maxWriteBufferMiB : Nat := 64

-- The block-cache share: half of the budget, in MiB.
def blockCacheMiB (budgetMiB : Nat) : Nat := budgetMiB / 2

-- One write buffer's share: one sixteenth of the budget, capped at 64 MiB.
def writeBufferMiB (budgetMiB : Nat) : Nat :=
  min (budgetMiB / 16) maxWriteBufferMiB

-- Memory reserved by the automatic split: the cache plus six write buffers.
def reservedMiB (budgetMiB : Nat) : Nat :=
  blockCacheMiB budgetMiB + 6 * writeBufferMiB budgetMiB

-- Promise: every accepted budget reserves no more than the budget itself.
theorem split_fits (budgetMiB : Nat) (hmin : minBudgetMiB ≤ budgetMiB) :
    reservedMiB budgetMiB ≤ budgetMiB := by
  -- Split on whether the one-sixteenth share is under the 64 MiB cap.
  by_cases hcap : budgetMiB / 16 ≤ maxWriteBufferMiB
  · -- Under the cap, the write buffer is exactly one sixteenth of the budget.
    have hwrite : writeBufferMiB budgetMiB = budgetMiB / 16 := by
      simp [writeBufferMiB, Nat.min_eq_left hcap]
    -- Rewrite the reserved amount to its two division terms.
    simp [reservedMiB, blockCacheMiB, hwrite]
    -- The division remainders are the only missing pieces; `omega` closes them.
    have h2 := Nat.div_add_mod budgetMiB 2
    have h16 := Nat.div_add_mod budgetMiB 16
    omega
  · -- Past the cap, the write buffer is the fixed 64 MiB maximum.
    have hwrite : writeBufferMiB budgetMiB = maxWriteBufferMiB := by
      exact Nat.min_eq_right (by omega)
    -- Rewrite the reserved amount to half the budget plus six capped buffers.
    simp [reservedMiB, blockCacheMiB, hwrite]
    -- Half the budget cannot exceed the budget.
    have h2 := Nat.div_add_mod budgetMiB 2
    omega

end StoreMemoryBudget
