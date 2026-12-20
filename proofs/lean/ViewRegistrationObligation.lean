/-!
A registration ledger stores an answer only for the fact its evidence names.
A batch error does not change whether a single item was proved created or
remains unconfirmed. Rust: `ExternalDocumentAcp::register_batch_with_recovery`.
-/

namespace ViewRegistrationObligation

-- Evidence says the item applied, did not apply, or has no attributable answer.
inductive Evidence where
  | created
  | notApplied
  | unattributed

-- None leaves the intent intact; Some is a settled provider answer.
def ledgerAnswer : Evidence → Option Bool
  | .created => some true
  | .notApplied => some false
  | .unattributed => none

-- A confirmed creation does not consult a batch's failure index.
theorem createdConfirms : ledgerAnswer .created = some true := by
  -- Creation is affirmative evidence for this item.
  rfl

-- A missing attribution never settles the provider intent.
theorem unattributedStaysPending : ledgerAnswer .unattributed = none := by
  -- The missing-evidence branch has no settled answer.
  rfl

-- A receipt from an older request with the same commands is not this receipt.
def certifiesCreation (expected actual : Nat) (succeeded : Bool) : Bool :=
  (expected == actual) && succeeded

-- Evidence requires the exact attempt ID and a successful execution.
theorem exactSuccessfulReceipt (expected actual : Nat) (succeeded : Bool)
    (h : certifiesCreation expected actual succeeded = true) :
    expected = actual ∧ succeeded = true := by
  -- Both tests in the certificate gate must have passed.
  simpa [certifiesCreation, Bool.and_eq_true] using h

end ViewRegistrationObligation
