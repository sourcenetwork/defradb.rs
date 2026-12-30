/-!
A transaction or retry caller supplies a logical key. Its namespace prepends a
byte before forwarding it. A point operation must never use the namespace byte
alone, while an empty range bound still selects the namespace.

Rust: crates/engine/storage/src/namespace.rs Namespace::point_key, Namespace::prefix_key, Namespace::scope
-/
namespace NamespacePoint -- A byte is represented by a natural number; only list shape matters.

def point (tag : Nat) (key : List Nat) : Option (List Nat) := -- No physical address on error.
  match key with -- Validate the caller's key before encoding it.
  | [] => none -- An empty point is invalid.
  | head :: tail => some (tag :: head :: tail) -- Prefix a valid key exactly once.

-- A namespace cannot hide an empty key from the point check.
theorem empty (tag : Nat) : point tag [] = none := by -- No address can be passed to the writer.
  rfl -- The empty branch refuses the request.

-- Even an arbitrary key cannot target the bare tag through this API.
theorem isolated (tag : Nat) (key : List Nat) : point tag key ≠ some [tag] := by -- A successful point has a suffix.
  cases key <;> simp [point] -- Neither refusal nor a nonempty suffix can name the sentinel.

-- A valid logical key keeps every byte, including its leading byte.
theorem preserved (tag head : Nat) (tail : List Nat) : point tag (head :: tail) = some (tag :: head :: tail) := by -- Only the namespace is added.
  rfl -- The nonempty branch preserves the entire suffix.

end NamespacePoint -- Range bounds are intentionally not point operations.
