/-!
A CLI user lists the lenses stored by a node. The response must name the inventory.
An absent member or a wrong type must never look like a successful empty listing.
Every stored ID and module must survive. An explicit null still means an empty map.

Rust: crates/entry-points/cli/src/commands/client/http_client/definitions.rs
`list_lenses`
-/
namespace LensInventory -- A CLI user lists the lenses stored by a node. The response must name the inventory.

inductive Member where -- Classify the reply before interpreting it as a listing.
  | missing -- No inventory was supplied.
  | wrong -- A value other than a map or null was supplied.
  | empty -- The server supplied a literal null.
  | inventory (entries : List (Nat × Nat)) -- Preserve the association between each ID and its module.

def listing : Member → Option (List (Nat × Nat)) -- No result means no inventory may be printed.
  | .missing | .wrong => none -- Refuse malformed envelopes.
  | .empty => some [] -- Keep the existing explicit null convention.
  | .inventory entries => some entries -- No filtering or replacement of modules.

-- A missing key or unexpected value cannot be interpreted as an empty listing.
theorem invalid : listing .missing = none ∧ listing .wrong = none := by -- Cover both forms of refusal.
  exact ⟨rfl, rfl⟩ -- Neither branch constructs a list.

-- An explicit null remains a successful empty result.
theorem empty : listing .empty = some [] := by -- Check compatibility separately from absence.
  rfl -- The explicit branch returns a list.

-- A supplied map, even when empty, reaches the user intact.
theorem preserved (xs : List (Nat × Nat)) : listing (.inventory xs) = some xs := by -- Allow any associations.
  rfl -- The result reuses the supplied entries.

end LensInventory -- Only explicit inventory replies may succeed; preserve every entry.
