-- Rust: document/src/doc_id.rs. The optional source CID is not recoverable
-- from a public ID, so both equality and hashing use this same projection.
namespace DocKey -- Version, UUID and optional provenance.

structure Id where -- Abstract strings stand for UUIDs and CIDs.
  version : Nat
  uuid : String
  cid : Option String

def key (id : Id) := (id.version, id.uuid) -- The pair on the wire.
def parsed (id : Id) : Id := { id with cid := none } -- Either public encoding loses provenance.

theorem roundTrip (id : Id) : key (parsed id) = key id := rfl

theorem hashInput (hash : Nat × String → Nat) (id : Id) :
    hash (key (parsed id)) = hash (key id) := rfl -- Independent of the chosen hasher.

theorem exact (a b : Id) : key a = key b ↔ a.version = b.version ∧ a.uuid = b.uuid := by
  simp [key] -- No two different versions or UUIDs become the same key.

end DocKey -- No assertion about collision freedom of a hash function.
