-- A PIV keyring exposes a public point for a usable slot through public_key.
-- The same slot can never produce bytes through either export accessor.
-- Models YubiKeyKeyring::get, get_private_key and public_key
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

-- The export accessor always returns an error, represented by none.
def storedKey (_slot : Slot) : Option Nat := none

-- The private-key accessor always returns an error, represented by none.
def privateKey (_slot : Slot) : Option Nat := none

-- A qualifying slot yields exactly its point through public_key and no export.
theorem publicOnly (slot : Slot) (eligible : slot.eligible = true) :
    publicKey slot = some slot.publicPoint ∧
      storedKey slot = none ∧ privateKey slot = none := by
  -- Unfold the accessors and apply the eligibility decision.
  simp [publicKey, storedKey, privateKey, eligible]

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

-- The fewest PIN retries a signature may start with, as `PIN_RETRY_FLOOR`.
def pinRetryFloor : Nat := 2

-- Whether a signature may send its PIN with `retries` left, as
-- `check_pin_retries` decides it.
def mayVerifyPin (retries : Nat) : Prop :=
  retries >= pinRetryFloor

-- A signature with one retry left never sends the PIN, and one with two does:
-- the card blocks at zero, and unblocking needs the PUK and an operator.
-- Models `check_pin_retries` in crates/foundation/keyring/src/yubikey.rs.
theorem lastRetryIsKept :
    ¬ mayVerifyPin 0 ∧ ¬ mayVerifyPin 1 ∧ mayVerifyPin 2 := by
  -- The floor is 2, so only 2 and above may verify.
  unfold mayVerifyPin pinRetryFloor
  decide

-- The retries a card has left after a wrong PIN, given the retries it reported.
def afterWrongPin (retries : Nat) : Nat :=
  retries - 1

-- A signature that may start leaves the card unblocked after one wrong PIN:
-- with two or more retries, spending one leaves at least one.
theorem aPermittedSignatureLeavesRetries (retries : Nat) (permitted : mayVerifyPin retries) :
    afterWrongPin retries + 1 = retries ∧ afterWrongPin retries ≥ 1 := by
  -- `mayVerifyPin` is `retries ≥ 2`, so there is one to spare.
  unfold mayVerifyPin pinRetryFloor at permitted
  have atLeastTwo : retries ≥ 2 := by omega
  unfold afterWrongPin
  omega

-- A Unix descriptor has a kind, link count, and owner. See open_claim in
-- crates/foundation/keyring/src/yubikey/claim.rs.
structure Claim where
  regular : Bool -- An ordinary file, not a FIFO or directory.
  links : Nat -- The number of names for the inode.
  uid : Nat -- The account controlling the file.

-- The opener accepts its own file or a root-provisioned shared lock.
def accepts (c : Claim) (uid : Nat) : Prop :=
  c.regular = true ∧ c.links = 1 ∧ (c.uid = uid ∨ c.uid = 0)

-- A single file accepted by two different accounts has to be root-owned.
theorem sharedClaimOwner (c : Claim) (a b : Nat) (distinct : a ≠ b)
    (left : accepts c a) (right : accepts c b) : c.uid = 0 := by
  -- The two callers cannot both be the same non-root owner.
  rcases left.2.2 with ha | root
  · rcases right.2.2 with hb | root
    · exact (distinct (ha.symm.trans hb)).elim
    · exact root
  · exact root

-- A card owner and an absent principal are different startup states.
-- Models refuse_vera_for_a_card_owner in CLI commands/start/mod.rs.
def refuseCard (owner : Option Nat) (vera : Bool) : Bool :=
  owner.isSome && vera -- Only a configured card can trigger this refusal.

-- Without a card, validation belongs to the selected software backend.
theorem noCardNoRefusal (vera : Bool) : refuseCard none vera = false := by
  simp [refuseCard] -- Neither Vera mode nor local mode has a card.

end YubiKeyIdentity
