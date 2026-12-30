-- Rust: crates/foundation/workers/src/placement/mod.rs, plan and custom.
-- A worker is forced onto a CPU only if restricting its mask to the allowed
-- topology leaves that CPU alone. Other masks can be empty or flexible.
namespace CustomSharing -- Classify effective masks independently of their raw spelling.

def pin : List Nat → Option Nat -- The unique possible CPU, if any.
  | [cpu] => some cpu -- A single choice is forced.
  | _ => none -- No choice or several choices is not a forced pin.

def conflict (a b : List Nat) : Bool := -- A plan note identifies one forced pair.
  match pin a, pin b with -- Use the restricted masks only.
  | some x, some y => x == y -- Both workers have the same sole option.
  | _, _ => false -- Mere overlap is not evidence of forced sharing.

-- Any two singletons on the same CPU are reported.
theorem shared (cpu : Nat) : conflict [cpu] [cpu] = true := by -- Compare the CPU with itself.
  exact beq_self_eq_true cpu -- The singleton tags agree.

-- Distinct effective singleton masks never force sharing.
theorem disjoint (a b : Nat) (h : a ≠ b) : conflict [a] [b] = false := by -- Preserve the difference.
  simp [conflict, pin, h] -- Equality of the two CPU identifiers would contradict the premise.

-- Empty and flexible masks are not pinned to a particular CPU.
theorem alternatives (x y : Nat) (tail other : List Nat) : conflict [] other = false ∧ conflict (x :: y :: tail) other = false := by -- Both lack a sole choice.
  exact ⟨rfl, rfl⟩ -- No comparison is attempted for either left mask.

end CustomSharing -- Synthetic topology tests cover intersection and report text.
