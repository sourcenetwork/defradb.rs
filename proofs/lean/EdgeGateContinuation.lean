/-!
The edge gate stores closure and admitted work in one word.
A closed gate must never count a rejected request, let an idle continuation
start, or reopen when the last permit drops.

Rust: crates/foundation/edge/src/gate.rs
`Gate::acquire`, `Gate::close`, `Gate::in_flight`, `Permit::drop`
-/
namespace EdgeGateContinuation -- Count permits in pairs and leave the low bit for closure.

def word (held : Nat) (closed : Bool) := 2 * held + if closed then 1 else 0 -- One low bit, then the count.
def take (state : Nat) (continuation : Bool) : Option Nat := -- One indivisible update reads and tests the word.
  if state % 2 = 0 ∨ (continuation = true ∧ state / 2 > 0) then some (state + 2) else none -- A refusal changes nothing.

-- Closing does not change how many real tasks the drain has to wait for.
theorem count (n : Nat) (c : Bool) : word n c / 2 = n := by -- Drop the low bit.
  cases c <;> simp [word] <;> omega -- Both encodings have the same quotient.

-- No plain admission can contribute a provisional permit after close.
theorem refused (n : Nat) : take (word n true) false = none := by -- Even a busy gate refuses newcomers.
  simp [word, take] <;> omega -- The closed bit is set.

-- The last permit makes a closed gate permanently idle.
theorem idle (k : Bool) : take (word 0 true) k = none := by -- Neither kind of work may restart it.
  simp [take, word] -- One is the closed empty word.

-- A real request may start a driver while keeping the gate closed.
theorem live (n : Nat) : take (word (n+1) true) true = some (word (n+2) true) := by -- Add one permit.
  simp [take, word] <;> omega -- A positive quotient authorizes the increment.

-- Returning a permit cannot clear the closed bit.
theorem release (n : Nat) (c : Bool) : word (n+1) c - 2 = word n c := by -- Remove one pair.
  cases c <;> simp [word] <;> omega -- No borrow from the low bit.

end EdgeGateContinuation -- Admission and drain observe the same word.
