-- A PIV keyring returns a public point for a usable slot.
-- The same slot record can never produce bytes through the private-key accessor.
-- Models YubiKeyKeyring::get and YubiKeyKeyring::get_private_key
-- in crates/foundation/keyring/src/yubikey.rs.
namespace YubiKeyIdentity

-- The card exposes a public point and says whether the key was generated on it.
structure Slot where
  -- In this model the point is opaque.
  publicPoint : Nat
  -- Only card-generated P-256 keys qualify.
  eligible : Bool

-- Public lookup supplies the point when the slot qualifies.
def publicKey (slot : Slot) : Option Nat :=
  if slot.eligible then some slot.publicPoint else none

-- The private-key operation always returns an error, represented by none.
def privateKey (_slot : Slot) : Option Nat := none

-- A qualifying slot yields exactly its point and has no private export.
theorem publicOnly (slot : Slot) (eligible : slot.eligible = true) :
    publicKey slot = some slot.publicPoint ∧ privateKey slot = none := by
  -- Unfold the accessors and apply the eligibility decision.
  simp [publicKey, privateKey, eligible]

-- At startup the slot supplies an owner for NAC.
-- The caller's identity remains whatever the request authenticated.
-- Models Node::init_store_and_server in
-- crates/entry-points/cli/src/commands/start/server.rs.
def principals (owner caller : Option Nat) : Option Nat × Option Nat :=
  (owner, caller)

-- Configuring a card owner cannot supply an identity to an anonymous request.
theorem ownerIsNotCaller (owner : Nat) :
    (principals (some owner) none).2 = none := by
  -- The second result is just the incoming caller.
  rfl

end YubiKeyIdentity
