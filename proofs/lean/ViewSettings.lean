/-!
# A view's three local settings

The story. Each node chooses, per view, three settings of its own: how it
stores the view's output (`ViewStorage`), whether it merges competing group
heads by running the view again (`ViewHeadMerge`), and which source versions
it keeps for the view (`ViewSourceRetention`). They are set by a directive in
the view's SDL or patched through `patch_collection`, by name. They are never
synced and never part of a version ID. `ViewStorage` replaces the old
`IsMaterialized` flag in stored and wire data; the SDL directive
`@materialized` is refused, not mapped.

Who acts: a user setting or patching a value; the node receiving or creating
a new version of the view. What can happen: any string is offered as a value;
a new version arrives on any branch of the definition chain. What must never
happen: a valid name is refused or misread, an invalid one accepted, an old
`IsMaterialized` value read as the wrong storage, a view another node made
stored here before this node's user asked for it, `@dagless` on a view taken
for anything but its storage, a new version taking its
local values from a version this node never used, or a version delivered twice
losing what this node patched on it in between.

We prove:

* each enum's names parse back to their value and only to it
  (`parse_print_*`, `print_parse_*`), and a value outside the enum is refused
  naming the setting, the value and every allowed name (`check_refuses`);
* a view added here starts `Dagless` and one received from a peer starts
  `OnDemand`, both with `Off` and `NoHistory` (`defaults_are`), so neither
  syncs until a user says so (`defaults_do_not_sync`), and a received one
  stores nothing (`received_stores_nothing`);
* `@dagless` on a view gives the storage `@storage(mode: Dagless)` gives
  (`dagless_is_shorthand`), and is refused beside any other mode and no other
  time (`dagless_refused_iff`);
* `IsMaterialized` maps to `ViewStorage` (true → `Materialized`, false →
  `OnDemand`) and back wherever it can (`toIs_ofIs`, `ofIs_toIs`), but not for
  `Dagless`, which has no flag of its own (`dagless_not_roundtrip`);
  the two schema validators refuse exactly what they refused before
  (`no_query_refused_same`, `policy_refused_same`);
* a new version's local values are this node's previously active version's,
  whatever its parent (`carry_ignores_parent`), which a parent-based rule
  would get wrong (`parent_rule_differs`); they are copied once, at arrival
  (`arrive_copies`, `later_patch_stays_put`); a version that arrives again
  changes nothing (`arrive_held`), so it keeps a patch made since
  (`patch_survives_rearrival`), which copying on every arrival would lose
  (`copy_every_time_loses_patch`); an inactive version can be
  patched and keeps its patch when activated (`patch_survives_activation`);
  and patching a local value never changes a version ID (`patch_keeps_id`).

The Rust this models: `crates/foundation/schema/src/view_settings.rs`
(`ViewStorage`, `ViewHeadMerge`, `ViewSourceRetention`, `ViewSetting`, and
the `IsMaterialized` flag read as `ViewStorage`), their fields on
`CollectionVersion` in `crates/foundation/schema/src/collection.rs`, the
validators in `crates/foundation/schema/src/definition_validation/global_validators.rs`
(`validate_collection_materialized`, `validate_materialized_has_no_policy`,
`validate_view_settings_on_views`), the `@storage`, `@headMerge` and
`@sourceRetention` directives in `crates/engine/query/src/sdl_parse/fields.rs`
(`parse_view_setting`, `view_storage`, which settles `@dagless` and the
default of an added view), the patch check in
`crates/database/db/src/definition/patch/validate.rs` (`check_view_settings`),
and the merge handler that copies a received version's local values from the
version active here, and returns early for a version this node already holds,
`crates/database/db/src/merge/merge_handler/definition.rs`
(`active_view_settings`, `process_collection_definition_delta_merge`; a
placeholder it holds has no local values yet, so it counts as new).
-/

namespace ViewSettings

/-! ## The enums and their names -/

