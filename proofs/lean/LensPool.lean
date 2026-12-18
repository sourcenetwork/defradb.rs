/-!
A call may use a private pool only when its allocation plan fits and its
allocator cannot re-enter the host. Otherwise it uses the existing allocator.
An exclusive lease reserves one instance and two stacks; it never rejects input.
Rust owners: crates/foundation/lens/src/engine/pool/mod.rs PoolLeases::claim;
crates/foundation/lens/src/engine/pool/eligibility.rs eligible;
crates/foundation/lens/src/engine/call/stream.rs start.
Wasmtime's allocator implementation is an external boundary, checked with real modules.
-/
namespace LensPool

-- These independent facts must all be established before using a pool.
def choose (permit fits supported free : Bool) : Bool := permit && fits && supported && free

-- A failed proof selects on-demand; it does not reject the module.
theorem unsupported_falls_back (p f available : Bool) : choose p f false available = false := by
  cases p <;> cases f <;> cases available <;> decide -- Exhaust the admission facts.

-- An occupied pool cannot serialize another caller behind its owner.
theorem busy_falls_back (p f supported : Bool) : choose p f supported false = false := by
  cases p <;> cases f <;> cases supported <;> decide -- It selects the other allocator.

-- A streaming call holds no permit and never takes a private pool.
theorem stream_falls_back (f s available : Bool) : choose false f s available = false := by
  rfl -- The first necessary fact is absent.

-- One outer transform stack and one host-to-allocator stack fit exactly.
theorem two_stacks (outer nested : Nat) (o : outer ≤ 1) (n : nested ≤ 1) :
    outer + nested ≤ 2 := by
  omega -- There is no host re-entry from the nested allocator.

-- A certificate contains all possible direct and indirect call edges.
def Closed (edge : Nat → Nat → Prop) (allowed : Nat → Prop) : Prop :=
  ∀ a b, allowed a → edge a b → allowed b -- Each successor remains in the certificate.

-- Reachability includes the allocator itself and all chains of guest calls.
inductive Reach (edge : Nat → Nat → Prop) (root : Nat) : Nat → Prop where
  | root : Reach edge root root -- Begin at the exported allocator.
  | step {a b} : Reach edge root a → edge a b → Reach edge root b -- Follow a call edge.

-- A closed host-free certificate rules out host re-entry at every call depth.
theorem no_host_reentry (edge : Nat → Nat → Prop) (allowed host : Nat → Prop)
    (closed : Closed edge allowed) (root : Nat) (entry : allowed root)
    (guestOnly : ∀ n, allowed n → ¬ host n) (n : Nat) (reachable : Reach edge root n) :
    ¬ host n := by
  apply guestOnly n -- It suffices to show the reached function is in the certificate.
  induction reachable with
  | root => exact entry -- The allocator was included initially.
  | step _ callEdge previous => exact closed _ _ previous callEdge -- Closure follows every edge.

-- Table growth cannot observe a smaller maximum than the module declares.
theorem table_bound (declared pool grown : Nat) (fits : declared ≤ pool)
    (within : grown ≤ declared) : grown ≤ pool := by
  omega -- Every legal growth stays within the pool's capacity.

-- Registration reserves a slot only when the fixed cache limit has room.
def reserve (used limit : Nat) : Nat := if used < limit then used + 1 else used

-- A successful or refused reservation never grows the cache past its limit.
theorem bounded_cache (used limit : Nat) (bounded : used ≤ limit) :
    reserve used limit ≤ limit := by
  unfold reserve -- Expose the single comparison used by admission.
  split <;> omega -- The increment fits, and refusal changes nothing.

-- One buffered document and one terminal signal need at most two ready permits.
theorem feed_ready_bound (documents ending : Nat) (d : documents ≤ 1) (e : ending ≤ 1) :
    documents + ending ≤ 2 := by
  omega -- The source queue holds one document and closes only once.

end LensPool
