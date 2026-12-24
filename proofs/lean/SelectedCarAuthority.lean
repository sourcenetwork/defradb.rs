/-!
# SelectedCarAuthority: who may fetch a root's blocks

The story, in plain words. Before a node tells a peer about a head, it stores
a grant: this peer may fetch the blocks under this root. A grant names one
exact peer and one exact root. Native transactions order grants and
revocations; losing a cache or a subscription does not change them. The root's
document is under a policy, so a fetch is served only while the peer also
holds `share` on the document in this node's log. Losing share does not delete
the grant: the root is served again once the share comes back.

What must never happen:
* a revoked scope is served (`revoked_denied`);
* revoking one scope takes another away (`other_preserved`);
* one grant serves another peer or root (`exact_scope`);
* a peer without share is served (`unshared_not_served`);
* losing share deletes a grant, so getting it back serves nothing
  (`share_regained_serves`).

Rust: `crates/engine/storage/src/stores/peerstore/selected_car.rs`;
`root_still_sent` and `filter_car_response_blocks` in
`crates/database/p2p/src/sync/coordinator/event_handler/car.rs`.
-/
namespace SelectedCarAuthority
-- A scope is the authenticated transport peer and the exact root CID.
abbrev Scope := Nat × Nat
-- A grant covers a fetch of exactly that pair, not either half alone.
def allows (grants : List Scope) (peer root : Nat) : Prop := (peer, root) ∈ grants
-- A revocation removes every stored copy of the requested pair, and only it.
def revoke (grants : List Scope) (scope : Scope) : List Scope := grants.filter (· != scope)
-- A fetch is served when a grant covers it and the peer holds share now.
def serves (grants : List Scope) (shared : Bool) (peer root : Nat) : Prop :=
  allows grants peer root ∧ shared = true

-- Promise: a revoked scope is left in no grant.
theorem revoked_denied (grants : List Scope) (scope : Scope) :
    scope ∉ revoke grants scope := by
  -- Filtering drops exactly this pair.
  simp [revoke]
-- Promise: revoking one scope leaves every other scope as it was.
theorem other_preserved (grants : List Scope) (scope other : Scope) (h : other ≠ scope) :
    other ∈ revoke grants scope ↔ other ∈ grants := by
  -- The other pair passes the exact comparison.
  simp [revoke, h]
-- Promise: one exact grant covers no other peer or root.
theorem exact_scope (scope other : Scope) (h : other ≠ scope) : other ∉ [scope] := by
  -- Being in a one-element list means being equal to its element.
  simp [h]
-- Promise: a peer that holds no share is served nothing, whatever it was granted.
theorem unshared_not_served (grants : List Scope) (peer root : Nat) :
    ¬ serves grants false peer root := by
  -- The share half of `serves` is false.
  simp [serves]
-- Promise: share taken away and given back serves the same grants again,
-- because nothing about share touches the grants.
theorem share_regained_serves (grants : List Scope) (peer root : Nat)
    (h : allows grants peer root) : serves grants true peer root := by
  -- The grant is still there, and the share is back.
  exact ⟨h, rfl⟩
end SelectedCarAuthority
