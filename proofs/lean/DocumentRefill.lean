/-!
A lens receives another document after processing a costly first row.
Allocation belongs to the incoming row, not the prior one. The first end
marker grants one final allowance; asking again must not renew it.

Rust: crates/foundation/lens/src/engine/call/host.rs
`next`
-/
namespace DocumentRefill -- A lens receives another document after processing a costly first row.

def fresh (document ended : Bool) : Bool := -- Should the upcoming allocation get a new allowance?
  document || !ended -- Each document and only the first end marker refill.

-- A document never inherits the previous row’s depleted allowance.
theorem document (ended : Bool) : fresh true ended = true := by -- A row starts its own budget.
  rfl -- The presence of a document suffices.

-- End-of-stream work has exactly one chance to refill.
theorem ending : fresh false false = true ∧ fresh false true = false := by -- The next end marker shares what remains.
  exact ⟨rfl, rfl⟩ -- The first end changes the decision on the second.

end DocumentRefill -- Give each input one allowance covering allocation and processing, including the first end marker.
