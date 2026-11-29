-- A retry registration takes a generation and reads the peer's incarnation.
-- If the batch rolls back, the single transaction uses those same values.
-- A replacement peer cannot inherit the old registration, and an older
-- registration cannot replace a newer marker.
-- Rust: scope_batch.rs Peerstore::record_prepared_steps and
-- peerstore.rs RegisterScopeMarkerAttempt::run.
namespace RetryScopeBatch

structure Observation where
  incarnation : Nat
  generation : Nat

-- On rollback, the retry runs the prepared observation even if a fresh
-- observation would carry a different incarnation or generation.
def retryObservation (prepared _fresh : Observation) : Observation :=
  prepared

def MayWrite (prepared fresh : Observation) (marker : Nat) : Prop :=
  let retry := retryObservation prepared fresh
  retry.incarnation = fresh.incarnation ∧ marker ≤ retry.generation

theorem replacementRefused (prepared fresh : Observation) (marker : Nat)
    (replaced : prepared.incarnation ≠ fresh.incarnation) :
    ¬ MayWrite prepared fresh marker :=
  fun allowed => replaced allowed.1

theorem newerMarkerPreserved (prepared fresh : Observation) (marker : Nat)
    (newer : prepared.generation < marker) : ¬ MayWrite prepared fresh marker :=
  fun allowed => Nat.not_le_of_lt newer allowed.2

end RetryScopeBatch