/-- How this node holds a view's output. -/
inductive Storage where
  -- The output stored as plain rows; never syncs.
  | dagless
  -- Nothing stored: each query runs live; never syncs.
  | onDemand
  -- The output stored as view blocks with a tree over them; syncs.
  | materialized
  deriving DecidableEq, Repr

/-- Whether this node merges competing group heads by running the view again. -/
inductive HeadMerge where
  -- Serve the winning head.
  | off
  -- Fetch what differs and run the view again.
  | reExecute
  deriving DecidableEq, Repr

/-- Which source versions this node keeps for the view. -/
inductive Retention where
  -- Every version of every document a group version ever named.
  | preserveHistory
  -- Nothing extra.
  | noHistory
  deriving DecidableEq, Repr

/-- Every storage value, in declaration order. -/
def storages : List Storage := [.dagless, .onDemand, .materialized]
/-- Every head merge value. -/
def headMerges : List HeadMerge := [.off, .reExecute]
/-- Every retention value. -/
def retentions : List Retention := [.preserveHistory, .noHistory]

/-- The name a storage value is written as. -/
def printStorage : Storage → String
  | .dagless => "Dagless"
  | .onDemand => "OnDemand"
  | .materialized => "Materialized"

/-- The name a head merge value is written as. -/
def printHeadMerge : HeadMerge → String
  | .off => "Off"
  | .reExecute => "ReExecute"

/-- The name a retention value is written as. -/
def printRetention : Retention → String
  | .preserveHistory => "PreserveHistory"
  | .noHistory => "NoHistory"

/-- Read a name: the value among `all` that prints as it, if any. -/
def parseWith {V : Type} (all : List V) (print : V → String) (s : String) : Option V :=
  -- The first value whose name is exactly the string.
  all.find? (fun v => decide (print v = s))

/-- Whatever `find?` returns satisfies its test. -/
theorem find_some {V : Type} (p : V → Bool) : ∀ (l : List V) (v : V),
    l.find? p = some v → p v = true
  -- Nothing found in an empty list.
  | [], _, h => by simp at h
  -- The head passes and is returned, or the search goes on in the tail.
  | x :: xs, v, h => by
    cases hx : p x
    · -- The head fails: the search went on in the tail.
      simp only [List.find?, hx] at h
      exact find_some p xs v h
    · -- The head passes: it is what was returned.
      simp only [List.find?, hx, Option.some.injEq] at h
      subst h
      exact hx

/-- **Only a name parses.** A string that parses is the name of what it parsed to. -/
theorem print_parse {V : Type} (all : List V) (print : V → String) (s : String) (v : V)
    (h : parseWith all print s = some v) : print v = s := by
  -- The value found passed the test "its name is `s`".
  have := find_some _ all v h
  simpa using this

/-- Every storage name parses back to its value. -/
theorem parse_print_storage (v : Storage) :
    parseWith storages printStorage (printStorage v) = some v := by
  cases v <;> decide
/-- Every head merge name parses back to its value. -/
theorem parse_print_headMerge (v : HeadMerge) :
    parseWith headMerges printHeadMerge (printHeadMerge v) = some v := by
  cases v <;> decide
/-- Every retention name parses back to its value. -/
theorem parse_print_retention (v : Retention) :
    parseWith retentions printRetention (printRetention v) = some v := by
  cases v <;> decide

/-- A refusal: the setting, the value offered, and the allowed names. -/
structure Refusal where
  -- The setting's name, such as `ViewStorage`.
  setting : String
  -- The value that was offered.
  value : String
  -- Every allowed name, in order.
  allowed : List String

/-- Check a directive or patched value: the value, or a refusal naming all three. -/
def check {V : Type} (setting : String) (all : List V) (print : V → String) (s : String) :
    Except Refusal V :=
  -- A name that parses is accepted; anything else is refused.
  match parseWith all print s with
  | some v => .ok v
  | none => .error ⟨setting, s, all.map print⟩

/-- **A value outside the enum is refused**, naming the setting, the value and
    every allowed name; a name inside it is accepted as its value. -/
