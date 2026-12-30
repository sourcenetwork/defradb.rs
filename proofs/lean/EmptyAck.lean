/-!
A peer acknowledges a document or collection, directly or in a batch. When
both IDs are empty the acknowledgment must never write heads or change the
peer clock. It still has a position in every batch, even on isolated replay.

Rust: crates/engine/storage/src/stores/peerstore.rs Peerstore::complete_scope, Peerstore::complete_marker_attempt
Rust: crates/engine/storage/src/stores/peerstore/scope_batch.rs Peerstore::scope_step, Step::apply
-/
namespace EmptyAck -- Represent the presence of each ID separately from the generation.

def prepare (doc collection : Bool) (gen : Option Nat) : Option (Option Nat) := -- An absent operation is not an unfenced operation.
  if doc || collection then some gen else none -- Only a real scope reaches the writer.

-- Empty acknowledgments are always skipped, with or without a generation.
theorem skipped (gen : Option Nat) : prepare false false gen = none := by -- No marker or clock can be changed.
  rfl -- Neither ID supplies a scope.

-- A collection alone is a valid target and keeps its generation.
theorem collection (gen : Option Nat) : prepare false true gen = some gen := by -- Do not mistake an absent document for an absent scope.
  rfl -- The collection ID is present.

def complete (run : Option Nat → Bool) (step : Option (Option Nat)) : Bool := -- Direct and replayed steps use the same decision.
  match step with -- Only an actual attempt may call the writer.
  | none => false -- A skipped record has its own result.
  | some gen => run gen -- Preserve the result of a valid acknowledgment.

-- A batch keeps a skipped completion in its own position without invoking the writer.
theorem position (run : Option Nat → Bool) (gen : Option Nat) (rest : List (Option (Option Nat))) : -- Allow arbitrary later results.
    (prepare false false gen :: rest).map (complete run) = false :: rest.map (complete run) := by -- The empty record contributes false.
  rfl -- Mapping the remaining steps is unchanged.

end EmptyAck -- The real peer test checks stored heads and retry bytes.
