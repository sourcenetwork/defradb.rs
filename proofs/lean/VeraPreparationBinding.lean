-- The worker checks each part of the local binding after a reopen. The
-- application ID is separate from the request bytes: two byte-identical
-- requests can be different attempts. Models worker/preparation_binding.rs.
namespace VeraPreparationBinding

-- Natural numbers stand for exact identities and exact byte strings.
structure Binding where
  attempt : Nat
  worker : Nat
  deployment : Nat
  sequence : Nat
  target : Nat
  calldata : Nat
  deriving DecidableEq

-- A reservation only belongs to a caller whose complete binding agrees.
def accepts (stored supplied : Binding) : Bool :=
  decide (stored = supplied)

-- Equal calldata cannot make two different attempts own the same slot.
theorem no_alias (stored supplied : Binding)
    (h : accepts stored supplied = true) :
    stored.attempt = supplied.attempt := by
  exact congrArg Binding.attempt (of_decide_eq_true h)

-- A reset signer cannot inherit the previous signer's reservation.
theorem same_worker (stored supplied : Binding)
    (h : accepts stored supplied = true) :
    stored.worker = supplied.worker := by
  exact congrArg Binding.worker (of_decide_eq_true h)

-- Hash input is a fixed domain prefix, the 20-byte address, and the remaining calldata.
def requestBytes (domain target calldata : List UInt8) : List UInt8 :=
  domain ++ (target ++ calldata)

-- The address boundary is unambiguous, so an equal encoding has equal inputs.
theorem request_encoding_injective (domain target target' calldata calldata' : List UInt8)
    (width : target.length = 20) (width' : target'.length = 20)
    (same : requestBytes domain target calldata = requestBytes domain target' calldata') :
    target = target' ∧ calldata = calldata' := by
  -- Remove the common domain, then split at the fixed address width.
  have payload : target ++ calldata = target' ++ calldata' := List.append_cancel_left same
  have leftTarget : (target ++ calldata).take 20 = target := by
    simpa only [width] using List.take_left target calldata
  have rightTarget : (target' ++ calldata').take 20 = target' := by
    simpa only [width'] using List.take_left target' calldata'
  have leftData : (target ++ calldata).drop 20 = calldata := by
    simpa only [width] using List.drop_left target calldata
  have rightData : (target' ++ calldata').drop 20 = calldata' := by
    simpa only [width'] using List.drop_left target' calldata'
  exact ⟨leftTarget.symm.trans ((congrArg (List.take 20) payload).trans rightTarget),
    leftData.symm.trans ((congrArg (List.drop 20) payload).trans rightData)⟩

-- A matching digest binds the exact request if the two encodings do not
-- collide. This is an explicit cryptographic assumption for the compared
-- pair, not a claim that fixed-width Keccak is injective over all requests.
theorem digest_binds_request (hash : List UInt8 → List UInt8)
    (domain target target' calldata calldata' : List UInt8)
    (width : target.length = 20) (width' : target'.length = 20)
    (noCollision :
      hash (requestBytes domain target calldata) = hash (requestBytes domain target' calldata') →
        requestBytes domain target calldata = requestBytes domain target' calldata')
    (same : hash (requestBytes domain target calldata) = hash (requestBytes domain target' calldata')) :
    target = target' ∧ calldata = calldata' :=
  request_encoding_injective domain target target' calldata calldata' width width' (noCollision same)

end VeraPreparationBinding