theorem check_refuses {V : Type} (setting : String) (all : List V) (print : V → String)
    (s : String) (h : parseWith all print s = none) :
    check setting all print s = .error ⟨setting, s, all.map print⟩ := by
  -- The refusal branch.
  simp [check, h]

/-- A name that parses is accepted as its value. -/
theorem check_accepts {V : Type} (setting : String) (all : List V) (print : V → String)
    (s : String) (v : V) (h : parseWith all print s = some v) :
    check setting all print s = .ok v := by
  -- The accepting branch.
  simp [check, h]

/-! ## Defaults -/

/-- A version's three local values. -/
structure Local where
  -- How the output is held.
  storage : Storage
  -- Whether competing heads are re-executed.
  headMerge : HeadMerge
  -- Which source versions are kept.
  retention : Retention
  deriving DecidableEq, Repr

/-- The values a view added on this node starts with when nothing sets them. -/
def added : Local := ⟨.dagless, .off, .noHistory⟩
/-- The values a view's first version received from a peer starts with. -/
def received : Local := ⟨.onDemand, .off, .noHistory⟩

/-- **The defaults are as #5852 states.** -/
theorem defaults_are :
    added = ⟨.dagless, .off, .noHistory⟩ ∧ received = ⟨.onDemand, .off, .noHistory⟩ :=
  ⟨rfl, rfl⟩

/-- Whether a view with this storage may sync. -/
def syncs : Storage → Bool
  -- Only view blocks travel, and only `Materialized` writes them.
  | .materialized => true
  | .dagless => false
  | .onDemand => false

/-- Whether this storage keeps any of the view's output on this node. -/
def stores : Storage → Bool
  | .onDemand => false
  | .dagless => true
  | .materialized => true

/-- **Syncing is chosen, never a default.** -/
theorem defaults_do_not_sync : syncs added.storage = false ∧ syncs received.storage = false :=
  ⟨rfl, rfl⟩

/-- **A node stores no output of another node's view until told to.** -/
theorem received_stores_nothing : stores received.storage = false := rfl

/-! ## `@dagless` on a view -/

/-- The storage an added view's directives give: `dagless` says whether `@dagless`
    is there, and `mode` is what `@storage` names, if it is there. `none` is a refusal. -/
def viewStorage (dagless : Bool) (mode : Option Storage) : Option Storage :=
  match dagless, mode with
  -- `@dagless` alone means `Dagless`.
  | true, none => some .dagless
  -- Beside `@storage`, both must say the same.
  | true, some m => if m = .dagless then some .dagless else none
  -- `@storage` alone means what it names.
  | false, some m => some m
  -- Neither: the default of an added view.
  | false, none => some added.storage

/-- **`@dagless` is `@storage(mode: Dagless)`.** -/
theorem dagless_is_shorthand : viewStorage true none = viewStorage false (some .dagless) := rfl

/-- **It is refused beside another mode, and at no other time.** -/
theorem dagless_refused_iff (d : Bool) (m : Option Storage) :
    viewStorage d m = none ↔ d = true ∧ ∃ s, m = some s ∧ s ≠ .dagless := by
  -- Every combination of the two directives, one by one.
  cases d <;> rcases m with _ | s <;> (try cases s) <;> simp [viewStorage]

/-! ## `IsMaterialized` in stored and wire data -/

/-- Read an old `IsMaterialized` flag as a storage value. -/
def ofIs : Bool → Storage
  -- Materialized: stored.
  | true => .materialized
  -- Not materialized: computed live.
  | false => .onDemand

/-- The `IsMaterialized` flag a storage value implies: anything stored is materialized. -/
def toIs : Storage → Bool
  | .dagless => true
  | .onDemand => false
  | .materialized => true

/-- **Old flags survive.** Reading a flag and writing it back gives the same flag. -/
theorem toIs_ofIs (b : Bool) : toIs (ofIs b) = b := by
  cases b <;> rfl

