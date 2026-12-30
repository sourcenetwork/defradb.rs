/-!
A caller registers two module lists under one explicit transform ID.
A retry succeeds without replacing the first list, even if the second differs.
Only removal frees the ID. Each number denotes one ordered module list.

Rust: crates/foundation/lens/src/store.rs
`add_with_id`, `list`, `remove`
Rust: crates/foundation/lens/src/wasm.rs
`add_with_id`, `list`, `remove`
-/
namespace ExplicitTransformId -- A caller registers two module lists under one explicit transform ID.

-- Register a list only if this ID has no listed modules.
def register (current : Option Nat) (incoming : Nat) : Option Nat := -- Keep an occupied slot.
  current.or (some incoming) -- A vacant slot takes the incoming list.

-- Replaying either the same or a different list preserves the original registration.
theorem retained (first second : Nat) : -- Both lists may have any contents.
    register (register none first) second = some first := by -- Compare the exact listed identity.
  rfl -- The first call filled the slot.

-- A new registration after removal does not resurrect the old list.
theorem reused (next : Nat) : register none next = some next := by -- Removal leaves no occupant.
  rfl -- The next list becomes visible.

end ExplicitTransformId -- The first list wins until removal; the next registration can use a different list.
