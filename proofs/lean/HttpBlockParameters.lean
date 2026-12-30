/-!
A caller asks the HTTP node to dispatch a block request with two required query fields.
Missing fields must never reach the client or produce plain text instead of a JSON bad request.
When both are present the optional type must never become a third required field.

Rust: crates/surfaces/http/src/handlers/block.rs
`verify_signature`, `VerifySignatureParams`
-/
namespace HttpBlockParameters -- A caller asks the HTTP node to dispatch a block request with two required query fields.

def answer (cid key : Bool) : Nat × Bool × Nat := -- Observe status, a JSON error, and calls to the backend.
  if cid && key then (200, false, 1) else (400, true, 0) -- Only a complete pair reaches the client.

-- Missing the first field always returns a JSON error without dispatch.
theorem missing_cid (key : Bool) : answer false key = (400, true, 0) := rfl -- No value for the second field can rescue it.

-- Missing the second field rejects even an otherwise complete query.
theorem missing_key (cid : Bool) : answer cid false = (400, true, 0) := by -- Check both ways the first field arrives.
  cases cid <;> rfl -- Each absence has the same observable result.

-- The optional field is unnecessary to dispatch a complete pair.
theorem complete : answer true true = (200, false, 1) := rfl -- Forward once, with no extraction error.

end HttpBlockParameters -- Only a complete pair reaches the block client.
