/-!
A management client lists replication predicates and reconstructs them from the wire response.
A listing must never drop a sibling operator or field, regardless of insertion order.
It must never abandon the legacy shape when a single equality is the entire predicate.

Rust: crates/surfaces/p2p-adapter/src/lib.rs
`p2p_filter_to_http`
-/
namespace ReplicatorPredicateShape -- A management client lists replication predicates and reconstructs them from the wire response.

structure Predicate where -- Record presence of an equality and other conditions separately.
  equality : Bool -- Whether the first field has an equality test.
  sibling : Bool -- Whether another operator narrows the same field.
  second : Bool -- Whether another field must also match.

inductive Listing where -- There are two shapes the reader can receive.
  | legacy -- Express just the single equality.
  | rich (p : Predicate) -- Preserve the complete input unchanged.

def encode (p : Predicate) : Listing := -- Use the short form only when it loses no condition.
  if p.equality && !p.sibling && !p.second then .legacy else .rich p -- The decision does not depend on iteration order.

def decode : Listing → Predicate -- Recover what the replicator will match.
  | .legacy => ⟨true, false, false⟩ -- There can only be one equality here.
  | .rich p => p -- The reader receives every condition.

-- No combination of sibling operators and fields is lost in transit.
theorem round_trip (e s f : Bool) : decode (encode ⟨e, s, f⟩) = ⟨e, s, f⟩ := by -- Inspect all combinations.
  cases e <;> cases s <;> cases f <;> rfl -- Each decoded predicate is the original one.

-- A single equality retains its existing representation.
theorem compatible : encode ⟨true, false, false⟩ = .legacy := rfl -- The shortcut is still used.

end ReplicatorPredicateShape -- A listing preserves every condition and keeps single equalities compact.
