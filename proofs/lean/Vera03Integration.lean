/-!
Signature-level lemmas for the Vera 0.3 integration surface. They model the
types and transitions the Rust functions name; they are not proofs of the Rust
implementation, which is bound by the tests in `proofs/src/registry/`.
-/
-- BLS and hybrid envelopes wrap the same policy creation request.
-- A wrapper must not change its pending classification. Publishing an accepted
-- term is monotonic, and refreshing evidence does not create a finalized block.
-- Rust: crates/engine/vera/src/vera_rs/provider/create_policy.rs pending_policy_create;
-- crates/engine/vera-embedded/src/host/finality.rs HomeFinality::refresh_terms;
-- crates/engine/vera/src/vera_rs/provider/verified.rs WallPace::fresh.
namespace Vera03Integration
-- Only the envelope differs; the request's policy identifier is unchanged.
inductive Envelope where
  | bls (policy : Nat)
  | hybrid (policy : Nat)
-- Decode the envelope before comparing its policy to the requested identifier.
def pending (wire : Envelope) (asked : Nat) : Bool :=
  match wire with
  | .bls policy | .hybrid policy => policy == asked
-- Hybrid creates remain pending under exactly the same ID as BLS creates.
theorem hybrid_preserves_pending (policy asked : Nat) :
    pending (.hybrid policy) asked = pending (.bls policy) asked := rfl
-- A retained hybrid create is pending for its own policy.
theorem own_hybrid_is_pending (policy : Nat) : pending (.hybrid policy) policy = true := by
  simp [pending]
-- Publication retains the later of the accepted term and the current term.
def publish (current accepted : Nat) : Nat := max current accepted
-- Publishing an accepted term never loses an already published later one.
theorem publication_never_regresses (current accepted : Nat) : current ≤ publish current accepted :=
  Nat.le_max_left current accepted
-- The accepted term is included after publication.
theorem accepted_is_published (current accepted : Nat) : accepted ≤ publish current accepted :=
  Nat.le_max_right current accepted
-- Evidence refresh changes freshness, not finalized height.
def refresh (height : Nat) : Nat × Bool := (height, true)
-- A local refresh produces no finalized empty block.
theorem refresh_keeps_height (height : Nat) : (refresh height).1 = height := rfl
-- A published schedule is returned only when its accepted terms are known.
def trusted (known : Bool) (term : Nat) : Option Nat := if known then some term else none
-- A read failure never turns the older schedule into trusted current terms.
theorem unknown_terms_refused (term : Nat) : trusted false term = none := rfl
-- HostedNode.switch keeps the receipt and address independent of trust publication.
def settleCommitted {α β : Type} (receipt : α) (bound : β) (known : Bool) (term : Nat) :=
  (receipt, bound, trusted known term) -- Only trust depends on the terms read.
-- A failed read preserves both observations and withholds the schedule.
theorem committed_survives_unreadable {α β : Type} (receipt : α) (bound : β) (term : Nat) :
    settleCommitted receipt bound false term = (receipt, bound, none) := rfl
end Vera03Integration
