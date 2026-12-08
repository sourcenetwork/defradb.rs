/-!
The story. When someone asks how a node reaches one of its peers, the node
looks at the connection's active path. The path may be unknown, may go
straight to the peer's address, or may go through a hub that relays the
traffic. A relayed path carries a made-up address that stands for the pair
(relay, peer): it is no place anyone can dial, so it must never be shown as
the peer's address.
What must never happen: a relayed path reported as direct, or reported with
an address.

Rust owner: crates/database/pinc/src/endpoint.rs route_path, called by
Node::connection_info.
-/
namespace PincRoutePath

-- The far end of a path: either a real address, or pinc's made-up address
-- for a relayed pair.
inductive Remote where
  -- A real address, here just a number standing for it.
  | addr (a : Nat)
  -- The synthetic address of a (relay, peer) pair.
  | relayed (a : Nat)

-- How the path reaches the peer, as reported to the caller.
inductive Path where
  -- Straight to the peer.
  | direct
  -- Through a relaying hub.
  | relay
  deriving DecidableEq

-- The classification: the reported path and the reported address.
def routePath : Option Remote → Path × Option Nat
  -- A relayed path: say relay, and show no address.
  | some (.relayed _) => (.relay, none)
  -- A real address: say direct, and show it.
  | some (.addr a) => (.direct, some a)
  -- No path known yet: say direct, with no address to show.
  | none => (.direct, none)

-- A relayed path is always reported as relay.
theorem relayed_reports_relay (a : Nat) : (routePath (some (.relayed a))).1 = .relay := by
  -- Read the first rule.
  rfl

-- A relayed path never shows an address.
theorem relayed_has_no_address (a : Nat) : (routePath (some (.relayed a))).2 = none := by
  -- Read the first rule.
  rfl

-- A real address is reported as direct, with that address.
theorem direct_reports_its_address (a : Nat) :
    routePath (some (.addr a)) = (.direct, some a) := by
  -- Read the second rule.
  rfl

-- Whatever the path, a shown address is a real one: the relay case never
-- leaks its made-up address.
theorem shown_address_is_real (r : Option Remote) (a : Nat)
    (h : (routePath r).2 = some a) : r = some (.addr a) := by
  -- Try each kind of path; only a real address can show one, and it shows itself.
  match r, h with
  | some (.addr b), h => simp [routePath] at h; simp [h]

-- A path reported as relay is a relayed one.
theorem relay_only_when_relayed (r : Option Remote)
    (h : (routePath r).1 = .relay) : ∃ a, r = some (.relayed a) := by
  -- Try each kind of path; only a relayed one is reported as relay.
  match r, h with
  | some (.relayed a), _ => exact ⟨a, rfl⟩

end PincRoutePath
