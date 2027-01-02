/-!
The story. A node adds a branchable collection that carries a policy. The
collection itself is an object on the document access provider: whoever owns
that object decides who reads the collection's own history. Adding the
collection is asked for in one of three modes. `register` is the default: the
caller wants to own the object, so it is registered to the caller when nobody
holds it, left alone when the caller already holds it, and refused when
somebody else does. `sentinel` restores a shared transport collection on a
certified proof of its own. `joinExisting expectedOwner` is new: the caller
says "this collection already belongs to that owner, let me use it", and the
node checks that this is true and writes nothing on the provider.

The provider is asked what it holds for the object. It answers `live` with
the owner it names (or with no owner it can name), `publicUnregistered`,
`awaited` (a registration may still be on its way), `closed` (archived or
retired), or it cannot be reached at all. Every answer also names the home
that gave it: the deployment whose provider was asked. A policy is decided at
one home at a time, and that home can change between the moment an answer is
read and the moment the node decides on it.

What must never happen: the default mode quietly accepts an object somebody
else owns; a join registers anything; a join succeeds on an object that is
not live under the expected owner; a join succeeds on an answer from a home
that no longer decides the policy; anything is registered on this node under
a policy another deployment owns; an answer read for one request is used for
another; a request for several collections adds some of them and not others;
a collection the node already holds is waved through without the check; or a
join changes who may read or write anything.

Every identity here is already in the provider's one spelling
(`DocumentACP::canonical_actor`), so two identities are equal exactly when
they name the same actor.