/-- **Storage values with a flag of their own survive.** -/
theorem ofIs_toIs (v : Storage) (h : v ≠ .dagless) : ofIs (toIs v) = v := by
  cases v
  · exact (h rfl).elim
  · rfl
  · rfl

/-- `Dagless` has no flag of its own: through the flag it comes back
    as `Materialized`. -/
theorem dagless_not_roundtrip : ofIs (toIs .dagless) ≠ .dagless := by
  decide

/-- Old rule: a collection with no query cannot be non-materialized. -/
def oldNoQueryRefused (isMaterialized hasQuery : Bool) : Bool := !isMaterialized && !hasQuery
/-- New rule: a collection with no query cannot be `OnDemand`. -/
def newNoQueryRefused (v : Storage) (hasQuery : Bool) : Bool := decide (v = .onDemand) && !hasQuery

/-- **The no-query validator refuses what it refused.** -/
theorem no_query_refused_same (v : Storage) (q : Bool) :
    newNoQueryRefused v q = oldNoQueryRefused (toIs v) q := by
  cases v <;> cases q <;> decide

/-- Old rule: a materialized view cannot have a policy. -/
def oldPolicyRefused (isMaterialized hasQuery hasPolicy : Bool) : Bool :=
  isMaterialized && hasQuery && hasPolicy
/-- New rule: a view stored either way cannot have a policy. -/
def newPolicyRefused (v : Storage) (hasQuery hasPolicy : Bool) : Bool :=
  !decide (v = .onDemand) && hasQuery && hasPolicy

/-- **The policy validator refuses what it refused.** -/
theorem policy_refused_same (v : Storage) (q p : Bool) :
    newPolicyRefused v q p = oldPolicyRefused (toIs v) q p := by
  cases v <;> cases q <;> cases p <;> decide

/-! ## Carrying local values to a new version -/

/-- A view version: its ID and its parent in the definition chain. -/
structure Version where
  -- The version's ID.
  id : Nat
  -- The version it was derived from, if any.
  parent : Option Nat

/-- What a node knows: its local values per version, and its active version. -/
structure Node where
  -- This node's local values for each version it holds.
  locals : Nat → Option Local
  -- The version active on this node, if any.
  active : Option Nat

/-- The values a new version starts with on this node: the previously active
    version's, or a received view's when no version was active. -/
def carry (n : Node) (_v : Version) : Local :=
  -- Only the active version is consulted; the parent is not.
  match n.active.bind n.locals with
  | some l => l
  | none => received

/-- **The parent chain is ignored.** Two versions that differ only in their
    parent start with the same local values. -/
theorem carry_ignores_parent (n : Node) (id : Nat) (p₁ p₂ : Option Nat) :
    carry n ⟨id, p₁⟩ = carry n ⟨id, p₂⟩ := rfl

/-- **It is the previously active version's values.** -/
theorem carry_active (n : Node) (v : Version) (a : Nat) (l : Local)
    (ha : n.active = some a) (hl : n.locals a = some l) : carry n v = l := by
  simp [carry, ha, hl]

/-- A rule that took the parent's values instead. -/
def carryParent (n : Node) (v : Version) : Local :=
  match v.parent.bind n.locals with
  | some l => l
  | none => received

/-- A node with two versions of a view, on sibling branches. -/
def siblingNode : Node :=
  -- Version 1 is `Materialized`; version 2, active, was set to `OnDemand`.
  ⟨fun i => if i = 1 then some ⟨.materialized, .off, .noHistory⟩
      else if i = 2 then some ⟨.onDemand, .off, .noHistory⟩ else none, some 2⟩

/-- **The guard is needed.** On `siblingNode`, a version 3 received on a sibling
    branch from parent 1 keeps `OnDemand` under the rule, while a parent-based
    rule would turn the view's storage back to `Materialized`. -/
theorem parent_rule_differs :
    carry siblingNode ⟨3, some 1⟩ ≠ carryParent siblingNode ⟨3, some 1⟩ := by
  decide

/-- Copying on every arrival, held or not: the version's local values become
    the active version's, whatever they were. -/
