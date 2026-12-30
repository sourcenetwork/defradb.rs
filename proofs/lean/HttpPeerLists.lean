/-!
An HTTP caller submits a list for one of six peer operations.
Malformed syntax or shape must never reach a service or lose the JSON bad request.
Valid lists must never be dropped or misrouted. Size and media type errors must never become shape errors.

Rust: crates/surfaces/http/src/handlers/p2p/mod.rs
`PeerList`, `from_request`
-/
namespace HttpPeerLists -- An HTTP caller submits a list for one of six peer operations.

inductive Input where -- Distinguish the outcomes of decoding a string list.
  | valid | syntax | shape | large | media -- Transport refusals are not JSON errors.

def route (op : Nat) : Input → Nat × Bool × Option Nat -- Return status, JSON error indicator and called operation.
  | .valid => (200, false, some op) -- Only a decoded list reaches the requested service.
  | .syntax | .shape => (400, true, none) -- Syntax and data errors have one bad-request contract.
  | .large => (413, false, none) -- Respect the separate size limit.
  | .media => (415, false, none) -- Keep unsupported media types distinct.

-- Successful decoding preserves the requested operation.
theorem dispatch (op : Nat) : route op .valid = (200, false, some op) := rfl -- The adapter cannot change the destination.

-- Both malformed inputs get the same JSON error without dispatch.
theorem malformed (op : Nat) : route op .syntax = (400, true, none) ∧ route op .shape = (400, true, none) := -- Check both forms of refusal.
  ⟨rfl, rfl⟩ -- Neither refusal can call a peer service.

-- Size and media type remain separate refusals.
theorem transport (op : Nat) : route op .large = (413, false, none) ∧ route op .media = (415, false, none) := -- Keep both codes visible.
  ⟨rfl, rfl⟩ -- Neither case dispatches a list.

end HttpPeerLists -- Only a valid string list invokes the requested operation.
