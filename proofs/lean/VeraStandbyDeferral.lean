/-!
What a backup may read while requests a switch voided wait.

A DefraDB node's Vera provider confirmed some requests on blocks that a
switch of the deployment's active device voided. The node's device is now a
backup: its own Vera node takes no submission, so those requests wait, owed,
until the device is active again. Meanwhile the node answers reads from the
deployment, which does not hold the waiting requests.

A waiting request is on one object of one resource. It either gives access
(a registration, a grant) or takes it away (a revocation, an archive, a
transfer). The node refuses a read of one object that a waiting request is on,
and a read of a resource's objects together (which objects a subject holds a
relation on) when a waiting request in that resource takes access away.

What must never happen:
  * a read of one object is answered although sending the waiting requests
    would change that object;
  * a read of a resource's objects answers more objects than the node intends,
    because a waiting request there takes access away.

What this file proves:
  * a read of one object that the deferral does not cover sees the same as
    after every waiting request is applied (`uncovered_object_unchanged`);
  * a read of a resource's objects that the deferral does not cover answers no
    object that applying the waiting requests would leave out: the answer can
    only be smaller (`uncovered_resource_never_wider`);
  * one more waiting request never uncovers a read (`covers_grows`).

Rust owner: `Deferral::of`, `Deferral::add_change` and `Deferral::covers` in
`crates/engine/vera/src/vera_rs/follow/deferral.rs`. The model is one relation
of one subject: a resource's object either holds it or not, a request that
gives access makes it hold, one that takes access away makes it not hold. When
a read may be served at all, with restarts and a device that becomes active,
is `proofs/tla/FollowDeploymentStandby.tla`.
-/
namespace VeraStandbyDeferral

/-- One waiting request: the resource and the object it is on, and whether it
takes access away. -/
structure Change where
  -- The resource the object belongs to.
  resource : Nat
  -- The object the request is on.
  object : Nat
  -- True for a revocation, an archive or a transfer; false for a
  -- registration or a grant.
  withdraws : Bool

/-- What the deployment says, for each resource and object: whether the
subject holds the relation there. -/
abbrev State := Nat → Nat → Bool

/-- Applying one request: its object holds the relation after a request that
gives access, and does not after one that takes it away; every other object
stays as it was. -/
def apply (s : State) (c : Change) : State :=
  -- For each resource `r` and object `o` ...
  fun r o =>
    -- ... the request's own object takes the request's outcome ...
    if r = c.resource ∧ o = c.object then !c.withdraws
    -- ... and every other object keeps what it had.
    else s r o

/-- Applying the waiting requests in their order. -/
def applyAll (s : State) (waiting : List Change) : State :=
  -- One request after another, oldest first.
  waiting.foldl apply s

/-- Whether a read of object `o` in resource `r` could see a waiting request:
some waiting request is on that very object. -/
def coversObject (waiting : List Change) (r o : Nat) : Prop :=
  -- A waiting request names this resource and this object.
  ∃ c ∈ waiting, c.resource = r ∧ c.object = o

/-- Whether a read of resource `r`'s objects could answer too much: some
waiting request in that resource takes access away. -/
def coversResource (waiting : List Change) (r : Nat) : Prop :=
  -- A waiting request in this resource is a revocation, archive or transfer.
  ∃ c ∈ waiting, c.resource = r ∧ c.withdraws = true

