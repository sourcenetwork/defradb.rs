-- Rust: crdt/src/field/counter.rs block_data. The width is visible in
-- the applied result, but the data must be the increment, not that result.
namespace CounterOperand -- Abstract over the counter's native rounding.

inductive Input (α : Type) where -- Widen only integer increments.
  | integer (n : Int) -- Untyped integer supplied by a Rust caller.
  | native (x : α) -- Already at the declared width.

variable {α : Type} -- A stored Float32 or Float64.

def operand (cast : Int → α) : Input α → α
  | .integer n => cast n -- Use the same conversion as local storage.
  | .native x => x -- Do not change a valid native operand.

-- Round-trip under the codec law for native floating values.
theorem replay (cast : Int → α) (encode : α → List Nat) (decode : List Nat → α)
    (roundTrip : ∀ x, decode (encode x) = x) (add : α → α → α) (base : α) (n : Int) :
    add base (decode (encode (operand cast (.integer n)))) = add base (cast n) := by
  rw [roundTrip] -- Decode at the counter width before adding.
  rfl -- No associativity or real-number arithmetic assumed.

theorem nativeBytes (cast : Int → α) (encode : α → List Nat) (x : α) :
    encode (operand cast (.native x)) = encode x := by
  rfl -- Preserve the native payload byte for byte.

theorem sameBytes (cast : Int → α) (encode : α → List Nat) (n : Int) :
    encode (operand cast (.integer n)) = encode (operand cast (.native (cast n))) := by
  rfl -- The increment has the same representation in either input form.

end CounterOperand -- The merge still adds once at the stored width.
