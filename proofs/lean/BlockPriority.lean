import Lean

namespace BlockPriority

/-- A checked unsigned domain, including its reserved top element. -/
def check (reserved : Nat) (p : Fin (reserved + 1)) : Option Nat :=
  if p.val = reserved then none else some p.val

/-- Checked addition first excludes overflow; the priority check then
    excludes a successor equal to the reserved value. -/
def increment (reserved : Nat) (p : Fin (reserved + 1)) : Option Nat :=
  if h : p.val + 1 < reserved + 1 then
    check reserved ⟨p.val + 1, h⟩
  else none

theorem check_iff (reserved : Nat) (p : Fin (reserved + 1)) (q : Nat) :
    check reserved p = some q ↔ q = p.val ∧ q < reserved := by
  have hp := p.isLt
  unfold check
  split <;> simp_all <;> omega

theorem increment_iff (reserved : Nat) (p : Fin (reserved + 1)) (q : Nat) :
    increment reserved p = some q ↔ q = p.val + 1 ∧ q < reserved := by
  unfold increment
  split
  · exact check_iff reserved _ q
  · simp_all
    omega

theorem increment_preserves_check (reserved : Nat) (p : Fin (reserved + 1))
    (q : Fin (reserved + 1)) (h : increment reserved p = some q.val) :
    p.val < q.val ∧ check reserved q = some q.val := by
  have hq := (increment_iff reserved p q.val).mp h
  exact ⟨by omega, (check_iff reserved q q.val).mpr ⟨rfl, hq.2⟩⟩

/-- Admission below the reserved top does not imply an available successor. -/
theorem predecessor_is_admitted_without_successor (p : Nat) :
    let predecessor : Fin (p + 1 + 1) := ⟨p, by omega⟩
    check (p + 1) predecessor = some p ∧ increment (p + 1) predecessor = none := by
  dsimp only
  constructor
  · exact (check_iff _ _ _).2 ⟨rfl, by omega⟩
  · have h : p + 1 < p + 1 + 1 := by omega
    simp [increment, h, check]

end BlockPriority
