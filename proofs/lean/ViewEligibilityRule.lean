import ViewBytes

/-
# ViewEligibilityRule: which views a node syncs, decided from its own definitions

The story, in plain words. Stage 2 syncs only views over public sources. A view is eligible
for sync on a node when, by that node's own definitions, no source collection its query
reaches (through relations and migrations included) has a policy. A collection's policy is
local to each node, never synced, so two nodes can disagree about one view; each decides for
itself, and a version moves only when both the sender and the receiver hold the view
eligible. When a view is not eligible, the node names the source with a policy that comes
first by name, so the same definitions always give the same refusal text, whatever order the
planner reached the sources in.

Until the sync of every scope is built, a view must also be Single scope: one output group per
source document. The scope is read from the node's active definition of the view (its query's
shape and its lens modules' declarations). A view whose sources are public but whose scope is
not Single is refused for its scope; a view with a source under a policy is refused for the
policy, whatever its scope, because the policy is the cause that would remain once the scope's
sync is built.

A view over another view (`OuterView` over `UserView`) is refused too, after its scope, until
#5823. A Single view syncs as one output group per source document, with what was read of each.
A view over another view does not know which documents its rows came from, so its node stores
its rows without groups and has nothing to send.

A view over a `@dagless` collection is refused last of all. Such a collection keeps no commits,
and what was read of a document is recorded by its commits, so its node stores the view's rows
without groups too (`ViewDaglessSource.lean`) and has nothing to send.

Two things the rule does not look at:
- encryption: a view that syncs skips any source document whose composite block, or a block of
  any of its fields, is encrypted (`ViewEncryptedSkip.lean`), so an encrypted value never
  reaches an output and does not decide eligibility. The rule that refused such views is kept
  below as a RED witness (`red_old_rule_refuses_encrypted_reads`);
- the view's own policy: a materialized view cannot have one (stage 1's
  `validate_materialized_has_no_policy`), and an `OnDemand` view is never synced, so a view
  with a policy of its own never reaches this check.

Who acts: a node checking a view before it sends, takes, subscribes, pulls, or adds it to its
P2P or replicator collections. What can happen: definitions gain policies (a new active
version), sources are reached through new relations or migrations, nodes disagree. What must
never happen:
- a view counted eligible while a source it reaches has a policy, or while its active
  definition is not Single scope;
- a view counted eligible while its query reads another view, which has no groups to send;
- a scope refusal hiding a source with a policy;
- adding a policy or a reached source turning an ineligible view eligible;
- the decision reading anything but the node's own definitions;
- two checks of the same definitions naming different sources;
- a version admitted by a node on which the view is not eligible, because only the sender
  checked;
- a node that maintains the view taking another node's version of it while admission on
  maintaining nodes is not built: until then only a view-only peer takes versions from peers
  (`defra.view.sync.admission.maintained_refusal`).

The proofs:
- `eligible_iff`: the rule, as the issue states it;
- `eligible_mono`: more policies, more reached sources or a scope that is no longer Single
  never make a view eligible; `activation_with_policy_ineligible`: a source's activated
  version with a policy makes the view ineligible at that commit;
  `activation_not_single_ineligible`: so does an activated view definition that is not Single;
- `refusal_policy_first`: a source with a policy is always the reason given, whatever the
  scope; `scope_refusal`: a view over public sources that is not Single is refused for its
  scope; RED witness `red_scope_unchecked`: a rule that ignores the scope counts such a view
  eligible;
- `view_source_refusal`: a Single view over public sources whose query reads another view is
  refused for that; RED witness `red_view_source_unchecked`: a rule that stops at the scope
  counts such a view eligible;
- `refusal_local`: two nodes whose definitions agree on what the view reaches decide alike;
  `nodes_may_disagree`: two nodes whose policies differ can decide differently;
- `refusal_sound`, `refusal_first_by_name`, `refusal_order_free`: the named source is
  reached, has a policy, comes first by name among those that do, and does not depend on the
  order the sources were reached in;
- `delivered_eligible_both`: a version moves only when the view is eligible on both nodes;
  RED witness `red_send_only_check_admits_ineligible`: with the check on the sender only, a
  receiver whose source has a policy admits a version of a view not eligible on it;
- `receive_take_needs_all`, `receive_ineligible_never_taken`, `receive_maintained_never_taken`,
  `receive_maintained_iff`, `receive_invalid_last`, `receive_precedence`: the receive gate's verdict, with its
  refusals in the order the user chose: a view not held here is not served, a held view not
  eligible here is not syncable, a view every live generation of which is maintained takes no
  other node's versions yet (only view-only generations take versions until admission on
  maintaining nodes is built), then a live view-only generation must have the pushed
  definition, and last the pushed blocks must be valid, since checking a header needs its view
  definition. A node that maintains the view refuses even a version it already holds as a head:
  `ViewMaintainedHere` comes before that acknowledgement (`defra.view.sync.push.refusal`).
  `receive_precedence` pins that order: each verdict is given exactly when every check before
  it passes. The role belongs to each live generation, served or building, not to the node:
  `admitsInto_view_only`: a taken push lands in no maintained generation;
  `receive_during_role_change`: a node serving pulled output while it rebuilds takes a push
  into that output only; RED witness `red_node_flag_refuses_served_output`: one node-wide flag
  refuses that push, and the served output goes stale until the rebuild ends;
- `syncDocuments_docIDs_first`, `syncDocuments_reason_before_maintained`,
  `syncDocuments_maintained_iff`: a `SyncDocuments` of a view fails first for a non-empty
  `docIDs`, then with the view listing's `Sync` reason, then with maintained-here, and with
  maintained-here only when every live generation maintains the view.

Rust this stands for:
- `crates/foundation/schema/src/definition_validation/global_validators.rs`
  `validate_materialized_has_no_policy`: why a view's own policy never reaches this check;
