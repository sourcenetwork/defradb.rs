/-!
The story. A node serves CAR files to peers catching up on its history, but
only `capacity` serves run at once: that is the serve lane. A request that
finds the lane full waits in a waiting room no larger than the lane, unless
the room (or its peer's share of it) is full, and then it is answered busy.
A finished serve hands its slot straight to a waiting request. A waiting
request whose deadline passes leaves the room and is answered busy. When a
serve finishes while some waiting requests are already past their deadline,
those leave the room first, and the slot goes to one that is still in time.

What this file promises: whatever happens, the lane never counts more serves
than it has slots, the room never holds more than its bound, and no request
waits while a slot is free. TLA+ (`proofs/tla/CarServeAdmission.tla`) checks
the races between peers and which peer a freed slot goes to.

Rust owner: crates/database/p2p/src/sync/car_serve_admission.rs
ServeAdmission::offer, ServeAdmission::release, ServeAdmission::pop_expired.
-/

namespace CarServeAdmission

-- The lane as counts: its slots, the serves running, the requests waiting.
structure Lane where
  -- How many serves may run at once (`capacity`, at least one in Rust).
  capacity : Nat
  -- How many serves run now (`active_total`).
  active : Nat
  -- How many requests wait in the room (`waiting.len()`).
  waiting : Nat

-- A lane is healthy when it runs no more than its slots, its room holds no
-- more than the lane has slots, and a request waits only while all slots run.
def Lane.Healthy (l : Lane) : Prop :=
  l.active ≤ l.capacity ∧ l.waiting ≤ l.capacity ∧ (0 < l.waiting → l.active = l.capacity)

-- What became of an offered request (`ServeOffer`).
inductive Offer where
  -- Served at once.
  | admitted
  -- Waiting in the room.
  | waiting
  -- Answered busy.
  | shed
  deriving DecidableEq

-- Offer a request. `peerHasShare` says whether its peer has a place left in
-- its quarter of the room. A free slot serves it; otherwise it waits if the
-- room and its peer's share have space; otherwise it is shed.
def offer (l : Lane) (peerHasShare : Bool) : Offer × Lane :=
  if l.active < l.capacity then (.admitted, { l with active := l.active + 1 })
  else if l.waiting < l.capacity ∧ peerHasShare = true then
    (.waiting, { l with waiting := l.waiting + 1 })
  else (.shed, l)

-- A serve ends. With a request waiting, the slot passes to it (the result is
-- `true`, and the running count stays); otherwise the slot is just returned.
def release (l : Lane) : Bool × Lane :=
  if 0 < l.waiting then (true, { l with waiting := l.waiting - 1 })
  else (false, { l with active := l.active - 1 })

-- A waiting request's deadline passes: it leaves the room.
def expire (l : Lane) : Lane := { l with waiting := l.waiting - 1 }

-- An empty lane is healthy.
theorem empty_healthy (c : Nat) : (Lane.mk c 0 0).Healthy := by
  simp [Lane.Healthy]

-- Offering a request keeps a healthy lane healthy.
theorem offer_healthy (l : Lane) (s : Bool) (h : l.Healthy) : (offer l s).2.Healthy := by
  obtain ⟨ha, hw, hf⟩ := h
  unfold offer
  split
  · -- A free slot: it is taken, so no request can be waiting beside it.
    refine ⟨by simp; omega, by simpa using hw, ?_⟩
    intro hpos
    have := hf (by simpa using hpos)
    simp; omega
  · split
    · -- The lane is full: the request joins a room that had space.
      refine ⟨by simpa using ha, by simp; omega, ?_⟩
      intro _
      simp; omega
    · -- Shed: nothing changes.
      exact ⟨ha, hw, hf⟩

-- A request waits only when every slot is running.
theorem offer_waits_only_when_full (l : Lane) (s : Bool) (h : l.Healthy)
    (hw : (offer l s).1 = .waiting) : l.active = l.capacity := by
  obtain ⟨ha, _, _⟩ := h
  unfold offer at hw
  split at hw
  · simp at hw
  · omega

-- A request that finds a free slot is always served at once.
theorem offer_admits_when_free (l : Lane) (s : Bool) (free : l.active < l.capacity) :
    (offer l s).1 = .admitted := by
  simp [offer, free]

-- A request is shed only when the lane is full and the room, or its peer's
-- share of the room, is full too.
theorem offer_sheds_only_when_room_full (l : Lane) (s : Bool)
    (hs : (offer l s).1 = .shed) :
    l.capacity ≤ l.active ∧ (l.capacity ≤ l.waiting ∨ s = false) := by
  unfold offer at hs
  split at hs
  · simp at hs
  · split at hs
    · simp at hs
    · rename_i full room
      refine ⟨by omega, ?_⟩
      cases s <;> simp_all <;> omega

-- Ending a serve keeps a healthy lane healthy.
theorem release_healthy (l : Lane) (h : l.Healthy) : (release l).2.Healthy := by
  obtain ⟨ha, hw, hf⟩ := h
  unfold release
  split
  · -- The slot passes to a waiting request: the lane stays full.
    rename_i hpos
    have full := hf hpos
    exact ⟨by simpa using ha, by simp; omega, fun _ => by simpa using full⟩
  · -- Nobody waits: the slot is returned and the room stays empty.
    rename_i hnone
    refine ⟨by simp; omega, by simp; omega, ?_⟩
    intro hpos
    simp at hpos
    omega

-- A freed slot never sits idle while a request waits.
theorem release_grants_a_waiter (l : Lane) (waiting : 0 < l.waiting) :
    (release l).1 = true := by
  simp [release, waiting]

-- A waiting request whose deadline passes keeps a healthy lane healthy.
theorem expire_healthy (l : Lane) (h : l.Healthy) : (expire l).Healthy := by
  obtain ⟨ha, hw, hf⟩ := h
  refine ⟨by simpa [expire] using ha, by simp [expire]; omega, ?_⟩
  intro hpos
  simp [expire] at hpos ⊢
  exact hf (by omega)

-- `late` of the waiting requests are past their deadline: they leave the room.
def expireLate (l : Lane) (late : Nat) : Lane := { l with waiting := l.waiting - late }

-- A serve ends while `late` of the waiting requests are past their deadline
-- (`ServeAdmission::release`): they leave the room, then the slot is released.
def releaseAt (l : Lane) (late : Nat) : Bool × Lane := release (expireLate l late)

-- Clearing the late requests keeps a healthy lane healthy.
theorem expireLate_healthy (l : Lane) (late : Nat) (h : l.Healthy) :
    (expireLate l late).Healthy := by
  obtain ⟨ha, hw, hf⟩ := h
  refine ⟨ha, Nat.le_trans (Nat.sub_le _ _) hw, ?_⟩
  intro hpos
  have pos : 0 < l.waiting - late := hpos
  exact hf (by omega)

-- Ending a serve while some waiting requests are late keeps a healthy lane
-- healthy: no request is left waiting beside the freed slot.
theorem releaseAt_healthy (l : Lane) (late : Nat) (h : l.Healthy) :
    (releaseAt l late).2.Healthy :=
  release_healthy _ (expireLate_healthy l late h)

-- The freed slot is handed on when a request still in time waits.
theorem releaseAt_grants_a_live_waiter (l : Lane) (late : Nat) (live : late < l.waiting) :
    (releaseAt l late).1 = true := by
  have pos : 0 < (expireLate l late).waiting := by
    show 0 < l.waiting - late
    omega
  exact release_grants_a_waiter _ pos

-- The freed slot is never handed to a request past its deadline: with only
-- late requests waiting, it is returned.
theorem releaseAt_grants_no_late_waiter (l : Lane) (late : Nat) (none : l.waiting ≤ late) :
    (releaseAt l late).1 = false := by
  have empty : ¬ 0 < (expireLate l late).waiting := by
    show ¬ 0 < l.waiting - late
    omega
  simp [releaseAt, release, empty]

-- A protected block has two facts that decide whether a peer may receive it:
-- whether the block is protected, and whether the peer's identity may read it.
structure Delivery where
  -- Whether the block belongs to a document under an access policy.
  isProtected : Bool
  -- Whether the receiving identity passes the document read decision.
  mayRead : Bool
  -- Whether the block has already been delivered.
  delivered : Bool

-- Deliver one protected-aware block. An unprotected block or a readable peer
-- receives it; a protected block is withheld from a peer that cannot read it.
-- This is the common rule behind both head pushes and CAR descendant serving.
def deliver (d : Delivery) : Delivery :=
  if d.delivered then d
  else if d.isProtected && !d.mayRead then d
  else { d with delivered := true }

-- A protected block is never handed to a peer that cannot read it: withholding
-- preserves the peer's previous delivery state.
theorem deliver_refuses_non_reader (d : Delivery) (is_protected : d.isProtected = true)
    (nonreader : d.mayRead = false) : (deliver d).delivered = d.delivered := by
  -- Simplify the delivery guard with both facts.
  simp [deliver, is_protected, nonreader]

-- A peer that may read the document receives a protected block.
theorem deliver_admits_reader (d : Delivery) (reader : d.mayRead = true) :
    (deliver d).delivered = true := by
  -- Reading the document removes the only withholding condition.
  unfold deliver
  by_cases delivered : d.delivered = true
  · simp [delivered]
  · simp [delivered, reader]

-- An unprotected block is delivered without consulting document read access.
theorem deliver_admits_unprotected (d : Delivery) (unprotected : d.isProtected = false) :
    (deliver d).delivered = true := by
  -- With no policy, the protected-block guard is false.
  unfold deliver
  by_cases delivered : d.delivered = true
  · simp [delivered]
  · simp [delivered, unprotected]

end CarServeAdmission