def copyIn (n : Node) (v : Version) : Node :=
  -- Only this version's entry changes; the active version stays as it was.
  { n with locals := fun i => if i = v.id then some (carry n v) else n.locals i }

/-- A version arrives (received or created). One this node does not hold gets
    its local values now, copied from the version active at arrival and stored
    with it; one it already holds is left alone. -/
def arrive (n : Node) (v : Version) : Node :=
  -- Does this node already have local values for the version?
  match n.locals v.id with
  -- It does: the version was held, so nothing changes.
  | some _ => n
  -- It does not: copy the active version's values in.
  | none => copyIn n v

/-- A patch sets one version's local values, whether it is active or not. -/
def patch (n : Node) (id : Nat) (l : Local) : Node :=
  -- Only that version's entry changes.
  { n with locals := fun i => if i = id then some l else n.locals i }

/-- Activation makes a version the active one and leaves every local value alone. -/
def activate (n : Node) (id : Nat) : Node :=
  -- Only the active pointer moves.
  { n with active := some id }

/-- **Copied at arrival.** A version this node did not hold arrives with the
    values the active version had at that moment. -/
theorem arrive_copies (n : Node) (v : Version) (new : n.locals v.id = none) :
    (arrive n v).locals v.id = some (carry n v) := by
  -- The version is not held, so its entry is the copy.
  simp [arrive, new, copyIn]

/-- **Arriving again changes nothing.** A version this node already holds
    leaves the node as it was. -/
theorem arrive_held (n : Node) (v : Version) (l : Local) (held : n.locals v.id = some l) :
    arrive n v = n := by
  -- The version is held, so `arrive` takes its first branch.
  simp [arrive, held]

/-- **A patch survives a second delivery.** A version patched on this node and
    then delivered again keeps the patched values. -/
theorem patch_survives_rearrival (n : Node) (v : Version) (l : Local) :
    (arrive (patch n v.id l) v).locals v.id = some l := by
  -- The patch gave the version local values, so it is held.
  have held : (patch n v.id l).locals v.id = some l := by simp [patch]
  -- Arriving again leaves the node, and so the patch, as it was.
  rw [arrive_held _ v l held, held]

/-- **The held check is needed.** On `siblingNode`, version 3 patched to
    `Materialized` and delivered again would go back to the active version's
    `OnDemand` if every arrival copied the values in. -/
theorem copy_every_time_loses_patch :
    (copyIn (patch siblingNode 3 ⟨.materialized, .off, .noHistory⟩) ⟨3, some 1⟩).locals 3
      ≠ some ⟨.materialized, .off, .noHistory⟩ := by
  decide

/-- **An inactive version can be patched, and keeps its patch when activated.** -/
theorem patch_survives_activation (n : Node) (id : Nat) (l : Local) :
    (activate (patch n id l) id).locals id = some l := by
  -- Activation does not touch local values; the patch set this entry.
  simp [activate, patch]

/-- **A later patch of the old active version does not reach an arrived one.**
    Values are copied once, at arrival, never read through again. -/
theorem later_patch_stays_put (n : Node) (v : Version) (old : Nat) (l : Local)
    (new : n.locals v.id = none) (h : old ≠ v.id) :
    (patch (arrive n v) old l).locals v.id = some (carry n v) := by
  -- The patch changes another entry; the arrived entry is still the copy.
  have h' : v.id ≠ old := fun e => h e.symm
  simp [patch, arrive, new, copyIn, h']

/-- A collection version: synced fields (their content decides the ID) and local ones. -/
structure CollectionVersion (S : Type) where
  -- The synced definition.
  synced : S
  -- This node's local values.
  locals : Local

/-- **A patch of a local value never changes the version ID**, for any ID
    computed from the synced fields. -/
theorem patch_keeps_id {S I : Type} (versionId : S → I) (c : CollectionVersion S) (l : Local) :
    versionId ({ c with locals := l }).synced = versionId c.synced := rfl

end ViewSettings
