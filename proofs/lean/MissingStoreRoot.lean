/-!
A node restarts between moving its original store aside and installing a copy.
It must recover the original, or stop and preserve a lone copy, never hide
either behind a new store.

Rust: crates/entry-points/defra-node/src/node_builder.rs
`open_store`
Rust: crates/engine/storage/src/backends/regolith/store.rs
`open_with_options`
Rust: crates/engine/storage/src/backends/regolith/rewrite/protocol.rs
`recover`
-/
namespace MissingStoreRoot  -- Keep startup decisions separate from other proofs.

-- Describe only the missing-root cases. An existing root uses the normal open path.
inductive Decision where  -- A missing root admits three outcomes.
  | restore | refuse | fresh  -- Restore the original, stop, or start empty.

def missing (legacy copy : Bool) : Decision :=  -- Inspect the original and copy directories.
  if legacy then .restore else if copy then .refuse else .fresh  -- The original takes priority over any unfinished copy.

-- A moved-aside original always wins, whether the copy survived or not.
theorem original (copy : Bool) : missing true copy = .restore := rfl  -- The first branch wins for either value of copy.

-- A copy alone is not evidence that all the original entries were copied.
theorem untrusted : missing false true = .refuse := rfl  -- Without the original, the copy blocks a fresh start.

-- A new store can be created exactly when neither sidecar remains.
theorem empty (legacy copy : Bool) : missing legacy copy = .fresh ↔  -- Compare the fresh decision with the on-disk evidence.
    legacy = false ∧ copy = false := by  -- Both directories must be absent.
  cases legacy <;> cases copy <;> simp [missing]  -- Check all four directory combinations.

end MissingStoreRoot  -- End the missing-root argument.
