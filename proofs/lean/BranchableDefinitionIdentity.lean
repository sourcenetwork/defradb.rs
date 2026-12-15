import Std

/-!
# BranchableDefinitionIdentity: a collection's definition says whether its
# history is branchable, whether or not the schema declares a governance root

The story, in plain words.

* Who acts: an author node parses a schema (`type User @branchable { name: String }`)
  and computes the collection's ID as a hash over the definition's delta. Later,
  a peer node that declares no SDL learns the collection from the author's
  definition block alone (`SyncCollectionVersions`), rebuilds the definition
  from that delta, activates it, and pulls the collection's history
  (`SyncBranchableCollection`).
* What can happen: the peer holds only the block, so the flag is either in the
  delta or nowhere. With the flag it replicates and stores the collection as
  branchable; without it, it stores the collection flat and refuses the pull.
* What must never happen: a branchable collection reaches a peer that cannot
  tell it from a flat one, so the same schema is two different collections on
  two nodes (#4291). Nor may carrying the flag change the bytes of a
  collection anyone already holds: a flat collection's identity stays exactly
  as it was, and a governed collection's does too.

The hash and the DAG-CBOR bytes are the assumed boundary, as in
`Cid/Determinism.lean`: equal deltas give equal IDs, different deltas give
different IDs. DAG-CBOR writes a map whose keys are written once each, so the
model's identity is that map. A commitment enters the map only when it is
written, which is what `skip_serializing_if` in the Rust payload does.

Rust anchors:
* `crates/foundation/schema/src/cid.rs` `build_collection_delta`: writes the
  governance root, the policy and the branchable flag into the delta. The root
  and the policy are written only under a declared root; the flag is written
  for every schema. Modeled by `encode`; the code before #4291, which wrote the
  flag under the same gate, is modeled by `encodeGated`.
* `crates/foundation/schema/src/cid.rs` `Commitments` and
  `generate_collection_cid_governed`: what an identity commits to, and the CID
  over the delta. Modeled by `Delta` and `identity`.
* `crates/foundation/defra-core/src/block_delta.rs`
  `CollectionDefinitionDeltaPayload` and `with_branchable`: the payload's
  `branchable` entry, skipped when false (`is_false`), and its `governance` and
  `policy` entries, skipped when absent. Modeled by `encode`'s entries and the
  `base` it writes beside them.
* `crates/database/db/src/merge/merge_handler/definition.rs`
  `process_collection_definition_delta_merge`: a peer reads the flag back from
  the delta when it has no previous version. Modeled by `decode`.

Verify: `cd proofs/lean && lake build BranchableDefinitionIdentity`
-/

namespace BranchableDefinitionIdentity

/-- The entries a definition delta writes, as its encoding holds them: a key
and the value written under it. `none` is a key that is not written at all. -/
abbrev Entries := String → Option String

/-- A collection definition delta, as its identity sees it.

The base is everything that is not a commitment: the name, the priority, the
linked fields' names, the `@chunk` settings. It writes none of the three
commitment keys, so the model never reads one commitment's entry as another's. -/
structure Delta where
  /-- Everything that is not a commitment, by key. -/
  base : Entries
  /-- The `@governed` root claiming the collection, if the schema named one. -/
  root : Option String
  /-- Whether the schema declared `@branchable`. -/
  branchable : Bool
  /-- Whether this version binds a policy. Only a governed version ever does. -/
  policy : Bool
  /-- The base writes no governance entry of its own. -/
  base_governance : base "governance" = none
  /-- The base writes no policy entry of its own. -/
  base_policy : base "policy" = none
  /-- The base writes no branchable entry of its own. -/
  base_branchable : base "branchable" = none

/-- The map a definition's identity is a hash over: the base, then the
commitments this schema states.

Written exactly as `build_collection_delta` writes them, which is why the flag
appears in its own `match` arm, outside the root: `base_branchable` raises the
base's absent key to a written one whenever the schema says branchable. -/
def encode (d : Delta) : Entries :=
  -- One arm per commitment key, then whatever the base holds.
  fun key =>
    match key with
    -- The root is written when the schema declared one.
    | "governance" => d.root
    -- The policy is written only under a declared root, and only when bound.
    | "policy" => if d.root.isSome && d.policy then some "policy-cid" else none
    -- The flag is written for every schema, governed or not (#4291).
    | "branchable" => if d.branchable then some "true" else none
    -- Every other key is the base's, unchanged.
    | key => d.base key

/-- What a peer reads back out of a delta: whether the collection is
branchable. This is `process_collection_definition_delta_merge` taking
`payload.is_branchable` for a version it has no predecessor for. -/
def decode (entries : Entries) : Bool :=
  -- A written `true` is branchable; an absent key is flat.
  entries "branchable" == some "true"

/-- The code before #4291 wrote the flag under the governance root, so an
ungoverned schema's delta never held it. -/
def encodeGated (d : Delta) : Entries :=
  -- The same map, except the flag is written only under a declared root.
  fun key =>
    match key with
    -- The root is written when the schema declared one.
    | "governance" => d.root
    -- The policy is written only under a declared root, and only when bound.
    | "policy" => if d.root.isSome && d.policy then some "policy-cid" else none
    -- The bug: the flag is written only under a declared root.
    | "branchable" => if d.root.isSome && d.branchable then some "true" else none
    -- Every other key is the base's, unchanged.
    | key => d.base key

/-! ## A flat collection keeps the identity it had -/

/-- A definition whose schema states no commitment encodes to exactly the bytes
it wrote before branchability was carried, so its ID does not move. -/
theorem flat_keeps_its_identity (d : Delta) (hroot : d.root = none)
    (hpolicy : d.policy = false) (hflag : d.branchable = false) :
    encode d = d.base := by
  -- Two maps are equal when they agree on every key, so fix one.
  funext key
  -- Which of the three commitment keys it is, and otherwise the base's.
  by_cases hgov : key = "governance" <;>
    by_cases hpol : key = "policy" <;>
      by_cases hbra : key = "branchable" <;>
        -- In each case the matching entry is the base's absent one.
        simp [encode, hgov, hpol, hbra, hroot, hpolicy, hflag,
          d.base_governance, d.base_policy, d.base_branchable]

/-- A governed definition writes the same commitments before and after the
change, which is what keeps every governed identity where it was. -/
theorem governed_keeps_its_identity (d : Delta) (hroot : d.root = some root) :
    encode d = encodeGated d := by
  -- Two maps are equal when they agree on every key, so fix one.
  funext key
  -- Which of the three commitment keys it is, and otherwise the base's.
  by_cases hgov : key = "governance" <;>
    by_cases hpol : key = "policy" <;>
      by_cases hbra : key = "branchable" <;>
        -- With a root, `d.root.isSome` is true, so both encodings write the flag.
        simp [encode, encodeGated, hgov, hpol, hbra, hroot]

/-! ## The flag reaches the identity, and the peer reads it back -/

/-- A branchable schema's delta says so, whether or not it declared a root. -/
theorem branchable_is_written (d : Delta) (hflag : d.branchable = true) :
    encode d "branchable" = some "true" := by
  -- The flag's own arm writes `true` whenever the schema is branchable.
  simp [encode, hflag]

/-- A peer rebuilding an author's branchable definition from its block alone
holds the collection as branchable (#4291). -/
theorem peer_holds_it_branchable (d : Delta) (hflag : d.branchable = true) :
    decode (encode d) = true := by
  -- `decode` reads the entry `encode` just wrote.
  simp [decode, branchable_is_written d hflag]

/-- A flat definition reads back flat, so the flag cannot appear from nowhere. -/
theorem a_flat_definition_reads_back_flat (d : Delta) (hflag : d.branchable = false) :
    decode (encode d) = false := by
  -- The flag's arm writes nothing, and `decode` takes an absent key as flat.
  simp [decode, encode, hflag]

/-- Two definitions that differ only in branchability differ in their identity,
so two nodes cannot hold one collection and disagree about it. -/
theorem the_flag_is_in_the_identity (base : Entries) (root : Option String)
    (policy : Bool) (hgov : base "governance" = none) (hpol : base "policy" = none)
    (hbra : base "branchable" = none) :
    encode ⟨base, root, true, policy, hgov, hpol, hbra⟩ ≠
      encode ⟨base, root, false, policy, hgov, hpol, hbra⟩ := by
  -- Suppose the two identities agreed; then every key would hold the same.
  intro heq
  -- Look up the flag's key, which one writes and the other does not.
  have hwritten := congrFun heq "branchable"
  -- The branchable delta writes `true` there, the flat one writes nothing.
  simp [encode] at hwritten

/-! ## The bug this replaces: the gate kept the flag from an ungoverned delta -/

/-- Under the old gate an ungoverned branchable definition encoded to the flat
one's bytes, so a peer could not tell the two apart: it read the collection
flat and refused the history the author holds. -/
theorem gated_loses_an_ungoverned_flag :
    ∃ d : Delta, d.root = none ∧ d.branchable = true ∧
      decode (encodeGated d) = false := by
  -- A schema with no root, a branchable history, and the smallest base.
  refine ⟨⟨fun _ => none, none, true, false, rfl, rfl, rfl⟩, rfl, rfl, ?_⟩
  -- The gate writes no flag without a root, so the peer reads the collection
  -- flat while the author's definition says branchable.
  simp [decode, encodeGated]

end BranchableDefinitionIdentity