/-- Applying requests none of which is on object `o` of resource `r` leaves
that object as it was. -/
theorem applyAll_untouched (waiting : List Change) (s : State) (r o : Nat)
    (h : ¬ coversObject waiting r o) : applyAll s waiting r o = s r o := by
  -- Induct on the waiting requests, for every starting state.
  induction waiting generalizing s with
  | nil =>
    -- No request: nothing changed.
    rfl
  | cons c rest ih =>
    -- The first request is not on the object, nor is any later one.
    have hc : ¬ (c.resource = r ∧ c.object = o) := fun hro =>
      -- Otherwise the first request would cover the read.
      h ⟨c, List.mem_cons_self c rest, hro⟩
    have hrest : ¬ coversObject rest r o := fun ⟨d, hd, hro⟩ =>
      -- Otherwise a later request would cover the read.
      h ⟨d, List.mem_cons_of_mem c hd, hro⟩
    -- Apply the first request, then the rest.
    show applyAll (apply s c) rest r o = s r o
    -- The rest leave the object as the first left it ...
    rw [ih (apply s c) hrest]
    -- ... and the first left it untouched.
    simp only [apply]
    -- The request's object is another one.
    have hne : ¬ (r = c.resource ∧ o = c.object) := fun ⟨h1, h2⟩ =>
      -- Equal both ways would put the request on the object.
      hc ⟨h1.symm, h2.symm⟩
    -- So the object keeps what it had.
    simp [hne]

/-- A read of one object the deferral does not cover sees the same as after
every waiting request is applied: serving it now hides nothing. -/
theorem uncovered_object_unchanged (waiting : List Change) (s : State) (r o : Nat)
    (h : ¬ coversObject waiting r o) : s r o = applyAll s waiting r o :=
  -- It is the lemma above, read the other way.
  (applyAll_untouched waiting s r o h).symm

/-- Applying requests none of which takes access away in resource `r` never
takes an object of `r` out: what holds before still holds after. -/
theorem applyAll_keeps (waiting : List Change) (s : State) (r o : Nat)
    (h : ¬ coversResource waiting r) (held : s r o = true) :
    applyAll s waiting r o = true := by
  -- Induct on the waiting requests, for every starting state.
  induction waiting generalizing s with
  | nil =>
    -- No request: the object still holds.
    exact held
  | cons c rest ih =>
    -- No later request takes access away in the resource either.
    have hrest : ¬ coversResource rest r := fun ⟨d, hd, hrw⟩ =>
      -- Otherwise that request would cover the read.
      h ⟨d, List.mem_cons_of_mem c hd, hrw⟩
    -- Apply the first request, then the rest.
    show applyAll (apply s c) rest r o = true
    -- It is enough that the object still holds after the first.
    apply ih (apply s c) hrest
    -- Look at what the first request did to the object.
    simp only [apply]
    -- Either it is on this object, or it is not.
    by_cases hro : r = c.resource ∧ o = c.object
    · -- It is on this object, in this resource: it does not take access away.
      have hw : c.withdraws = false := by
        -- If it did, it would cover the read.
        cases hcw : c.withdraws with
        | false => rfl
        | true => exact absurd ⟨c, List.mem_cons_self c rest, hro.1.symm, hcw⟩ h
      -- So the object holds after it.
      simp [hro, hw]
    · -- It is on another object: the object keeps holding.
      simp [hro, held]

/-- A read of a resource's objects the deferral does not cover answers no
object that applying the waiting requests would leave out: every object it
answers still holds afterwards, so the answer is never wider than intended. -/
theorem uncovered_resource_never_wider (waiting : List Change) (s : State) (r : Nat)
    (h : ¬ coversResource waiting r) :
    ∀ o, s r o = true → applyAll s waiting r o = true :=
  -- Each answered object keeps holding, by the lemma above.
  fun o held => applyAll_keeps waiting s r o h held

/-- One more waiting request never uncovers a read of an object or of a
resource. -/
theorem covers_grows (waiting : List Change) (c : Change) (r o : Nat) :
    (coversObject waiting r o → coversObject (waiting ++ [c]) r o) ∧
    (coversResource waiting r → coversResource (waiting ++ [c]) r) := by
  -- Both halves keep the request that covered the read.
  constructor
  · -- The covering request is still waiting.
    exact fun ⟨d, hd, hro⟩ => ⟨d, List.mem_append_left [c] hd, hro⟩
  · -- The covering request is still waiting.
    exact fun ⟨d, hd, hrw⟩ => ⟨d, List.mem_append_left [c] hd, hrw⟩

end VeraStandbyDeferral
