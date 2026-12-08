/-!
What a backup may read while requests a switch voided wait.

A DefraDB node's Vera provider confirmed some requests on blocks that a
switch of the deployment's active device voided. The node's device is now a
backup: its own Vera node takes no submission, so those requests wait, owed,
until the device is active again. An earlier switch may also have left
changes owed that the node's outbox does not hold yet. Meanwhile the node
answers reads from the deployment, which holds neither.

A waiting change is on one policy. What it does there is left open: it may
register, grant, revoke, archive or transfer, and a read of one object of
that policy may follow relationships to any other object of it (a parent, a
group's members), and may subtract one relation from another, so a grant can
take access away. So a read is modelled as any function of its policy's
state, and the node refuses every read of a policy a waiting change is on.

What must never happen:
  * a read is answered although sending the waiting requests, or handing the
    earlier changes to the outbox, would change what it sees.

What this file proves:
  * a read of a policy the deferral does not cover sees the same as after
    every waiting change is applied, whatever the read computes from its
    policy (`uncovered_read_unchanged`);
  * a change an earlier term left owed covers its policy as a waiting request
    does (`earlier_covers`);
  * one more waiting change never uncovers a read (`covers_grows`);
  * the expiry rule matches Vera's: a delegation holds through its `exp`
    second and an operation identity until its deadline, exclusive, so a
    request has lapsed at time `t` exactly when Vera would refuse it then
    (`lapsed_iff_refused`).

Rust owner: `Deferral::of`, `Deferral::add_change` and `Deferral::covers` in
`crates/engine/vera/src/vera_rs/follow/deferral.rs`, and `deadline` and
`lapsed` in `crates/engine/vera/src/vera_rs/follow/lapse.rs`. When a read may
be served at all, with restarts and a device that becomes active, is
`proofs/tla/FollowDeploymentStandby.tla`.
-/
namespace VeraStandbyDeferral

/-- One waiting change: the policy it is on, and what it does to that
policy's state, left open. -/
structure Change (α : Type) where
  -- The policy the change is on.
  policy : Nat
  -- What applying it does to the policy's relationships and objects.
  edit : α → α

/-- What the deployment holds: each policy's relationships and objects. -/
abbrev State (α : Type) := Nat → α

/-- Applying one change: its policy takes the change's edit; every other
policy stays as it was. -/
def apply {α : Type} (s : State α) (c : Change α) : State α :=
  -- For each policy `p` ...
  fun p =>
    -- ... the change's own policy is edited ...
    if p = c.policy then c.edit (s p)
    -- ... and every other policy keeps what it had.
    else s p

/-- Applying changes in their order. -/
def applyAll {α : Type} (s : State α) (changes : List (Change α)) : State α :=
  -- One change after another, oldest first.
  changes.foldl apply s

/-- Whether a read of policy `p` could see a waiting change: some waiting
request, or some change an earlier term left owed, is on that policy. -/
def covers {α : Type} (requests earlier : List (Change α)) (p : Nat) : Prop :=
  -- A waiting change, of either kind, names this policy.
  ∃ c ∈ requests ++ earlier, c.policy = p

/-- Applying changes none of which is on policy `p` leaves that policy as it
was. -/
theorem applyAll_untouched {α : Type} (changes : List (Change α)) (s : State α) (p : Nat)
    (h : ∀ c ∈ changes, c.policy ≠ p) : applyAll s changes p = s p := by
  -- Induct on the changes, for every starting state.
  induction changes generalizing s with
  | nil =>
    -- No change: nothing changed.
    rfl
  | cons c rest ih =>
    -- The first change is on another policy ...
    have hc : c.policy ≠ p := h c (List.mem_cons_self c rest)
    -- ... and so is every later one.
    have hrest : ∀ d ∈ rest, d.policy ≠ p := fun d hd => h d (List.mem_cons_of_mem c hd)
    -- Apply the first change, then the rest.
    show applyAll (apply s c) rest p = s p
    -- The rest leave the policy as the first left it ...
    rw [ih (apply s c) hrest]
    -- ... and the first left it untouched.
    simp only [apply]
    -- The change's policy is another one.
    have hne : ¬ (p = c.policy) := fun heq => hc heq.symm
    -- So the policy keeps what it had.
    simp [hne]

/-- A read of a policy the deferral does not cover sees the same as after
every waiting request is sent and every earlier change is handed over,
whatever it computes from the policy: serving it now hides nothing. -/
theorem uncovered_read_unchanged {α β : Type} (requests earlier : List (Change α))
    (s : State α) (p : Nat) (read : α → β) (h : ¬ covers requests earlier p) :
    read (s p) = read (applyAll s (requests ++ earlier) p) := by
  -- No change of either kind is on the policy.
  have none : ∀ c ∈ requests ++ earlier, c.policy ≠ p := fun c hc heq =>
    -- Otherwise that change would cover the read.
    h ⟨c, hc, heq⟩
  -- So the policy is as it was, and so is the read.
  rw [applyAll_untouched (requests ++ earlier) s p none]

/-- A change an earlier term left owed covers its policy, as a waiting
request does. -/
theorem earlier_covers {α : Type} (requests earlier : List (Change α)) (c : Change α)
    (hc : c ∈ earlier) : covers requests earlier c.policy :=
  -- It is in the joined list, on its own policy.
  ⟨c, List.mem_append_right requests hc, rfl⟩

/-- One more waiting request never uncovers a read. -/
theorem covers_grows {α : Type} (requests earlier : List (Change α)) (c : Change α) (p : Nat)
    (h : covers requests earlier p) : covers (requests ++ [c]) earlier p := by
  -- Take the change that covered the read.
  obtain ⟨d, hd, hp⟩ := h
  -- It is still waiting, in the longer list.
  refine ⟨d, ?_, hp⟩
  -- Find where it was: among the requests or among the earlier changes.
  rcases List.mem_append.mp hd with hreq | hear
  · -- Among the requests: still among them.
    exact List.mem_append_left earlier (List.mem_append_left [c] hreq)
  · -- Among the earlier changes: still among them.
    exact List.mem_append_right (requests ++ [c]) hear

/-- Vera acts under a request at block time `t` while its delegation holds
(`t ≤ exp`) and its operation identity is open (`t < deadline`). -/
def holds (exp deadline t : Nat) : Prop :=
  -- Both bounds hold at `t`.
  t ≤ exp ∧ t < deadline

/-- The provider's rule: the request has lapsed at `t` when the second after
its `exp`, or its identity's deadline, whichever comes first, is at or
before `t`. -/
def lapsed (exp deadline t : Nat) : Prop :=
  -- The earlier of the two ends is at or before `t`.
  min (exp + 1) deadline ≤ t

/-- The provider says a request has lapsed exactly when Vera would refuse it
at that block time: no grant Vera still accepts is dropped, and none it
refuses is kept as if it held. -/
theorem lapsed_iff_refused (exp deadline t : Nat) :
    lapsed exp deadline t ↔ ¬ holds exp deadline t := by
  -- Unfold both rules.
  unfold lapsed holds
  -- `min a b ≤ t` is `a ≤ t ∨ b ≤ t`; each side is the negation of one
  -- bound, and arithmetic closes it.
  rw [Nat.min_def]
  -- Look at which end comes first.
  split <;> omega

end VeraStandbyDeferral
