/-!
The story. When someone asks how a node reaches one of its peers, the node
looks at the connection's active path. The path may be unknown, may go
straight to the peer's address, may go through a hub that relays the
traffic, or may run over a local link (a radio channel to a nearby device).
A relayed path carries a made-up address that stands for the pair (relay,
peer): it is no place anyone can dial, so it must never be shown as the
peer's address. A local link is named by a made-up address of the same
kind, whose relay is this host's own, the one relay no hub ever is.
What must never happen: a relayed path reported as direct or as a link, a
link reported as relayed, or either reported with an address.

Rust owner: crates/database/pinc/src/endpoint.rs route_path, called by
Node::connection_info; a link's address is
crates/database/pinc/src/local_link/addr.rs LinkAddr::to_socket, which
LinkAddr::is_link reads back.
-/
namespace PincRoutePath

-- The relay number pinc keeps for this host's own relay role: a local link's
-- address names it (LOCAL_RELAY in local_link/addr.rs), and no hub has it.
def localRelay : Nat := 0xFE

-- The far end of a path: either a real address, or pinc's made-up address
-- for a relayed pair.
inductive Remote where
  -- A real address, here just a number standing for it.
  | addr (a : Nat)
  -- The synthetic address of a (relay, peer) pair: the relay's number, and
  -- a number standing for the rest.
  | relayed (relay : Nat) (a : Nat)

-- How the path reaches the peer, as reported to the caller.
inductive Path where
  -- Straight to the peer.
  | direct
  -- Through a relaying hub.
  | relay
  -- Over a local link.
  | link
  deriving DecidableEq

-- The classification: the reported path and the reported address.
def routePath : Option Remote → Path × Option Nat
  -- A synthetic address whose relay is this host's own is a local link, so it
  -- is told apart first: say link, and show no address. Any other synthetic
  -- address is a hub's: say relay, and show no address.
  | some (.relayed r _) => if r = localRelay then (.link, none) else (.relay, none)
  -- A real address: say direct, and show it.
  | some (.addr a) => (.direct, some a)
  -- No path known yet: say direct, with no address to show.
  | none => (.direct, none)

-- A path a hub relays is always reported as relay.
theorem relayed_reports_relay (r a : Nat) (hr : r ≠ localRelay) :
    (routePath (some (.relayed r a))).1 = .relay := by
  -- Its relay is not this host's own, so the second branch of the first rule applies.
  simp [routePath, hr]

-- A path over a local link is always reported as link.
theorem link_reports_link (a : Nat) :
    (routePath (some (.relayed localRelay a))).1 = .link := by
  -- Its relay is this host's own, so the first branch of the first rule applies.
  simp [routePath]

-- A synthetic address, a hub's or a link's, never shows an address.
theorem relayed_has_no_address (r a : Nat) : (routePath (some (.relayed r a))).2 = none := by
  -- Both branches of the first rule show none.
  by_cases hr : r = localRelay <;> simp [routePath, hr]

-- A real address is reported as direct, with that address.
theorem direct_reports_its_address (a : Nat) :
    routePath (some (.addr a)) = (.direct, some a) := by
  -- Read the second rule.
  rfl

-- Whatever the path, a shown address is a real one: neither a relay nor a
-- link leaks its made-up address.
theorem shown_address_is_real (r : Option Remote) (a : Nat)
    (h : (routePath r).2 = some a) : r = some (.addr a) := by
  -- Try each kind of path; only a real address shows one, and it shows itself.
  match r with
  | some (.addr b) => simp [routePath] at h; simp [h]
  | some (.relayed x y) => by_cases hx : x = localRelay <;> simp [routePath, hx] at h
  | none => simp [routePath] at h

-- A path reported as relay is one a hub relays, never a local link.
theorem relay_only_when_relayed (r : Option Remote)
    (h : (routePath r).1 = .relay) : ∃ x a, x ≠ localRelay ∧ r = some (.relayed x a) := by
  -- Try each kind of path; only a synthetic address with another relay than
  -- this host's own is reported as relay.
  match r with
  | some (.relayed x a) =>
    by_cases hx : x = localRelay
    · simp [routePath, hx] at h
    · exact ⟨x, a, hx, rfl⟩
  | some (.addr b) => simp [routePath] at h
  | none => simp [routePath] at h

-- A path reported as link runs over a local link.
theorem link_only_over_a_link (r : Option Remote)
    (h : (routePath r).1 = .link) : ∃ a, r = some (.relayed localRelay a) := by
  -- Try each kind of path; only a synthetic address with this host's own
  -- relay is reported as link.
  match r with
  | some (.relayed x a) =>
    by_cases hx : x = localRelay
    · exact ⟨a, by simp [hx]⟩
    · simp [routePath, hx] at h
  | some (.addr b) => simp [routePath] at h
  | none => simp [routePath] at h

end PincRoutePath
