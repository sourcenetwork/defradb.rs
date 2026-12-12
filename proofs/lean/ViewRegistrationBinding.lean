/-!
The application names an attempt and the worker names a signed submission.
A receipt that matches only one is not sufficient, nor is a voided receipt.
Rust: crates/engine/vera/src/vera_rs/provider/bound_registration.rs VeraRsProvider::{lookup_bound_registration, resolve_bound_registration}; crates/engine/vera/src/vera_rs/worker.rs NativeWorker::bound_preparation; crates/engine/vera/src/vera_rs/follow/chain.rs ProviderChain::admitted.
-/

namespace ViewRegistrationBinding

-- These are distinct names even when the command bytes match.
structure Binding where
  attempt : Nat
  submission : Nat
  block : Nat

-- The current term has to admit the receipt in addition to both names.
def accepts (expected actual : Binding) (admitted : Bool) : Bool :=
  (expected.attempt == actual.attempt) &&
  (expected.submission == actual.submission) &&
  (expected.block == actual.block) && admitted

-- A settled receipt belongs to this attempt and submission in the current term.
theorem exactAdmitted (expected actual : Binding) (admitted : Bool)
    (h : accepts expected actual admitted = true) :
    ((expected.attempt = actual.attempt ∧
      expected.submission = actual.submission) ∧ expected.block = actual.block) ∧
      admitted = true := by
  -- A true conjunction gives all four checks.
  simpa [accepts, Bool.and_eq_true] using h

end ViewRegistrationBinding