Models crates/engine/acp/src/collection_registration.rs (decide_register and
decide_join, the decision by mode, on one RegistrationObservation),
crates/engine/acp/src/dac.rs (DocumentRegistration,
DocumentACP::observe_registration, DocumentACP::is_foreign_policy,
DocumentACP::canonical_actor), crates/database/db/src/collection/acp.rs
(collection_to_register_acp, the default mode),
crates/database/db/src/collection/ops/add/join.rs (Join::targets and
Join::verify_in, which decide every collection of a joining request, and
Join::decide, which refuses an answer of another home than the policy's),
crates/engine/query/src/txn/collection_evidence.rs (CollectionEvidenceKey,
the request an answer was read for) and
crates/database/db/src/collection/ops/add/existing.rs (Sorted, which tells
the kept collections from the new ones).
-/
namespace BranchableCollectionRegistration

-- An identity, in the provider's one spelling of it.
abbrev Did := Nat

-- The deployment whose provider answers for a policy: its home.
abbrev Home := Nat

-- How the request wants the collection object treated: one mode, never two.
inductive RegistrationMode where
  | register                            -- the default: own the object
  | sentinel (certified : Bool)         -- shared transport restore; whether its own proof held
  | joinExisting (expectedOwner : Did)  -- use the object this owner already holds
  deriving DecidableEq, Repr

-- What the provider holds for the object: `DocumentRegistration`, with the
-- owner a live object has.
inductive DocRegState where
  | live (owner : Option Did)  -- registered; the owner, when the provider names one
  | publicUnregistered         -- never registered, and the provider says so
  | awaited                    -- nothing yet: a registration may be on its way
  | closed                     -- archived, retired, or absence is private
  deriving DecidableEq, Repr

-- What asking the provider gave back: `RegistrationObservation`.
inductive ProviderRead where
  | ok (home : Home) (state : DocRegState)  -- the home that answered, and the object's state there
  | unavailable                             -- it could not be reached or did not answer
  deriving DecidableEq, Repr

-- One collection of the request, with everything the decision looks at.
structure TargetSpec where
  isBranchable : Bool     -- the collection is `@branchable`
  hasPolicy : Bool        -- the collection carries a `@policy`
  isForeignPolicy : Bool  -- another deployment owns the policy
  isKeptSame : Bool       -- the node already holds it, identical (`IfExists::KeepSame`)
  hasAuthCaller : Bool    -- the request has an identity
  hasAcp : Bool           -- the node runs document access control
  policyId : Nat          -- the policy the collection names
  resourceName : Nat      -- the resource of that policy
  collectionId : Nat      -- the collection ID, which is the object's ID
  caller : Did            -- who asks
  policyHome : Home       -- the home the policy is decided at now (`DocumentACP::policy_home`)
  deriving DecidableEq, Repr

-- Why a collection is refused. Each is its own error to the caller.
inductive Refusal where
  | noAcp             -- a join or a restore without document access control
  | noCaller          -- a join or a restore without an identity
  | notEligible       -- a join of a collection not branchable or with no policy
  | notVerified       -- a join: no live object under the expected owner
  | retryLater        -- a join: the owner's registration is not certified yet
  | unavailable       -- the provider could not be reached
  | differentOwner    -- the default mode: somebody else owns the object
  | foreignPolicy     -- the default mode: the policy is another deployment's
  | sentinelUnproven  -- a restore whose proof did not hold
  | evidenceMismatch  -- the answer at hand was read for another request
  deriving DecidableEq, Repr

-- What the node does with one collection.
inductive Decision where
  | reject (why : Refusal)  -- refuse it, and with it the whole request
  | registerObject          -- register the object to the caller
  | acceptExisting          -- use the object as it is; write nothing
  | noObject                -- the collection has no object to decide; write nothing
  deriving DecidableEq, Repr

-- Whether a decision lets the request go on.
def Decision.isSuccess : Decision → Bool
  | .reject _ => false  -- a refusal stops it
  | _ => true           -- anything else lets it go on

-- The default mode. A kept collection, or one with no object, is left alone.
def decideRegister (t : TargetSpec) (read : ProviderRead) : Decision :=
  if t.isKeptSame then .noObject               -- already held: nothing is decided again
  else if !t.hasAcp then .noObject             -- no access control: no object
  else if !t.hasAuthCaller then .noObject      -- nobody to own it: no object
  else if !t.isBranchable then .noObject       -- not branchable: no object
  else if !t.hasPolicy then .noObject          -- no policy: no object
  else
    match read with
    | .unavailable => .reject .unavailable     -- the provider did not answer
    | .ok _ (.live (some owner)) =>            -- somebody holds it
      if owner = t.caller then .acceptExisting -- the caller does: nothing to write
      else if t.isForeignPolicy then .reject .foreignPolicy  -- another home's object
      else .reject .differentOwner             -- somebody else does: refused
    | .ok _ (.live none) =>                    -- held, by nobody the provider names
      if t.isForeignPolicy then .reject .foreignPolicy  -- another home's object
      else .reject .differentOwner             -- not the caller's: refused
    | .ok _ _ =>                               -- nobody holds it
      if t.isForeignPolicy then .reject .foreignPolicy  -- never registered from here
      else .registerObject                     -- the caller registers it

-- What a join and a restore both need before the provider is looked at.
def precondition (t : TargetSpec) : Option Refusal :=
  if !t.hasAcp then some .noAcp                  -- nothing could be verified
  else if !t.hasAuthCaller then some .noCaller   -- nobody asks
  else if !t.isBranchable then some .notEligible -- no collection object exists
  else if !t.hasPolicy then some .notEligible    -- no policy names one
  else none                                      -- it can be decided

-- The join. Kept or new, foreign or not, the rule is the same. The owner is
-- looked at first (`decide_join`), then the home that answered
-- (`Join::decide`): an answer of a home that no longer decides the policy
-- verifies nothing, even when it names the expected owner.
def decideJoin (expectedOwner : Did) (t : TargetSpec) (read : ProviderRead) : Decision :=
  match precondition t with
  | some why => .reject why                      -- not a collection a join can take
  | none =>
    match read with
    | .unavailable => .reject .unavailable       -- the provider did not answer
    | .ok _ .awaited => .reject .retryLater      -- maybe soon: try again
    | .ok home (.live (some owner)) =>           -- somebody holds it
      if owner = expectedOwner then              -- the expected owner?
        if home = t.policyHome then .acceptExisting  -- and the policy's home said so: joined
        else .reject .notVerified                -- another home said so: the uniform refusal
      else .reject .notVerified                  -- somebody else: the uniform refusal
    | .ok _ (.live none) => .reject .notVerified -- no owner named: the uniform refusal
    | .ok _ .publicUnregistered => .reject .notVerified  -- never registered: the same
    | .ok _ .closed => .reject .notVerified      -- archived or retired: the same

-- The restore: its own proof decides, and the provider's state is not asked here.
def decideSentinel (certified : Bool) (t : TargetSpec) : Decision :=
  match precondition t with
  | some why => .reject why                 -- not a collection a restore can take
  | none =>
    if certified then .acceptExisting       -- the proof held: use the object
    else .reject .sentinelUnproven          -- it did not: refused

-- The one decision, by mode.
def decide (mode : RegistrationMode) (t : TargetSpec) (read : ProviderRead) : Decision :=
  match mode with
  | .register => decideRegister t read                 -- the default
  | .sentinel certified => decideSentinel certified t  -- a restore
  | .joinExisting expectedOwner => decideJoin expectedOwner t read  -- a join

-- 1. The default mode uses an existing object only when the caller owns it.
theorem register_never_adopts_foreign_owner (t : TargetSpec) (read : ProviderRead) :
    decide .register t read = .acceptExisting →
      ∃ home, read = .ok home (.live (some t.caller)) := by
  intro h                                        -- suppose it used the object as it is
  simp only [decide, decideRegister] at h        -- open the default mode's rule
  split at h                                     -- a kept collection?
  · cases h                                      -- that gives "no object", not "accept"
  · split at h                                   -- no access control?
    · cases h                                    -- "no object" again
    · split at h                                 -- no caller?
      · cases h                                  -- "no object" again
      · split at h                               -- not branchable?
        · cases h                                -- "no object" again
        · split at h                             -- no policy?
          · cases h                              -- "no object" again
          · split at h                           -- so the provider's answer decides
            · cases h                            -- unreachable: a refusal
            · split at h                         -- live with an owner: is it the caller?
              · rename_i hOwner                  -- it is the caller
                rw [hOwner]                      -- so the answer names the caller
                exact ⟨_, rfl⟩                   -- from whichever home answered
              · split at h <;> cases h           -- it is not: a refusal either way
            · split at h <;> cases h             -- no owner named: a refusal either way
            · split at h <;> cases h             -- not live: a refusal or a registration

-- The default mode never accepts an object it saw under another owner.
theorem register_refuses_another_owner (t : TargetSpec) (home : Home) (owner : Did)
    (hOther : owner ≠ t.caller) :
    decide .register t (.ok home (.live (some owner))) ≠ .acceptExisting := by
  intro h                                        -- suppose it did
  obtain ⟨_, hRead⟩ := register_never_adopts_foreign_owner t _ h  -- then the owner is the caller
  injection hRead with _ hState                  -- peel the answer
  injection hState with hOwner                   -- peel the state
  injection hOwner with hSame                    -- peel the owner
  exact hOther hSame                             -- but it was somebody else

-- A join or a restore is past its preconditions exactly when all four hold.
theorem precondition_none_iff (t : TargetSpec) :
    precondition t = none ↔
      t.hasAcp = true ∧ t.hasAuthCaller = true ∧ t.isBranchable = true ∧ t.hasPolicy = true := by
  unfold precondition                            -- open the four checks
  cases t.hasAcp <;> cases t.hasAuthCaller <;> cases t.isBranchable <;> cases t.hasPolicy <;>
    simp                                         -- sixteen cases, each read off

-- 2. A join succeeds exactly when access control runs, the caller has an
-- identity, the collection is branchable with a policy, and the home the
-- policy is decided at now answered that the object is live under the
-- expected owner.
theorem join_succeeds_iff_eligible_live_and_owner_matched
    (expectedOwner : Did) (t : TargetSpec) (read : ProviderRead) :
    decide (.joinExisting expectedOwner) t read = .acceptExisting ↔
      t.hasAcp = true ∧ t.hasAuthCaller = true ∧ t.isBranchable = true ∧ t.hasPolicy = true ∧
        read = .ok t.policyHome (.live (some expectedOwner)) := by
  simp only [decide, decideJoin]                 -- open the join's rule
  cases hPre : precondition t with               -- are the preconditions met?
  | some why =>                                  -- they are not: refused
    have hNot : ¬ (t.hasAcp = true ∧ t.hasAuthCaller = true ∧ t.isBranchable = true ∧
        t.hasPolicy = true) := by
      intro hAll                                 -- if all four held
      rw [(precondition_none_iff t).mpr hAll] at hPre  -- the check would have passed
      cases hPre                                 -- and it did not
    constructor                                  -- both directions
    · intro h; cases h                           -- a refusal is not a success
    · intro h                                    -- the right side says all four hold
      exact absurd ⟨h.1, h.2.1, h.2.2.1, h.2.2.2.1⟩ hNot  -- which they do not
  | none =>                                      -- they are met: the answer decides
    obtain ⟨hAcp, hCaller, hBranch, hPolicy⟩ := (precondition_none_iff t).mp hPre
    cases read with                              -- what did the provider answer?
    | unavailable => simp                        -- nothing: refused, and not live
    | ok home state =>
      cases state with                           -- which state?
      | awaited => simp                          -- not yet: refused
      | publicUnregistered => simp               -- never registered: refused
      | closed => simp                           -- archived: refused
      | live owner =>
        cases owner with                         -- does it name an owner?
        | none => simp                           -- no: refused
        | some owner =>                          -- yes: it must be the expected one
          by_cases hSame : owner = expectedOwner
          · by_cases hHome : home = t.policyHome -- it is: did the policy's home say so?
            · simp [hSame, hHome, hAcp, hCaller, hBranch, hPolicy]  -- it did: joined
            · simp [hSame, hHome]                -- another home did: refused
          · simp [hSame]                         -- it is not: refused

-- 3. A join never registers anything, whatever the collection or the answer.
theorem join_never_registers (expectedOwner : Did) (t : TargetSpec) (read : ProviderRead) :
    decide (.joinExisting expectedOwner) t read ≠ .registerObject := by
  simp only [decide, decideJoin]                 -- open the join's rule
  cases precondition t with                      -- are the preconditions met?
  | some why => simp                             -- no: a refusal
  | none =>
    cases read with                              -- what did the provider answer?
    | unavailable => simp                        -- nothing: a refusal
    | ok home state =>
      cases state with                           -- which state?
      | awaited => simp                          -- a refusal
      | publicUnregistered => simp               -- a refusal, never a registration
      | closed => simp                           -- a refusal
      | live owner =>
        cases owner with                         -- does it name an owner?
        | none => simp                           -- a refusal
        | some owner =>                          -- joined or refused, by owner and by home
          by_cases hSame : owner = expectedOwner <;> by_cases hHome : home = t.policyHome <;>
            simp [hSame, hHome]

-- A join always decides its collection: it joins it or refuses it, and
-- never treats it as having no object.
theorem join_always_decides (expectedOwner : Did) (t : TargetSpec) (read : ProviderRead) :
    decide (.joinExisting expectedOwner) t read ≠ .noObject := by
  simp only [decide, decideJoin]                 -- open the join's rule
  cases precondition t with                      -- are the preconditions met?
  | some why => simp                             -- no: a refusal
  | none =>
    cases read with                              -- what did the provider answer?
    | unavailable => simp                        -- nothing: a refusal
    | ok home state =>
      cases state with                           -- which state?
      | awaited => simp                          -- a refusal
      | publicUnregistered => simp               -- a refusal
      | closed => simp                           -- a refusal
      | live owner =>
        cases owner with                         -- does it name an owner?
        | none => simp                           -- a refusal
        | some owner =>                          -- joined or refused, by owner and by home
          by_cases hSame : owner = expectedOwner <;> by_cases hHome : home = t.policyHome <;>
            simp [hSame, hHome]

-- A restore never registers anything either.
theorem sentinel_never_registers (certified : Bool) (t : TargetSpec) (read : ProviderRead) :
    decide (.sentinel certified) t read ≠ .registerObject := by
  simp only [decide, decideSentinel]             -- open the restore's rule
  cases precondition t with                      -- are the preconditions met?
  | some why => simp                             -- no: a refusal
  | none => cases certified <;> simp             -- refused, or used as it is

-- 4. Under a policy another deployment owns, nothing is registered in any mode.
theorem foreign_policy_never_registers
    (mode : RegistrationMode) (t : TargetSpec) (read : ProviderRead)
    (hForeign : t.isForeignPolicy = true) :
    decide mode t read ≠ .registerObject := by
  cases mode with                                -- mode by mode
  | joinExisting expectedOwner => exact join_never_registers expectedOwner t read  -- a join never does
  | sentinel certified => exact sentinel_never_registers certified t read          -- nor does a restore
  | register =>
    intro h                                      -- suppose the default mode registered
    simp only [decide, decideRegister, hForeign] at h  -- open its rule, the policy being foreign
    split at h                                   -- a kept collection?
    · cases h                                    -- "no object"
    · split at h                                 -- no access control?
      · cases h                                  -- "no object"
      · split at h                               -- no caller?
        · cases h                                -- "no object"
        · split at h                             -- not branchable?
          · cases h                              -- "no object"
          · split at h                           -- no policy?
            · cases h                            -- "no object"
            · split at h                         -- so the provider's answer decides
              · cases h                          -- unreachable: a refusal
              · split at h <;> simp at h         -- live: accepted or refused
              · simp at h                        -- no owner named: refused
              · simp at h                        -- not live: refused, being foreign

-- 5. Whatever is not live is refused by a join, and so is an unreachable provider.
theorem non_live_states_refused_by_join (expectedOwner : Did) (t : TargetSpec) (home : Home) :
    (decide (.joinExisting expectedOwner) t (.ok home .publicUnregistered)).isSuccess = false ∧
    (decide (.joinExisting expectedOwner) t (.ok home .awaited)).isSuccess = false ∧
    (decide (.joinExisting expectedOwner) t (.ok home .closed)).isSuccess = false ∧
    (decide (.joinExisting expectedOwner) t .unavailable).isSuccess = false := by
  simp only [decide, decideJoin]                 -- open the join's rule
  cases precondition t <;> simp [Decision.isSuccess]  -- refused before or after the answer

-- An answer of a home other than the one the policy is decided at now never
-- lets a join through, whatever that home says the object is.
theorem join_answer_of_another_home_is_refused (expectedOwner : Did) (t : TargetSpec)
    (home : Home) (state : DocRegState) (hHome : home ≠ t.policyHome) :
    (decide (.joinExisting expectedOwner) t (.ok home state)).isSuccess = false := by
  cases hDecision : decide (.joinExisting expectedOwner) t (.ok home state) with  -- what was decided?
  | reject why => rfl                            -- a refusal: as claimed
  | acceptExisting =>                            -- joined: then the policy's home answered
    have hRead := ((join_succeeds_iff_eligible_live_and_owner_matched expectedOwner t _).mp
      hDecision).2.2.2.2
    injection hRead with hSameHome _             -- so the two homes are one
    exact absurd hSameHome hHome                 -- but they were not
  | registerObject => exact absurd hDecision (join_never_registers expectedOwner t _)  -- never
  | noObject => exact absurd hDecision (join_always_decides expectedOwner t _)         -- never

-- For a collection a join can take, every failed verification reads the
-- same: it does not tell a caller which of the five it was. The fifth is the
-- expected owner named by a home that no longer decides the policy.
theorem join_failure_is_uniform (expectedOwner other : Did) (t : TargetSpec)
    (home otherHome : Home)
    (hPre : precondition t = none) (hOther : other ≠ expectedOwner)
    (hHome : otherHome ≠ t.policyHome) :
    decide (.joinExisting expectedOwner) t (.ok home .publicUnregistered) = .reject .notVerified ∧
    decide (.joinExisting expectedOwner) t (.ok home .closed) = .reject .notVerified ∧
    decide (.joinExisting expectedOwner) t (.ok home (.live none)) = .reject .notVerified ∧
    decide (.joinExisting expectedOwner) t (.ok home (.live (some other))) = .reject .notVerified ∧
    decide (.joinExisting expectedOwner) t (.ok otherHome (.live (some expectedOwner))) =
      .reject .notVerified := by
  simp [decide, decideJoin, hPre, hOther, hHome] -- each of the five gives that one refusal

-- For such a collection, an awaited object is the refusal a caller may
-- retry, and an unreachable provider stays "unavailable".
theorem join_awaited_and_unavailable_keep_their_errors (expectedOwner : Did) (t : TargetSpec)
    (home : Home) (hPre : precondition t = none) :
    decide (.joinExisting expectedOwner) t (.ok home .awaited) = .reject .retryLater ∧
    decide (.joinExisting expectedOwner) t .unavailable = .reject .unavailable := by
  simp [decide, decideJoin, hPre]                -- each keeps its own refusal

-- What an answer from the provider was read for. An answer is used only for
-- a request that matches in every one of these.
structure EvidenceKey where
  policyId : Nat               -- the policy
  resourceName : Nat           -- its resource
  collectionId : Nat           -- the collection, which is the object
  caller : Did                 -- who asked
  mode : RegistrationMode      -- in which mode
  expectedOwner : Option Did   -- the owner a join expects; none otherwise
  providerHome : Home          -- the home that answered
  deriving DecidableEq, Repr

-- The owner a mode expects: only a join has one.
def expectedOwnerOf : RegistrationMode → Option Did
  | .joinExisting expectedOwner => some expectedOwner  -- the join's pin
  | _ => none                                          -- no pin otherwise

-- The key of one collection of a request, answered by one home.
def keyFor (mode : RegistrationMode) (home : Home) (t : TargetSpec) : EvidenceKey where
  policyId := t.policyId               -- its policy
  resourceName := t.resourceName       -- its resource
  collectionId := t.collectionId       -- its collection
  caller := t.caller                   -- its caller
  mode := mode                         -- its mode
  expectedOwner := expectedOwnerOf mode  -- its pin
  providerHome := home                 -- its home

-- An answer read ahead of the transaction, with what it was read for.
structure Evidence where
  key : EvidenceKey    -- the request it was read for
  read : ProviderRead  -- what the provider answered

-- Deciding from an answer read ahead: only an answer read for this very
-- request is looked at.
def decideWithEvidence (mode : RegistrationMode) (home : Home) (t : TargetSpec)
    (evidence : Evidence) : Decision :=
  if evidence.key = keyFor mode home t then decide mode t evidence.read  -- it matches: decide
  else .reject .evidenceMismatch                                         -- it does not: refused

-- 6. An answer read for another request authorizes nothing.
theorem evidence_mismatch_rejected (mode : RegistrationMode) (home : Home) (t : TargetSpec)
    (evidence : Evidence) (hDiffers : evidence.key ≠ keyFor mode home t) :
    decideWithEvidence mode home t evidence = .reject .evidenceMismatch := by
  simp [decideWithEvidence, hDiffers]            -- the keys differ, so it is refused

-- Two requests have the same key only when they agree on every field: the
-- policy, the resource, the collection, the caller, the mode with its
-- expected owner, and the home.
theorem same_key_means_same_request (mode mode' : RegistrationMode) (home home' : Home)
    (t t' : TargetSpec) (hKey : keyFor mode home t = keyFor mode' home' t') :
    t.policyId = t'.policyId ∧ t.resourceName = t'.resourceName ∧
      t.collectionId = t'.collectionId ∧ t.caller = t'.caller ∧ mode = mode' ∧
      expectedOwnerOf mode = expectedOwnerOf mode' ∧ home = home' := by
  simp only [keyFor, EvidenceKey.mk.injEq] at hKey  -- equal keys are equal field by field
  exact hKey                                     -- which is the claim

-- So an answer read for one request lets another succeed only when the two
-- agree on all seven: a difference in any one of them is a refusal.
theorem evidence_for_another_request_is_refused (mode mode' : RegistrationMode)
    (home home' : Home) (t t' : TargetSpec) (read : ProviderRead)
    (hDiffers : t.policyId ≠ t'.policyId ∨ t.resourceName ≠ t'.resourceName ∨
      t.collectionId ≠ t'.collectionId ∨ t.caller ≠ t'.caller ∨ mode ≠ mode' ∨
      expectedOwnerOf mode ≠ expectedOwnerOf mode' ∨ home ≠ home') :
    decideWithEvidence mode home t ⟨keyFor mode' home' t', read⟩ = .reject .evidenceMismatch := by
  apply evidence_mismatch_rejected               -- it is enough that the keys differ
  intro hKey                                     -- suppose they were the same
  obtain ⟨h1, h2, h3, h4, h5, h6, h7⟩ :=
    same_key_means_same_request mode' mode home' home t' t hKey  -- then every field agrees
  rcases hDiffers with h | h | h | h | h | h | h -- but one of them differs
  · exact h h1.symm                              -- the policy
  · exact h h2.symm                              -- the resource
  · exact h h3.symm                              -- the collection
  · exact h h4.symm                              -- the caller
  · exact h h5.symm                              -- the mode
  · exact h h6.symm                              -- the expected owner
  · exact h h7.symm                              -- the home

-- One collection of a request with the provider's answer for it. Only the
-- collections the caller declared are in a request; the types the node
-- generates beside them are not.
abbrev Asked := TargetSpec × ProviderRead

-- What a request changes on this node.
inductive Effect where
  | addCollection (collectionId : Nat)               -- a new collection is stored
  | registerObject (collectionId : Nat) (owner : Did)  -- an object is registered to its caller
  deriving DecidableEq, Repr

-- What one decided collection changes: a kept one adds nothing.
def effectsOf (t : TargetSpec) : Decision → List Effect
  | .reject _ => []                                   -- refused: nothing
  | .registerObject =>                                -- registered, and stored unless kept
    (if t.isKeptSame then [] else [.addCollection t.collectionId]) ++
      [.registerObject t.collectionId t.caller]
  | _ => if t.isKeptSame then [] else [.addCollection t.collectionId]  -- stored unless kept

-- Whether every collection of the request is let through, kept ones included.
def batchSucceeds (mode : RegistrationMode) (asked : List Asked) : Bool :=  -- one yes or no for the request
  asked.all fun a => (decide mode a.1 a.2).isSuccess  -- each one must be

-- What the whole request changes: everything, or nothing.
def batchEffects (mode : RegistrationMode) (asked : List Asked) : List Effect :=  -- the writes of the request
  if batchSucceeds mode asked then                              -- only when every collection passed
    asked.flatMap fun a => effectsOf a.1 (decide mode a.1 a.2)  -- each collection's changes
  else []                                                       -- one refusal: no change at all

-- 7. A request succeeds exactly when every collection of it does, a kept one
-- included; and when one is refused, nothing on this node changes.
theorem batch_all_or_nothing_including_kept (mode : RegistrationMode) (asked : List Asked) :  -- any mode, any request
    -- first half: the request passes exactly when each collection of it passes
    (batchSucceeds mode asked = true ↔ ∀ a ∈ asked, (decide mode a.1 a.2).isSuccess = true) ∧
    -- second half: one refused collection means the request writes nothing
    ((∃ a ∈ asked, (decide mode a.1 a.2).isSuccess = false) → batchEffects mode asked = []) := by
  constructor                                    -- the two halves
  · simp [batchSucceeds, List.all_eq_true]       -- "all" is "each one"
  · intro hOne                                   -- some collection is refused
    obtain ⟨a, hMem, hFails⟩ := hOne             -- take it
    have hBatch : batchSucceeds mode asked = false := by  -- then the request does not pass
      cases hAll : batchSucceeds mode asked with -- could the request still succeed?
      | false => rfl                             -- no
      | true =>                                  -- then every collection would have
        have hEach := List.all_eq_true.mp hAll a hMem  -- this one too
        rw [hFails] at hEach                     -- but it was refused
        cases hEach                              -- a contradiction
    simp [batchEffects, hBatch]                  -- so nothing changes

-- A kept collection is not skipped by a join: one that the policy's home
-- does not hold live under the expected owner fails the whole request.
theorem kept_target_with_wrong_owner_fails_the_join (expectedOwner : Did)  -- a join naming this owner
    (asked : List Asked) (t : TargetSpec) (read : ProviderRead)  -- its collections, one of them, its answer
    (hKept : t.isKeptSame = true) (hMem : (t, read) ∈ asked)     -- that one is kept, and is in the request
    (hWrong : read ≠ .ok t.policyHome (.live (some expectedOwner))) :  -- not "live under the owner" from the policy's home
    batchSucceeds (.joinExisting expectedOwner) asked = false ∧  -- then the request is refused
      batchEffects (.joinExisting expectedOwner) asked = [] := by  -- and writes nothing
  have _ := hKept                                -- being kept changes nothing below
  have hFails : (decide (.joinExisting expectedOwner) t read).isSuccess = false := by
    cases hDecision : decide (.joinExisting expectedOwner) t read with  -- what was decided?
    | reject why => rfl                          -- a refusal: as claimed
    | acceptExisting =>                          -- joined: then it was live under the pin
      exact absurd
        ((join_succeeds_iff_eligible_live_and_owner_matched expectedOwner t read).mp
          hDecision).2.2.2.2 hWrong
    | registerObject => exact absurd hDecision (join_never_registers expectedOwner t read)  -- never
    | noObject => exact absurd hDecision (join_always_decides expectedOwner t read)  -- never
  have hAll := batch_all_or_nothing_including_kept (.joinExisting expectedOwner) asked
  have hBatch : batchSucceeds (.joinExisting expectedOwner) asked = false := by
    cases hSucceeds : batchSucceeds (.joinExisting expectedOwner) asked with  -- could it succeed?
    | false => rfl                               -- no
    | true =>                                    -- then this collection would have
      have hEach := hAll.1.mp hSucceeds (t, read) hMem
      rw [hFails] at hEach                       -- but it was refused
      cases hEach                                -- a contradiction
  exact ⟨hBatch, hAll.2 ⟨(t, read), hMem, hFails⟩⟩  -- the request fails and changes nothing

-- A join of mixed collections fails as a whole: one that is not branchable,
-- or has no policy, refuses every collection beside it.
theorem mixed_sdl_fails_the_join (expectedOwner : Did) (asked : List Asked)
    (t : TargetSpec) (read : ProviderRead) (hMem : (t, read) ∈ asked)
    (hPlain : t.isBranchable = false ∨ t.hasPolicy = false) :
    batchEffects (.joinExisting expectedOwner) asked = [] := by
  apply (batch_all_or_nothing_including_kept (.joinExisting expectedOwner) asked).2
  refine ⟨(t, read), hMem, ?_⟩                   -- the plain collection is the refused one
  cases hDecision : decide (.joinExisting expectedOwner) t read with  -- what was decided?
  | reject why => rfl                            -- a refusal: as claimed
  | acceptExisting =>                            -- joined: then it was branchable with a policy
    have hAll := (join_succeeds_iff_eligible_live_and_owner_matched expectedOwner t read).mp
      hDecision
    rcases hPlain with h | h                     -- but one of the two is missing
    · rw [hAll.2.2.1] at h; cases h              -- it is branchable: a contradiction
    · rw [hAll.2.2.2.1] at h; cases h            -- it has a policy: a contradiction
  | registerObject => exact absurd hDecision (join_never_registers expectedOwner t read)  -- never
  | noObject => exact absurd hDecision (join_always_decides expectedOwner t read)  -- never

-- What the provider holds: who owns each object and who is granted what.
-- A document and a collection are both objects, each with its own ID.
structure DacState where
  owner : Nat → Option Did  -- the owner of each object, if it has one
  granted : Did → Nat → Bool -- whether an actor holds a grant on an object

-- The access decision: the owner and whoever holds a grant.
def canAccess (dac : DacState) (actor : Did) (object : Nat) : Bool :=
  dac.owner object == some actor || dac.granted actor object  -- the owner, or a grantee

-- What one decided collection does to the provider's state: only a
-- registration writes, and it writes the caller as the object's owner.
def applyDecision (t : TargetSpec) (dac : DacState) : Decision → DacState
  | .registerObject =>                                      -- a registration
    { dac with owner := fun object =>
        if object = t.collectionId then some t.caller       -- the caller now owns the object
        else dac.owner object }                             -- every other object as before
  | _ => dac                                                -- anything else writes nothing

-- What a whole request does to the provider's state, collection by collection.
def applyBatch (mode : RegistrationMode) (dac : DacState) : List Asked → DacState
  | [] => dac                                               -- nothing left to apply
  | a :: rest =>                                            -- this one, then the rest
    applyBatch mode (applyDecision a.1 dac (decide mode a.1 a.2)) rest

-- One joined collection leaves the provider's state as it was.
theorem join_writes_nothing (expectedOwner : Did) (t : TargetSpec) (read : ProviderRead)
    (dac : DacState) :
    applyDecision t dac (decide (.joinExisting expectedOwner) t read) = dac := by
  cases hDecision : decide (.joinExisting expectedOwner) t read with  -- what was decided?
  | registerObject => exact absurd hDecision (join_never_registers expectedOwner t read)  -- never
  | reject why => rfl                            -- a refusal writes nothing
  | acceptExisting => rfl                        -- a join writes nothing
  | noObject => rfl                              -- nothing to write

-- 8. A join changes no owner and no grant, so every access decision, on a
-- document or on a collection, is the same before it and after it.
theorem join_preserves_access_decisions (expectedOwner : Did) (asked : List Asked)  -- any join, any request
    (dac : DacState) :                                           -- any owners and grants beforehand
    applyBatch (.joinExisting expectedOwner) dac asked = dac ∧   -- the owners and grants are untouched
    ∀ (actor : Did) (object : Nat),                              -- and for anybody and any object
      canAccess (applyBatch (.joinExisting expectedOwner) dac asked) actor object =  -- access after the join
        canAccess dac actor object := by                         -- is access before it
  have hSame : applyBatch (.joinExisting expectedOwner) dac asked = dac := by  -- first: nothing was written
    induction asked with                         -- collection by collection
    | nil => rfl                                 -- none: nothing applied
    | cons a rest ih =>                          -- this one writes nothing, nor the rest
      simp only [applyBatch]                     -- apply this one, then the rest
      rw [join_writes_nothing expectedOwner a.1 a.2 dac]  -- this one leaves the state alone
      exact ih                                   -- and so does the rest
  constructor                                    -- the state, then the decisions
  · exact hSame                                  -- the state is the same
  · intro actor object                           -- any actor, any object
    rw [hSame]                                   -- decided on the same state

end BranchableCollectionRegistration