- `crates/database/p2p/src/sync/receive_gate.rs` `ArrivalRefusal`: the refusal a direct push
  gets, `ViewNotSyncable`, `ViewMaintainedHere`, `ViewDefinitionNotServed` or
  `ViewBlockInvalid`, mapped from the verdict by
  `crates/surfaces/p2p-adapter/src/view_push/receiver.rs` `refusal_of`;
- `crates/database/views/src/eligibility/mod.rs` `view_sync_eligibility`: the eligibility
  check (`definitionRefusal` here), with `source_refusal` (`policyRefusal`, through `pickLeast`),
  over the collections `crates/database/views/src/reach.rs` `Reach::of` finds (`reach` here): those
  read through a relation, a filter, an aggregate, or the ID of a relation on the side that does not
  store the link; called by
  `AddP2PCollections`, the replicator's collection check and `SyncDocuments` through
  `crates/database/db/src/view/sync_eligibility.rs` `DB::view_sync_refusal`; it reads the
  active definition's scope from `crates/database/views/src/grouping/mod.rs` `view_scope`, and
  whether its query reads another view or a `@dagless` collection from `ungrouped_source`
  there (`overView` and `overDagless` here), which
  `crates/database/db/src/view/output.rs` `DB::build_output` also reads to store rows without groups. The
  send and admission paths call it, with `definition_refusal` of the generation each of them
  works on, policies of its sources included (`ViewEligibility`'s `GenOk`);
- `crates/database/views/src/sync/arrival.rs` `Arrival::verdict`: the receive gate's verdict
  (`receive` here), in the same order, for the push to call; with `maintained` read from
  `crates/database/views/src/sync/maintained.rs` `maintained_here`, true only when every live
  generation maintains the view, and `admitsInto` from `taking_generations`, the live view-only
  generations, which also keep a pull out of every maintained generation.
-/
namespace ViewEligibilityRule

open ViewBytes

-- What a node holds, as the rule reads it. `C` names collections (views included).
structure Defs (C : Type) where
  -- Whether a collection has a policy on this node.
  policy : C → Bool
  -- A collection's name, as its UTF-8 bytes.
  name : C → Bytes
  -- The source collections a view's query reaches, through relations and migrations, in the
  -- order the planner reaches them.
  reach : C → List C
  -- Whether this node's active definition of a view is Single scope.
  single : C → Bool
  -- Whether the query of this node's active definition of a view reads another view.
  overView : C → Bool
  -- Whether the query of this node's active definition of a view reads a `@dagless` collection.
  overDagless : C → Bool

-- Why a view is not eligible: a source it reaches has a policy, named `{collection}`, or its
-- active definition is not Single scope, or its query reads another view or a `@dagless`
-- collection.
inductive Reason (C : Type) where
  -- The view itself or the first local source reached.
  | localOnly (c : C)
  -- The source with a policy that is named.
  | sourcePolicy (c : C)
  -- The view's scope, whose sync is not built yet.
  | scope
  -- The view's source is itself a view, whose sync is not built yet.
  | viewSource
  -- The view's source keeps no commits, so there are no versions of the view to send.
  | daglessSource
  deriving DecidableEq

-- Any collection names.
variable {C : Type}

/-! ## The source that comes first by name -/

-- A name comes no later than itself.
theorem lexLe_refl : ∀ a : Bytes, lexLe a a = true
  -- The empty name.
  | [] => rfl
  -- Equal first bytes, then the rest.
  | _ :: a => by simp [lexLe, lexLe_refl a]

-- The collection whose name comes first, or none for no collections.
def pickLeast (name : C → Bytes) : List C → Option C
  -- No collections.
  | [] => none
  -- A first collection, then the least of the rest.
  | c :: cs =>
    match pickLeast name cs with
    -- The rest is empty: this one.
    | none => some c
    -- Keep whichever name comes no later, this one on a tie.
    | some m => if lexLe (name c) (name m) then some c else some m

-- A nonempty list always picks something.
theorem pickLeast_cons_ne_none (name : C → Bytes) (c : C) (cs : List C) : pickLeast name (c :: cs) ≠ none := by
  -- One step of the pick.
  simp only [pickLeast]
  -- Whatever the rest gave.
  cases pickLeast name cs with
  -- Nothing: the first is picked.
  | none => simp
  -- Something: the first or it is picked.
  | some m => dsimp only; split <;> simp

-- Nothing is picked only from nothing.
theorem pickLeast_none (name : C → Bytes) (l : List C) : pickLeast name l = none ↔ l = [] := by
  -- Empty or not.
  cases l with
  -- Empty: nothing picked.
  | nil => simp [pickLeast]
  -- Not empty: something picked.
  | cons c cs => simp only [reduceCtorEq, iff_false]; exact pickLeast_cons_ne_none name c cs

-- The pick is one of the collections.
theorem pickLeast_mem (name : C → Bytes) : ∀ (l : List C) (m : C), pickLeast name l = some m → m ∈ l
  -- Nothing is picked from nothing.
  | [], _, h => by simp [pickLeast] at h
  -- A first collection, then the rest.
  | c :: cs, m, h => by
    -- What the rest gave.
    unfold pickLeast at h
    -- Look at it.
    cases hr : pickLeast name cs with
    -- Nothing: the pick is the first.
    | none => rw [hr] at h; cases h; simp
    -- The rest's least, `m'`.
    | some m' =>
      -- Either the first or `m'`.
      rw [hr] at h; dsimp only at h
      -- Which one was kept.
      by_cases hle : lexLe (name c) (name m') = true
      -- The first.
      · rw [if_pos hle] at h; have he := Option.some.inj h; subst he; simp
      -- `m'`, which is in the rest.
      · rw [if_neg hle] at h; have he := Option.some.inj h; subst he
        -- In the rest.
        exact List.mem_cons_of_mem _ (pickLeast_mem name cs _ hr)

-- The pick's name comes no later than any collection's name.
theorem pickLeast_least (name : C → Bytes) :
    ∀ (l : List C) (m : C), pickLeast name l = some m → ∀ c ∈ l, lexLe (name m) (name c) = true
  -- Nothing is picked from nothing.
  | [], _, h => by simp [pickLeast] at h
  -- A first collection, then the rest.
  | c :: cs, m, h => by
    -- Take any collection of the list.
    intro x hx
    -- What the rest gave.
    unfold pickLeast at h
    -- Look at it.
    cases hr : pickLeast name cs with
    -- Nothing: the rest is empty, so `x` is the first, which was picked.
    | none =>
      -- The rest is empty.
      have hcs : cs = [] := (pickLeast_none name cs).1 hr
      -- So the pick is the first.
      rw [hr] at h; have he := Option.some.inj h; subst he
      -- And `x` is the first.
      subst hcs; simp at hx; subst hx
      -- A name comes no later than itself.
      exact lexLe_refl _
    -- The rest's least, `m'`.
    | some m' =>
      -- `m'` comes no later than everything in the rest.
      have hrest := pickLeast_least name cs m' hr
      -- Either the first or `m'` was kept.
      rw [hr] at h; dsimp only at h
      -- Which one.
      by_cases hle : lexLe (name c) (name m') = true
      -- The first was kept: it comes no later than `m'`, which comes no later than the rest.
      · rw [if_pos hle] at h; have he := Option.some.inj h; subst he
        -- `x` is the first, or in the rest.
        rcases List.mem_cons.1 hx with rfl | hx
        -- The first itself.
        · exact lexLe_refl _
        -- Through `m'`.
        · exact lexLe_trans _ _ _ hle (hrest x hx)
      -- `m'` was kept: it comes before the first, and no later than the rest.
      · rw [if_neg hle] at h; have he := Option.some.inj h; subst he
        -- `x` is the first, or in the rest.
        rcases List.mem_cons.1 hx with rfl | hx
        -- Names are totally ordered, and the first does not come first.
        · have ht := lexLe_total (name x) (name m')
          -- So `m'` comes first.
          simp_all
        -- From the rest.
        · exact hrest x hx

-- A pick from a nonempty list always exists.
theorem pickLeast_some (name : C → Bytes) (l : List C) (h : l ≠ []) : ∃ m, pickLeast name l = some m := by
  -- Whatever was picked.
  cases hp : pickLeast name l with
  -- Nothing would mean an empty list.
  | none => exact absurd ((pickLeast_none name l).1 hp) h
  -- Something.
  | some m => exact ⟨m, rfl⟩

-- Two lists with the same collections, whose names are all different, pick the same one.
theorem pickLeast_same_members (name : C → Bytes) (l l' : List C) (hm : ∀ c, c ∈ l ↔ c ∈ l')
    (hinj : ∀ a ∈ l, ∀ b ∈ l, name a = name b → a = b) : pickLeast name l = pickLeast name l' := by
  -- Does the first list pick anything?
  cases h : pickLeast name l with
  -- No: it is empty, and so is the second.
  | none =>
    -- The first list is empty.
    have h0 := (pickLeast_none name l).1 h
    -- So the second has no members either.
    have h0' : l' = [] := by
      -- Any member of the second is a member of the first.
      cases l' with
      -- Empty.
      | nil => rfl
      -- A member would be in the empty first list.
      | cons d ds => have := (hm d).2 (by simp); simp [h0] at this
    -- Nothing is picked from it.
    rw [h0']; rfl
  -- Yes, `m`.
  | some m =>
    -- `m` is in the second list too, so it picks something, `m'`.
    have hml : m ∈ l := pickLeast_mem name l m h
    -- The second list is not empty.
    obtain ⟨m', hm'⟩ := pickLeast_some name l' (by intro e; have := (hm m).1 hml; simp [e] at this)
    -- `m'` is in the first list.
    have hm'l : m' ∈ l := (hm m').2 (pickLeast_mem name l' m' hm')
    -- Each comes no later than the other.
    have h1 := pickLeast_least name l m h m' hm'l
    -- The same the other way round.
    have h2 := pickLeast_least name l' m' hm' m ((hm m).1 hml)
    -- So their names are equal, and so are they.
    rw [hm', hinj m hml m' hm'l (lexLe_antisymm _ _ h1 h2)]

/-! ## The rule -/

-- The policy reason for view `v` on a node, or none: the source with a policy that comes
-- first by name.
def policyRefusal (d : Defs C) (v : C) : Option (Reason C) :=
  -- Among the reached sources with a policy, the first by name.
  (pickLeast d.name ((d.reach v).filter d.policy)).map .sourcePolicy

-- After the local check, the refusal reason for view `v` on a node, or none when the view is eligible: a source
-- with a policy first, then a scope that is not Single, then a source that is a view.
def refusal (d : Defs C) (v : C) : Option (Reason C) :=
  -- What the policies say.
  match policyRefusal d v with
  -- A source with a policy: that is the reason.
  | some r => some r
  -- No policy: the scope decides, then whether the source is a view, then whether it is dagless.
  | none =>
    if d.single v then
      (if d.overView v then some .viewSource else if d.overDagless v then some .daglessSource else none)
    else some .scope

-- The view comes first, then sources in traversal order. Only public
-- definitions reach the policy and scope rules below.
def definitionRefusal (d : Defs C) (isLocal : C → Bool) (v : C) : Option (Reason C) :=
  match (v :: d.reach v).find? isLocal with
  | some c => some (.localOnly c)
  | none => refusal d v

-- A local view wins even if a source also has a policy.
theorem local_view_first (d : Defs C) (isLocal : C → Bool) (v : C)
    (h : isLocal v = true) : definitionRefusal d isLocal v = some (.localOnly v) := by
  simp [definitionRefusal, h]

-- The first local source wins over every policy on a nonlocal view.
theorem local_source_first (d : Defs C) (isLocal : C → Bool) (v c : C)
    (h : isLocal v = false) (hs : (d.reach v).find? isLocal = some c) :
    definitionRefusal d isLocal v = some (.localOnly c) := by
  simp [definitionRefusal, h, hs]

-- With no local definition the existing policy, scope and storage order applies.
theorem no_local_refusal (d : Defs C) (isLocal : C → Bool) (v : C)
    (h : (v :: d.reach v).find? isLocal = none) :
    definitionRefusal d isLocal v = refusal d v := by
  simp [definitionRefusal, h]

-- A view is eligible when no reason refuses it.
def eligible (d : Defs C) (v : C) : Bool := (refusal d v).isNone

-- No policy reason exactly when no reached source has a policy.
theorem policyRefusal_none_iff (d : Defs C) (v : C) :
    policyRefusal d v = none ↔ ∀ c ∈ d.reach v, d.policy c = false := by
  -- No reason means nothing is picked from the sources with a policy.
  unfold policyRefusal
  -- What was picked from the reached sources with a policy.
  cases hp : pickLeast d.name ((d.reach v).filter d.policy) with
  -- Nothing: no reached source has a policy.
  | none =>
    -- The filtered list is empty.
    have h0 := List.filter_eq_nil_iff.1 ((pickLeast_none _ _).1 hp)
    -- So every reached source fails the policy test.
    simp only [Option.map_none', true_iff]
    -- One source at a time.
    intro c hc
    -- It has no policy.
    simpa using h0 c hc
  -- A source `m`: it is reached and has a policy, so the right side fails.
  | some m =>
    -- `m` is reached and has a policy.
    have hm := List.mem_filter.1 (pickLeast_mem _ _ _ hp)
    -- A reason, and the right side fails at `m`.
    simp only [Option.map_some', reduceCtorEq, false_iff]
    -- `m` would have no policy.
    intro hall
    -- But it has one.
    have := hall m hm.1; simp_all

-- No reason at all exactly when there is no policy reason, the view is Single and it reads
-- no other view and no `@dagless` collection.
theorem refusal_none_iff (d : Defs C) (v : C) :
    refusal d v = none ↔ policyRefusal d v = none ∧ d.single v = true ∧ d.overView v = false ∧
      d.overDagless v = false := by
  -- Unfold the two steps.
  unfold refusal
  -- Every case of the policy reason, the scope and the source.
  cases hp : policyRefusal d v <;> cases hs : d.single v <;> cases ho : d.overView v <;>
    cases hd : d.overDagless v <;> simp

-- The rule: eligible exactly when no reached source has a policy, the view is Single and it
-- reads no other view and no `@dagless` collection.
theorem eligible_iff (d : Defs C) (v : C) :
    eligible d v = true ↔ (∀ c ∈ d.reach v, d.policy c = false) ∧ d.single v = true ∧ d.overView v = false ∧
      d.overDagless v = false := by
  -- Eligible means no reason; no reason means no policy reason, Single and no view read.
  rw [eligible, Option.isNone_iff_eq_none, refusal_none_iff, policyRefusal_none_iff]

-- A source reason given by the rule is the policy reason.
theorem refusal_source (d : Defs C) (v c : C) (h : refusal d v = some (.sourcePolicy c)) :
    policyRefusal d v = some (.sourcePolicy c) := by
  -- Unfold the rule.
  unfold refusal at h
  -- What the policies said.
  cases hp : policyRefusal d v with
  -- Nothing: then the reason is the scope or a view read, never a policy.
  | none => rw [hp] at h; cases hs : d.single v <;> cases ho : d.overView v <;>
    cases hd : d.overDagless v <;> simp [hs, ho, hd] at h
  -- A policy reason: it is the one given.
  | some r => rw [hp] at h; exact h

-- A source with a policy is always the reason given, whatever the view's scope.
theorem refusal_policy_first (d : Defs C) (v c : C) (hc : c ∈ d.reach v) (hp : d.policy c = true) :
    ∃ m, refusal d v = some (.sourcePolicy m) := by
  -- The pick from the reached sources with a policy, which hold `c`.
  cases hm : pickLeast d.name ((d.reach v).filter d.policy) with
  -- Nothing would mean no such source, but `c` is one.
  | none =>
    -- The filtered list is empty.
    have h0 := (pickLeast_none _ _).1 hm
    -- Yet `c` is in it.
    have : c ∈ (d.reach v).filter d.policy := List.mem_filter.2 ⟨hc, hp⟩
    -- A contradiction.
    simp [h0] at this
  -- A source `m`: the policy reason names it, and the rule gives it.
  | some m => exact ⟨m, by simp [refusal, policyRefusal, hm]⟩

-- A view over public sources that is not Single is refused for its scope.
theorem scope_refusal (d : Defs C) (v : C) (hpub : ∀ c ∈ d.reach v, d.policy c = false)
    (hs : d.single v = false) : refusal d v = some .scope := by
  -- No policy reason.
  have hp := (policyRefusal_none_iff d v).2 hpub
  -- So the scope decides, and it is not Single.
  simp [refusal, hp, hs]

-- A Single view over public sources whose query reads another view is refused for that.
theorem view_source_refusal (d : Defs C) (v : C) (hpub : ∀ c ∈ d.reach v, d.policy c = false)
    (hs : d.single v = true) (ho : d.overView v = true) : refusal d v = some .viewSource := by
  -- No policy reason.
  have hp := (policyRefusal_none_iff d v).2 hpub
  -- The scope is Single, so the source decides, and it is a view.
  simp [refusal, hp, hs, ho]

-- A Single view over public sources whose query reads a `@dagless` collection, and no view, is
-- refused for that.
theorem dagless_source_refusal (d : Defs C) (v : C) (hpub : ∀ c ∈ d.reach v, d.policy c = false)
    (hs : d.single v = true) (ho : d.overView v = false) (hd : d.overDagless v = true) :
    refusal d v = some .daglessSource := by
  -- No policy reason.
  have hp := (policyRefusal_none_iff d v).2 hpub
  -- The scope is Single and the source is no view, so the last check decides: it is dagless.
  simp [refusal, hp, hs, ho, hd]

-- One node's definitions hold at least what another's do: every policy of the first is in
-- the second, the second reaches at least as much, and the view is Single, or reads no other
-- view and no `@dagless` collection, on the second only if it does on the first.
def Grows (d d' : Defs C) (v : C) : Prop :=
  -- Policies only added.
  (∀ c, d.policy c = true → d'.policy c = true) ∧
  -- Reached sources only added.
  (∀ c ∈ d.reach v, c ∈ d'.reach v) ∧
  -- Single scope only lost.
  (d'.single v = true → d.single v = true) ∧
  -- A source that is a view only gained.
  (d'.overView v = false → d.overView v = false) ∧
  -- A dagless source only gained.
  (d'.overDagless v = false → d.overDagless v = false)

-- Adding a policy or a reached source, losing Single scope or reading a view never makes a view eligible:
-- if it is eligible after, it was eligible before.
theorem eligible_mono (d d' : Defs C) (v : C) (hg : Grows d d' v) (h : eligible d' v = true) :
    eligible d v = true := by
  -- No reached source has a policy after, and the view is Single and reads no view and no
  -- dagless collection after.
  obtain ⟨h', hs', ho', hd'⟩ := (eligible_iff d' v).1 h
  -- Show all four for before: the last three from after.
  refine (eligible_iff d v).2 ⟨fun c hc => ?_, hg.2.2.1 hs', hg.2.2.2.1 ho', hg.2.2.2.2 hd'⟩
  -- Whether it had a policy.
  cases hp : d.policy c
  -- It had none.
  · rfl
  -- It had one, still reached and still with a policy after.
  · have := h' c (hg.2.1 c hc); have := hg.1 c hp; simp_all

-- The commit that activates a source's new version with a policy makes the view ineligible.
theorem activation_with_policy_ineligible (d : Defs C) (v c : C) (hc : c ∈ d.reach v)
    (hp : d.policy c = true) : eligible d v = false := by
  -- Suppose it were eligible.
  cases h : eligible d v
  -- It is not: done.
  · rfl
  -- Then no reached source has a policy, but `c` does.
  · have := (eligible_iff d v).1 h |>.1 c hc
    -- A policy and no policy.
    simp_all

-- The commit that activates a view definition that is not Single makes the view ineligible.
theorem activation_not_single_ineligible (d : Defs C) (v : C) (hs : d.single v = false) :
    eligible d v = false := by
  -- Suppose it were eligible.
  cases h : eligible d v
  -- It is not: done.
  · rfl
  -- Then it is Single, but it is not.
  · have := (eligible_iff d v).1 h |>.2.1
    -- Single and not Single.
    simp_all

-- The decision reads only the node's own definitions of what the view reaches: two nodes
-- that agree there decide alike, and name the same source.
theorem refusal_local (d d' : Defs C) (v : C) (hr : d.reach v = d'.reach v)
    (hp : ∀ c ∈ d.reach v, d.policy c = d'.policy c) (hn : ∀ c ∈ d.reach v, d.name c = d'.name c)
    (hs : d.single v = d'.single v) (ho : d.overView v = d'.overView v)
    (hd : d.overDagless v = d'.overDagless v) :
    refusal d v = refusal d' v := by
  -- The sources with a policy are the same list on both.
  have hf : (d.reach v).filter d.policy = (d'.reach v).filter d'.policy := by
    -- Same list, and the test agrees on its members.
    rw [← hr]; exact List.filter_congr (fun c hc => hp c hc)
  -- The pick reads only the names of those sources, which agree.
  have hpick : ∀ l : List C, (∀ c ∈ l, d.name c = d'.name c) → pickLeast d.name l = pickLeast d'.name l := by
    -- One collection at a time.
    intro l
    -- By the list.
    induction l with
    -- Nothing picked from nothing.
    | nil => intro _; rfl
    -- A first collection, then the rest.
    | cons c cs ih =>
      -- Names agree on the first and on the rest.
      intro hl
      -- One step of the pick on each side.
      simp only [pickLeast]
      -- The rest picks alike.
      rw [ih (fun x hx => hl x (by simp [hx]))]
      -- And the comparisons read the same names.
      split
      -- Nothing from the rest.
      · rfl
      -- The same comparison.
      · rename_i m hm
        -- The names of the first and of the rest's pick agree.
        rw [hl c (by simp), hl m (by simp [pickLeast_mem d'.name cs m hm])]
  -- The policy reasons agree: same filtered list, same pick.
  have hpr : policyRefusal d v = policyRefusal d' v := by
    -- Unfold the policy reason.
    unfold policyRefusal
    -- Same filtered list, same pick.
    rw [hf, hpick _ (fun c hc => hn c (by rw [hr]; exact (List.mem_filter.1 hc).1))]
  -- And the scope and the source agree, so the whole rule does.
  unfold refusal; rw [hpr, hs, ho, hd]

-- Two nodes can disagree about one view, when one holds a policy the other does not.
theorem nodes_may_disagree :
    ∃ (d d' : Defs Nat), eligible d 0 = true ∧ eligible d' 0 = false := by
  -- View 0 reaches source 1 and is Single on both; one node has no policies, the other a
  -- policy on source 1.
  refine ⟨⟨fun _ => false, fun _ => [], fun _ => [1], fun _ => true, fun _ => false, fun _ => false⟩,
    ⟨fun c => c == 1, fun _ => [], fun _ => [1], fun _ => true, fun _ => false, fun _ => false⟩, ?_, ?_⟩
  -- The first node finds no reason.
  · rfl
  -- The second finds source 1's policy.
  · rfl

/-! ## Which source is named -/

-- The named source is reached and has a policy.
theorem refusal_sound (d : Defs C) (v c : C) (h : refusal d v = some (.sourcePolicy c)) :
    c ∈ d.reach v ∧ d.policy c = true := by
  -- The source reason comes from the policies.
  have h := refusal_source d v c h
  -- What the pick found.
  unfold policyRefusal at h
  -- It found `c`.
  obtain ⟨m, hm, he⟩ := Option.map_eq_some'.1 h
  -- The reason names `m`, so `m` is `c`.
  cases he
  -- `m` is among the reached sources with a policy.
  exact List.mem_filter.1 (pickLeast_mem _ _ _ hm) |>.imp_right (by simp)

-- The named source comes first by name among the reached sources with a policy.
theorem refusal_first_by_name (d : Defs C) (v c : C) (h : refusal d v = some (.sourcePolicy c)) :
    ∀ s ∈ d.reach v, d.policy s = true → lexLe (d.name c) (d.name s) = true := by
  -- The source reason comes from the policies.
  have h := refusal_source d v c h
  -- What the pick found.
  unfold policyRefusal at h
  -- It found `c`.
  obtain ⟨m, hm, he⟩ := Option.map_eq_some'.1 h
  -- The reason names `m`, so `m` is `c`.
  cases he
  -- Every reached source with a policy is in the filtered list, and the pick comes first.
  exact fun s hs hp => pickLeast_least _ _ _ hm s (List.mem_filter.2 ⟨hs, hp⟩)

-- With collection names all different, the named source does not depend on the order the
-- planner reached the sources in.
theorem refusal_order_free (d d' : Defs C) (v : C) (hpol : d.policy = d'.policy) (hname : d.name = d'.name)
    (hperm : (d.reach v).Perm (d'.reach v)) (hinj : ∀ a ∈ d.reach v, ∀ b ∈ d.reach v, d.name a = d.name b → a = b)
    (hs : d.single v = d'.single v) (ho : d.overView v = d'.overView v)
    (hd : d.overDagless v = d'.overDagless v) :
    refusal d v = refusal d' v := by
  -- The policy reasons agree.
  have hpr : policyRefusal d v = policyRefusal d' v := by
    -- Pick from the same collections, by the same names.
    unfold policyRefusal
    -- Rewrite the second node's policy and names as the first's.
    rw [← hpol, ← hname]
    -- The filtered lists hold the same collections, and names on them are all different.
    rw [pickLeast_same_members d.name _ _ (fun c => (hperm.filter d.policy).mem_iff)
      (fun a ha b hb => hinj a (List.mem_filter.1 ha).1 b (List.mem_filter.1 hb).1)]
  -- And the scope and the source agree, so the whole rule does.
  unfold refusal; rw [hpr, hs, ho, hd]

/-! ## RED: the old rule that refused encrypted reads -/

-- The old rule: also refuse a view that reads an encrypted field. `encReads` says whether the
-- view reads a field that is encrypted on this node.
def oldEligible (d : Defs C) (encReads : C → Bool) (v : C) : Bool := eligible d v && !encReads v

-- RED: the old rule refuses a view over public sources only because it reads an encrypted
-- field, which the encrypted skip (`ViewEncryptedSkip.lean`) already keeps out of every output.
theorem red_old_rule_refuses_encrypted_reads :
    ∃ (d : Defs Nat) (encReads : Nat → Bool), eligible d 0 = true ∧ oldEligible d encReads 0 = false := by
  -- No policies anywhere, view 0 Single; it reads an encrypted field.
  refine ⟨⟨fun _ => false, fun _ => [], fun _ => [1], fun _ => true, fun _ => false, fun _ => false⟩, fun _ => true, ?_, ?_⟩
  -- Eligible under the rule.
  · rfl
  -- Refused under the old rule.
  · rfl

/-! ## RED: a rule that ignores the scope -/

-- The rule without its scope step: only the policies decide.
def eligibleIgnoringScope (d : Defs C) (v : C) : Bool := (policyRefusal d v).isNone

-- RED: a rule that ignores the scope counts a view eligible whose active definition is not
-- Single, a view whose sync is not built yet; the rule refuses it.
theorem red_scope_unchecked :
    ∃ (d : Defs Nat), eligibleIgnoringScope d 0 = true ∧ eligible d 0 = false := by
  -- No policies anywhere; view 0 is not Single.
  refine ⟨⟨fun _ => false, fun _ => [], fun _ => [1], fun _ => false, fun _ => false, fun _ => false⟩, ?_, ?_⟩
  -- The policies alone pass it.
  · rfl
  -- The rule refuses it for its scope.
  · rfl

/-! ## RED: a rule that ignores a source that is a view -/

-- The rule without its last step: the policies and the scope decide.
def eligibleIgnoringViewSource (d : Defs C) (v : C) : Bool := (policyRefusal d v).isNone && d.single v

-- RED: a rule that stops at the scope counts a Single view over another view eligible. Its node
-- stores no groups for it, so it would be added to sync and then silently never sent.
theorem red_view_source_unchecked :
    ∃ (d : Defs Nat), eligibleIgnoringViewSource d 0 = true ∧ eligible d 0 = false := by
  -- No policies anywhere; view 0 is Single and reads another view.
  refine ⟨⟨fun _ => false, fun _ => [], fun _ => [1], fun _ => true, fun _ => true, fun _ => false⟩, ?_, ?_⟩
  -- The policies and the scope pass it.
  · rfl
  -- The rule refuses it for its source.
  · rfl

-- The rule without its last check.
def eligibleIgnoringDagless (d : Defs C) (v : C) : Bool :=
  -- The policies, the scope and whether the source is a view, and nothing more.
  (policyRefusal d v).isNone && d.single v && !d.overView v

-- RED: a rule without the last check counts a Single view over a `@dagless` collection
-- eligible. Its node stores no groups for it, so it would be added and then never sent.
theorem red_dagless_source_unchecked :
    ∃ (d : Defs Nat), eligibleIgnoringDagless d 0 = true ∧ eligible d 0 = false := by
  -- No policies anywhere; view 0 is Single and reads a dagless collection.
  refine ⟨⟨fun _ => false, fun _ => [], fun _ => [1], fun _ => true, fun _ => false, fun _ => true⟩, ?_, ?_⟩
  -- The policies, the scope and the view check pass it.
  · rfl
  -- The rule refuses it for its source.
  · rfl

/-! ## Both directions -/

-- A version moves from `s` to `r` when the sender sends it and the receiver admits it, each
-- checking the view against its own definitions.
def delivered (s r : Defs C) (v : C) : Bool := eligible s v && eligible r v

-- A delivered version's view is eligible on both nodes.
theorem delivered_eligible_both (s r : Defs C) (v : C) (h : delivered s r v = true) :
    eligible s v = true ∧ eligible r v = true := by
  -- Both halves of the conjunction.
  simpa [delivered] using h

-- RED: checking only when sending.
def deliveredSendOnly (s _r : Defs C) (v : C) : Bool := eligible s v

-- RED: with the check on the sender only, a receiver whose source has a policy admits a
-- version of a view that is not eligible on it.
theorem red_send_only_check_admits_ineligible :
    ∃ (s r : Defs Nat), deliveredSendOnly s r 0 = true ∧ eligible r 0 = false := by
  -- The sender holds source 1 public; the receiver holds it under a policy; Single on both.
  refine ⟨⟨fun _ => false, fun _ => [], fun _ => [1], fun _ => true, fun _ => false, fun _ => false⟩,
    ⟨fun c => c == 1, fun _ => [], fun _ => [1], fun _ => true, fun _ => false, fun _ => false⟩, ?_, ?_⟩
  -- The sender sends.
  · rfl
  -- The view is not eligible on the receiver.
  · rfl

/-! ## The receive gate's verdict on a direct push -/

-- What the receive gate answers a direct view push.
inductive Verdict where
  -- Take it: store, and admit once its items are local.
  | take
  -- Refuse: the view is not eligible for sync here (`ViewNotSyncable`).
  | notSyncable
  -- Refuse: this node maintains the view, and takes no other node's versions of it yet
  -- (`ViewMaintainedHere`).
  | maintainedHere
  -- Refuse: the pushed definition is neither served nor building here (`ViewDefinitionNotServed`).
  | notServed
  -- Refuse: the header or an item the push carries is invalid (`ViewBlockInvalid`).
  | invalid
  deriving DecidableEq

-- One live generation of the view on the receiving node, as the receive gate sees it: the
-- served one, or the one being built. A node changing role can hold one of each role at once
-- (serving pulled output while it rebuilds the view from sources it has just gained), so the
-- role belongs to the generation, not to the node.
structure LiveGen where
  -- This generation maintains the view: it is rebuilt from this node's own sources.
  maintained : Bool
  -- This generation's definition is the one the push names.
  servesPushed : Bool
  deriving DecidableEq

-- The generations a taken push is admitted into: the live view-only ones under its definition.
-- A maintained generation is never one of them.
def admitsInto (gens : List LiveGen) : List LiveGen :=
  -- Keep the view-only generations whose definition the push names.
  gens.filter (fun g => !g.maintained && g.servesPushed)

-- The verdict, in the order the user chose: a view this node does not hold is not served; a
-- held view not eligible here is not syncable; a view every live generation of which is
-- maintained takes nothing from peers yet; otherwise some live view-only generation must have
-- the pushed definition; and the blocks the push carries must be valid under it.
def receive (held eligibleHere : Bool) (gens : List LiveGen) (valid : Bool) : Verdict :=
  -- No definition of the view here: nothing to decide eligibility from.
  if !held then .notServed
  -- Not eligible here, whatever definition was pushed.
  else if !eligibleHere then .notSyncable
  -- Every live generation maintains the view: none would take another node's version, until
  -- admission on maintaining nodes is built. A node with a live view-only generation goes on.
  else if gens.all (·.maintained) then .maintainedHere
  -- No live view-only generation has the pushed definition.
  else if (admitsInto gens).isEmpty then .notServed
  -- Served, but a block it carries is invalid: the whole push is refused.
  else if !valid then .invalid
  -- Eligible, taken by a view-only generation, and valid: take it.
  else .take

-- A push is taken only when the view is held and eligible here, some live view-only
-- generation has its definition, and every block it carries is valid.
theorem receive_take_needs_all (held e : Bool) (gens : List LiveGen) (v : Bool)
    (h : receive held e gens v = .take) :
    held = true ∧ e = true ∧ (admitsInto gens).isEmpty = false ∧ v = true := by
  -- Name the two facts about the generations the verdict reads, and try every value.
  unfold receive at h
  cases ha : gens.all (·.maintained) <;> cases hi : (admitsInto gens).isEmpty <;>
    rw [ha, hi] at h <;> cases held <;> cases e <;> cases v <;> simp at h <;> simp [hi]

-- A view not eligible here is never taken, whatever the generations or the push.
theorem receive_ineligible_never_taken (held : Bool) (gens : List LiveGen) (v : Bool) :
    receive held false gens v ≠ .take := by
  -- The eligibility guard answers before any generation is looked at.
  cases held <;> simp [receive]

-- A node every live generation of which maintains the view never takes another node's version.
theorem receive_maintained_never_taken (held e : Bool) (gens : List LiveGen) (v : Bool)
    (hm : gens.all (·.maintained) = true) : receive held e gens v ≠ .take := by
  -- The maintained guard answers before the definition and the blocks are looked at.
  cases held <;> cases e <;> simp [receive, hm]

-- `ViewMaintainedHere` is given exactly when the view is held and eligible here and every live
-- generation maintains it: never while a live view-only generation would take the push.
theorem receive_maintained_iff (held e : Bool) (gens : List LiveGen) (v : Bool) :
    receive held e gens v = .maintainedHere ↔
      held = true ∧ e = true ∧ gens.all (·.maintained) = true := by
  -- Name the two facts about the generations the verdict reads, and try every value.
  unfold receive
  cases ha : gens.all (·.maintained) <;> cases hi : (admitsInto gens).isEmpty <;>
    cases held <;> cases e <;> cases v <;> simp

-- A taken push is admitted into no maintained generation: the build a node runs from its own
-- sources never holds another node's version.
theorem admitsInto_view_only (gens : List LiveGen) (g : LiveGen) (h : g ∈ admitsInto gens) :
    g.maintained = false := by
  -- Membership in the filter means the filter's test passed.
  simp [admitsInto] at h
  -- Its first half is that the generation is view-only.
  exact h.2.1

-- The change of role, view-only to maintaining: the node serves pulled output (view-only) while
-- it rebuilds from its own sources (maintained), both under the pushed definition. A valid push
-- is taken, and it lands in the served output only, not in the build.
theorem receive_during_role_change :
    receive true true [⟨false, true⟩, ⟨true, true⟩] true = .take ∧
      admitsInto [⟨false, true⟩, ⟨true, true⟩] = [⟨false, true⟩] := by
  -- Both halves compute.
  decide

-- A push is called invalid only when the view is held and eligible here and a live view-only
-- generation has its definition: the one the blocks were checked against.
theorem receive_invalid_last (held e : Bool) (gens : List LiveGen) (v : Bool)
    (h : receive held e gens v = .invalid) :
    held = true ∧ e = true ∧ (admitsInto gens).isEmpty = false ∧ v = false := by
  -- Name the two facts about the generations the verdict reads, and try every value.
  unfold receive at h
  cases ha : gens.all (·.maintained) <;> cases hi : (admitsInto gens).isEmpty <;>
    rw [ha, hi] at h <;> cases held <;> cases e <;> cases v <;> simp at h <;> simp [hi]

-- The bug the per-generation role fixes: one node-wide "maintained" flag, set as soon as any
-- live generation maintains the view.
def receiveNodeFlag (held eligibleHere : Bool) (gens : List LiveGen) (valid : Bool) : Verdict :=
  -- Not held, or not eligible: as before.
  if !held then .notServed
  else if !eligibleHere then .notSyncable
  -- Bug: any maintained generation refuses for the whole node.
  else if gens.any (·.maintained) then .maintainedHere
  -- Otherwise as before.
  else if (admitsInto gens).isEmpty then .notServed
  else if !valid then .invalid
  else .take

-- RED witness: with the node-wide flag, a node changing role refuses a push its served output
-- would take, so the sender stops pushing and that output goes stale until the rebuild ends.
theorem red_node_flag_refuses_served_output :
    receiveNodeFlag true true [⟨false, true⟩, ⟨true, true⟩] true = .maintainedHere ∧
      (admitsInto [⟨false, true⟩, ⟨true, true⟩]).isEmpty = false := by
  -- Both halves compute.
  decide

/-! ## The order of `SyncDocuments`' errors on a view -/

-- Why a `SyncDocuments` naming a view fails, given the view listing's `Sync` reasons as `R`.
inductive SyncError (R : Type) where
  -- The call names docIDs, but a view is synced whole.
  | docIDsGiven
  -- The view does not sync here: the reason the view listing's `Sync` gives (policy, scope,
  -- `OnDemand`, truncated, in that order, as `defra.view.sync.eligibility` orders them).
  | notSyncing (reason : R)
  -- Every live generation maintains the view, so it takes no other node's versions yet.
  | maintainedHere
  deriving DecidableEq

-- The error a `SyncDocuments` of a view gives, if any: first what is wrong with the request
-- itself, then why the view does not sync here, then that this node maintains it. From most
-- permanent to most transient, as add-collection orders its errors and as the push refusals
-- put `ViewNotSyncable` before `ViewMaintainedHere`.
def syncDocumentsError {R : Type} (docIDsGiven : Bool) (syncReason : Option R)
    (gens : List LiveGen) : Option (SyncError R) :=
  -- A non-empty `docIDs` is a mistake in the request: reported whatever the node holds.
  if docIDsGiven then some .docIDsGiven
  -- The view listing's `Sync` reason, when the view does not sync here.
  else match syncReason with
    | some r => some (.notSyncing r)
    -- Every live generation maintains the view: the same rule as the receive gate's.
    | none => if gens.all (·.maintained) then some .maintainedHere else none

-- A request naming docIDs always gets the docIDs error, whatever the view's state here.
theorem syncDocuments_docIDs_first {R : Type} (r : Option R) (gens : List LiveGen) :
    syncDocumentsError true r gens = some .docIDsGiven := by
  -- The first guard answers.
  simp [syncDocumentsError]

-- Without docIDs, a view that does not sync here gives its listing reason, even on a node
-- that maintains it.
theorem syncDocuments_reason_before_maintained {R : Type} (r : R) (gens : List LiveGen) :
    syncDocumentsError false (some r) gens = some (.notSyncing r) := by
  -- The second guard answers.
  simp [syncDocumentsError]

-- `SyncDocuments` fails with maintained-here exactly when the request names no docIDs, the view
-- syncs here, and every live generation maintains it: never while a view-only generation is live.
theorem syncDocuments_maintained_iff {R : Type} (d : Bool) (r : Option R) (gens : List LiveGen) :
    syncDocumentsError d r gens = some .maintainedHere ↔
      d = false ∧ r = none ∧ gens.all (·.maintained) = true := by
  -- Name the fact about the generations, and try every value of each input.
  unfold syncDocumentsError
  cases ha : gens.all (·.maintained) <;> cases d <;> cases r <;> simp [ha]

-- The refusals come in one fixed order, and the first that applies is the answer: a view not
-- held is not served whatever else holds; a held view not eligible here is not syncable,
-- whatever its generations; a held, eligible view every live generation of which is maintained
-- is refused for that, even for a definition it does not serve or an invalid block; only then
-- come the definition (some live view-only generation must have it) and, last, the blocks.
theorem receive_precedence (e : Bool) (gens : List LiveGen) (v : Bool) :
    receive false e gens v = .notServed ∧
      receive true false gens v = .notSyncable ∧
      (gens.all (·.maintained) = true → receive true true gens v = .maintainedHere) ∧
      (gens.all (·.maintained) = false → (admitsInto gens).isEmpty = true →
        receive true true gens v = .notServed) ∧
      (gens.all (·.maintained) = false → (admitsInto gens).isEmpty = false →
        receive true true gens false = .invalid) ∧
      (gens.all (·.maintained) = false → (admitsInto gens).isEmpty = false →
        receive true true gens true = .take) := by
  -- Name the two facts about the generations the verdict reads, and try every value.
  unfold receive
  cases ha : gens.all (·.maintained) <;> cases hi : (admitsInto gens).isEmpty <;>
    cases e <;> cases v <;> simp

end ViewEligibilityRule
