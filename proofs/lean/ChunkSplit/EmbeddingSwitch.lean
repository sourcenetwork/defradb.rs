import Std

/-!
# ChunkSplit.EmbeddingSwitch: switching embeddings preserves chunk provenance and syncs the new settings

The story, in plain words.

* Who acts: an operator switches a chunk collection's embedding provider/model (and
  optionally its vector index dimensions) via a collection patch, and a peer learns
  that new schema version from the collection definition delta.
* What can happen:
  1. Every old-generation chunk is replaced by a new-generation chunk carrying a fresh
     vector from the new model while keeping the exact parent link, `sourceCID`, text,
     and content hash.
  2. The definition delta carries `embeddingGeneration`, `vectorEmbeddings`, and
     `vectorIndexDimensions` (empty/omitted when the switched chunk collection has no
     vector indexes) only when an embedding switch happened; ordinary definitions leave
     all three absent so their bytes and CIDs stay unchanged.
* What must never happen:
  1. A replacement chunk drops `sourceCID` (breaking revert/resurrection tracking) or
     alters parent, text, or hash.
  2. A peer restoring a switched collection definition loses the new embedding settings,
     the new vector index dimensions, or the generation token.
  3. An unswitched collection definition's wire encoding changes, or a partial/malformed
     switch delta (e.g., setting `vectorIndexDimensions` without `embeddingGeneration`),
     a first-version switch, a forged generation, an unknown index name, a duplicate
     index name, or a zero dimension is accepted.

Rust anchors:
* `crates/database/db/src/definition/patch/embedding_switch.rs` `build_replacement_chunk`:
  copies `parent`, `sourceCID`, `text`, and `hash` from the old chunk onto the new
  generation chunk. Modeled by `replaceChunk`.
* `crates/database/db/src/chunk/replace_late.rs` `replace_late_old_gen_chunk`: replaces a late
  old-generation chunk on the merge path while preserving the same four fields. Modeled
  by `replaceChunk`.
* `crates/foundation/schema/src/cid.rs` `build_collection_delta` and
  `crates/foundation/defra-core/src/block_delta.rs` `CollectionDefinitionDeltaPayload`:
  writes `embeddingGeneration`, `vectorEmbeddings`, and `vectorIndexDimensions` (skipped
  when empty) only for switched chunk collections. Modeled by `encodeDelta` / `decodeDelta`.
* `crates/database/db/src/merge/merge_handler/definition.rs` `process_collection_definition_delta`
  and `crates/database/db/src/merge/merge_handler/definition_chunks.rs`
  `validate_synced_embedding_switch`: validates the predecessor version, deterministic
  generation, and vector index dimensions before restoring switch settings on a peer.
  Modeled by `validateDelta`.

Verify: `cd proofs/lean && lake build ChunkSplit`
-/

namespace ChunkSplit.EmbeddingSwitch

-- A stored chunk's provenance and vector, modeled with small natural numbers.
structure ChunkRecord where
  -- Which embedding generation the chunk belongs to.
  generation : Nat
  -- Parent document ID.
  parent : Nat
  -- Parent field version CID (`sourceCID`) that produced this chunk.
  sourceCid : Nat
  -- Chunk text.
  text : Nat
  -- Content hash of the text.
  hash : Nat
  -- Embedding vector produced by the generation's model.
  vector : Nat
  -- Two chunk records can be compared for equality.
  deriving DecidableEq, Repr

-- Replacing an old-generation chunk under a new generation and new vector.
def replaceChunk (old : ChunkRecord) (newGen : Nat) (newVec : Nat) : ChunkRecord :=
  -- Keep parent, sourceCid, text, and hash intact; update generation and vector.
  { generation := newGen,
    parent := old.parent,
    sourceCid := old.sourceCid,
    text := old.text,
    hash := old.hash,
    vector := newVec }

-- The old bug in PR #3545: forgetting to copy `sourceCID` (leaving it as 0 / absent).
def buggyReplaceDropsSource (old : ChunkRecord) (newGen : Nat) (newVec : Nat) : ChunkRecord :=
  -- `sourceCid` is accidentally dropped.
  { generation := newGen,
    parent := old.parent,
    sourceCid := 0,
    text := old.text,
    hash := old.hash,
    vector := newVec }

-- A vector index dimension update carried in a switched definition delta.
structure IndexDim where
  -- Identifier of the vector index on the chunk collection.
  name : Nat
  -- New vector dimension count for that index (must be > 0).
  dims : Nat
  -- Two index dimension updates can be compared for equality.
  deriving DecidableEq, Repr

-- Predecessor collection version state consulted when validating a synced switch.
structure PrevSchema where
  -- Predecessor version identifier.
  versionId : Nat
  -- Predecessor embedding generation, if already switched previously.
  generation : Option Nat
  -- Predecessor embedding configuration.
  embeddings : Nat
  -- Predecessor vector index dimensions.
  indexDims : List IndexDim
  -- Names of vector indexes declared on the predecessor version.
  vectorIndexes : List Nat
  -- Two predecessor schemas can be compared for equality.
  deriving DecidableEq, Repr

-- Switch payload attached to a switched chunk collection version.
structure SwitchSettings where
  -- Deterministic generation identifier derived from prior version + new settings.
  generation : Nat
  -- New vector embedding configuration (model, provider, template, fields).
  embeddings : Nat
  -- New vector index dimensions (empty when the switched chunk collection has no vector index).
  indexDims : List IndexDim
  -- Two switch settings can be compared for equality.
  deriving DecidableEq, Repr

-- Collection definition state: non-switch base fields plus optional switch settings.
structure DefinitionDelta where
  -- Everything unrelated to an embedding switch.
  base : Nat
  -- Present only when this version is an embedding-switch version.
  switch : Option SwitchSettings
  -- Two deltas can be compared for equality.
  deriving DecidableEq, Repr

-- Wire form of the definition delta: omits empty/absent switch fields on the wire.
structure WireDelta where
  -- Unchanged base fields.
  base : Nat
  -- Omitted when `none`.
  embeddingGeneration : Option Nat
  -- Omitted when `none`.
  vectorEmbeddings : Option Nat
  -- Omitted on the wire when empty (`[]`), supporting unindexed chunk collections.
  vectorIndexDimensions : List IndexDim
  -- Two wire deltas can be compared for equality.
  deriving DecidableEq, Repr

-- Insert one vector index dimension update into a list sorted ascending by `name`.
def insertByName (x : IndexDim) : List IndexDim → List IndexDim
  -- Inserting into an empty list produces a singleton.
  | [] => [x]
  -- Place `x` before `y` when `x.name ≤ y.name`; otherwise keep `y` first and recurse.
  | y :: ys =>
    if x.name ≤ y.name then x :: y :: ys
    else y :: insertByName x ys

-- Canonicalize vector index dimensions by sorting ascending on `name`,
-- mirroring `index_dims.sort_by(|a, b| a.name.cmp(&b.name))` in `schema/src/cid.rs`.
def canonicalIndexDims : List IndexDim → List IndexDim
  -- The empty list is already canonical.
  | [] => []
  -- Sort the tail and insert the head in name order.
  | x :: xs => insertByName x (canonicalIndexDims xs)

-- Canonical form of switch settings with `indexDims` sorted by `name`.
def canonicalSwitch (s : SwitchSettings) : SwitchSettings :=
  -- Preserve generation and embeddings; sort `indexDims` by `name`.
  { s with indexDims := canonicalIndexDims s.indexDims }

-- Canonical form of a definition delta with sorted `indexDims`.
def canonicalDelta (d : DefinitionDelta) : DefinitionDelta :=
  -- Apply `canonicalSwitch` when switch settings are present.
  { d with switch := d.switch.map canonicalSwitch }

-- Deterministic model of `embedding_generation_id` derived from predecessor version + new
-- embeddings + canonically sorted index dims. Rust produces a hash string; this model uses
-- a `Nat` token that is always distinct from any predecessor generation token `g`.
def expectedGeneration (prev : PrevSchema) (embeddings : Nat) (dims : List IndexDim) : Nat :=
  -- In the `Nat` model, adding `1` above `prev.generation` ensures distinctness from `prev.generation`.
  prev.generation.getD 0 + 1 + prev.versionId + embeddings +
    (canonicalIndexDims dims).foldl (fun acc d => acc + d.name + d.dims) 0

-- Checks whether a list of natural numbers has no duplicate elements.
def hasNoDuplicates : List Nat → Bool
  -- An empty list has no duplicates.
  | [] => true
  -- A non-empty list has no duplicates if its head does not appear in its tail and its tail has none.
  | x :: xs => !(xs.contains x) && hasNoDuplicates xs

-- Checks that every vector index dimension update specifies a positive dimension (> 0).
def allPositiveDims (dims : List IndexDim) : Bool :=
  -- Zero dimensions are invalid for a vector index.
  dims.all (fun d => d.dims > 0)

-- Checks that every index named in `dims` exists in the predecessor's vector indexes.
def allKnownIndexes (known : List Nat) (dims : List IndexDim) : Bool :=
  -- Every update must target a vector index already declared on the predecessor.
  dims.all (fun d => known.contains d.name)

-- Checks that `dims` covers every vector index in `known` with exact count.
def coversAllIndexes (known : List Nat) (dims : List IndexDim) : Bool :=
  -- Count matches and every known predecessor vector index appears in the updates.
  dims.length == known.length &&
    known.all (fun k => (dims.map IndexDim.name).contains k)

-- Checks whether `s` keeps the predecessor's exact embeddings and canonical index dimensions.
def settingsUnchanged (p : PrevSchema) (s : SwitchSettings) : Bool :=
  -- Compare embedding configuration and canonically sorted vector index dimensions.
  s.embeddings == p.embeddings && canonicalIndexDims s.indexDims == canonicalIndexDims p.indexDims

-- Encode a definition delta to wire form, sorting `vectorIndexDimensions` by `name`
-- just like `schema::cid::build_collection_delta`.
def encodeDelta (d : DefinitionDelta) : WireDelta :=
  match d.switch with
  -- Unswitched collections emit none of the switch fields (empty dimensions list is omitted).
  | none =>
    { base := d.base,
      embeddingGeneration := none,
      vectorEmbeddings := none,
      vectorIndexDimensions := [] }
  -- Switched collections emit generation, embeddings, and canonically sorted vector index dimensions.
  | some s =>
    { base := d.base,
      embeddingGeneration := some s.generation,
      vectorEmbeddings := some s.embeddings,
      vectorIndexDimensions := canonicalIndexDims s.indexDims }

-- Build a raw (possibly unsorted or forged) switched wire delta as received from a peer.
def rawSwitchWire (base : Nat) (s : SwitchSettings) : WireDelta :=
  -- Carry the peer's exact wire fields without canonicalizing.
  { base := base,
    embeddingGeneration := some s.generation,
    vectorEmbeddings := some s.embeddings,
    vectorIndexDimensions := s.indexDims }

-- Decode a wire definition delta back into a collection definition on a peer.
def decodeDelta (w : WireDelta) : Option DefinitionDelta :=
  match w.embeddingGeneration, w.vectorEmbeddings, w.vectorIndexDimensions with
  -- Unswitched definition: all three absent / empty.
  | none, none, [] => some { base := w.base, switch := none }
  -- Switched definition: generation and embeddings present; dimensions may be empty if unindexed.
  | some g, some e, dims =>
    some { base := w.base, switch := some { generation := g, embeddings := e, indexDims := dims } }
  -- Any partial combination (e.g., dimensions without generation, or generation without embeddings) is rejected.
  | _, _, _ => none

-- Full peer-side validation of a synced definition delta against its optional predecessor schema.
def validateDelta (prev : Option PrevSchema) (w : WireDelta) : Option DefinitionDelta :=
  -- First decode wire fields, rejecting any partial switch payload.
  match decodeDelta w with
  | none => none
  | some d =>
    match d.switch with
    -- Unswitched definitions require no switch validation.
    | none => some d
    -- Switched definitions must have a predecessor, deterministic generation, and valid index updates.
    | some s =>
      match prev with
      -- A first collection version cannot declare an embedding switch.
      | none => none
      | some p =>
        -- First require structurally valid, complete, non-duplicate positive vector index updates.
        if !(hasNoDuplicates (s.indexDims.map IndexDim.name) &&
             allPositiveDims s.indexDims &&
             allKnownIndexes p.vectorIndexes s.indexDims &&
             coversAllIndexes p.vectorIndexes s.indexDims) then
          none
        -- Non-switch descendant carrying the predecessor's inherited generation must keep settings unchanged.
        else if p.generation == some s.generation then
          if settingsUnchanged p s then some d else none
        -- Actual embedding switch must change settings and carry the deterministic generation.
        else if !settingsUnchanged p s &&
                s.generation == expectedGeneration p s.embeddings s.indexDims then
          some d
        else
          none

-- Legacy wire delta from before embedding switch existed.
def legacyWireDelta (base : Nat) : WireDelta :=
  -- Only the base fields exist on the wire; all switch fields are absent/empty.
  { base := base,
    embeddingGeneration := none,
    vectorEmbeddings := none,
    vectorIndexDimensions := [] }

/-! ## Replacement preserves chunk provenance -/

/-- Replacing a chunk keeps its parent, `sourceCID`, text, and hash unchanged. -/
theorem replacement_preserves_provenance (old : ChunkRecord) (newGen newVec : Nat) :
    let r := replaceChunk old newGen newVec
    r.parent = old.parent ∧ r.sourceCid = old.sourceCid ∧
      r.text = old.text ∧ r.hash = old.hash := by
  -- Every preserved field is copied directly from `old`.
  simp [replaceChunk]

/-- Replacing a chunk installs the new generation and the new vector. -/
theorem replacement_updates_generation_and_vector (old : ChunkRecord) (newGen newVec : Nat) :
    let r := replaceChunk old newGen newVec
    r.generation = newGen ∧ r.vector = newVec := by
  -- Both fields are set directly from the arguments.
  simp [replaceChunk]

/-- The buggy replacement that dropped `sourceCID` lost provenance on non-zero sources. -/
theorem buggy_replace_loses_source_cid :
    ∃ old : ChunkRecord, (buggyReplaceDropsSource old 1 99).sourceCid ≠ old.sourceCid := by
  -- Take a chunk whose `sourceCid` is 7; the buggy replacement zeroes it out.
  refine ⟨⟨0, 1, 7, 2, 3, 4⟩, ?_⟩
  decide

/-! ## Definition delta canonicalization, round-trip, and backwards compatibility -/

/-- Inserting two index updates with distinct names commutes. -/
theorem insertByName_comm (a b : IndexDim) (hNe : a.name ≠ b.name) :
    ∀ xs : List IndexDim, insertByName a (insertByName b xs) = insertByName b (insertByName a xs) := by
  -- Induct on the sorted tail `xs`, comparing `a.name`, `b.name`, and each head `y.name`.
  intro xs
  induction xs with
  | nil =>
    simp only [insertByName]
    by_cases hab : a.name ≤ b.name
    · have hba : ¬ b.name ≤ a.name := by omega
      simp [hab, hba]
    · have hba : b.name ≤ a.name := by omega
      simp [hab, hba]
  | cons y ys ih =>
    simp only [insertByName]
    by_cases hby : b.name ≤ y.name <;> by_cases hay : a.name ≤ y.name
    · -- Both `a` and `b` go before `y`; order between `a` and `b` decides their pair.
      simp only [hby, hay, ↓reduceIte, insertByName]
      by_cases hab : a.name ≤ b.name
      · have hba : ¬ b.name ≤ a.name := by omega
        simp [hab, hba]
      · have hba : b.name ≤ a.name := by omega
        simp [hab, hba]
    · -- `b` goes before `y` while `a` goes after `y`.
      have hba : b.name ≤ a.name := by omega
      have hab : ¬ a.name ≤ b.name := by omega
      simp [hby, hay, hab, hba, insertByName]
    · -- `a` goes before `y` while `b` goes after `y`.
      have hab : a.name ≤ b.name := by omega
      have hba : ¬ b.name ≤ a.name := by omega
      simp [hby, hay, hab, hba, insertByName]
    · -- Both `a` and `b` go after `y`; apply the induction hypothesis on `ys`.
      simp [hby, hay, insertByName, ih]

/-- Swapping two distinct-name vector index updates produces the exact same canonical wire delta. -/
theorem encode_delta_index_order_independent (base gen emb : Nat) (a b : IndexDim)
    (rest : List IndexDim) (hNe : a.name ≠ b.name) :
    encodeDelta { base := base, switch := some { generation := gen, embeddings := emb, indexDims := a :: b :: rest } } =
      encodeDelta { base := base, switch := some { generation := gen, embeddings := emb, indexDims := b :: a :: rest } } := by
  -- Simplify `encodeDelta` and apply `insertByName_comm` on the canonicalized tail.
  simp [encodeDelta, canonicalIndexDims, insertByName_comm a b hNe]

/-- A peer decoding an encoded definition delta recovers its exact canonical form (indexed or unindexed). -/
theorem decode_encode_delta (d : DefinitionDelta) :
    decodeDelta (encodeDelta d) = some (canonicalDelta d) := by
  -- Split on whether the delta carries switch settings or not.
  cases d with
  | mk base sw =>
    cases sw with
    -- Unswitched: all three wire fields are absent / empty.
    | none => rfl
    -- Switched: generation and embeddings are `some`; `indexDims` are canonically sorted.
    | some s => cases s; rfl

/-- Unswitched collections keep the exact legacy wire encoding (and therefore the same CID). -/
theorem unswitched_delta_matches_legacy (base : Nat) :
    encodeDelta { base := base, switch := none } = legacyWireDelta base := by
  -- All three switch fields are absent / empty.
  rfl

/-- Two definitions with the same wire delta have identical canonical forms (modulo index list ordering). -/
theorem encode_delta_canonical_injective {d1 d2 : DefinitionDelta}
    (h : encodeDelta d1 = encodeDelta d2) : canonicalDelta d1 = canonicalDelta d2 := by
  -- Decode both sides and simplify using `decode_encode_delta`.
  have hd := congrArg decodeDelta h
  simpa [decode_encode_delta] using hd

/-- Partial switch deltas (such as vector index dimensions without a generation) are rejected. -/
theorem partial_delta_rejected :
    decodeDelta { base := 1, embeddingGeneration := none, vectorEmbeddings := none, vectorIndexDimensions := [{ name := 1, dims := 3 }] } = none := by
  -- No valid unswitched or switched pattern matches non-empty dimensions with `none` generation.
  rfl

/-! ## Synced embedding-switch validation -/

/-- The deterministic next generation always differs from the predecessor's generation. -/
theorem expectedGeneration_ne_prev (p : PrevSchema) (embeddings : Nat) (dims : List IndexDim) :
    p.generation ≠ some (expectedGeneration p embeddings dims) := by
  -- Split on whether the predecessor already had a generation token or not.
  cases hPrev : p.generation with
  | none => simp
  | some prevGen =>
    intro hEq
    have hVal : prevGen = expectedGeneration p embeddings dims := Option.some.inj hEq
    unfold expectedGeneration at hVal
    rw [hPrev] at hVal
    simp only [Option.getD_some] at hVal
    omega

/-- A valid canonically sorted synced embedding switch round-trips through `validateDelta`. -/
theorem validate_valid_switch_round_trips (p : PrevSchema) (base embeddings : Nat)
    (dims : List IndexDim)
    (hCanon : canonicalIndexDims dims = dims)
    (hNoDup : hasNoDuplicates (dims.map IndexDim.name) = true)
    (hPos : allPositiveDims dims = true)
    (hKnown : allKnownIndexes p.vectorIndexes dims = true)
    (hCover : coversAllIndexes p.vectorIndexes dims = true)
    (hChanged : (embeddings == p.embeddings && canonicalIndexDims dims == canonicalIndexDims p.indexDims) = false) :
    let s : SwitchSettings :=
      { generation := expectedGeneration p embeddings dims,
        embeddings := embeddings,
        indexDims := dims }
    let d : DefinitionDelta := { base := base, switch := some s }
    validateDelta (some p) (encodeDelta d) = some d := by
  -- The new generation differs from `p.generation`, settings changed, and every structural guard holds.
  have hNe : (p.generation == some (expectedGeneration p embeddings dims)) = false :=
    beq_false_of_ne (expectedGeneration_ne_prev p embeddings dims)
  have hUnch :
      settingsUnchanged p
        { generation := expectedGeneration p embeddings dims,
          embeddings := embeddings,
          indexDims := dims } = false := by
    simpa [settingsUnchanged] using hChanged
  simp [validateDelta, decode_encode_delta, canonicalDelta, canonicalSwitch, hCanon, hNoDup, hPos,
    hKnown, hCover, hNe, hUnch]

/-- A post-switch non-switch descendant carrying its predecessor's inherited generation and unchanged settings is accepted. -/
theorem validate_inherited_descendant_accepted (p : PrevSchema) (base gen : Nat)
    (hPrevGen : p.generation = some gen)
    (hCanon : canonicalIndexDims p.indexDims = p.indexDims)
    (hNoDup : hasNoDuplicates (p.indexDims.map IndexDim.name) = true)
    (hPos : allPositiveDims p.indexDims = true)
    (hKnown : allKnownIndexes p.vectorIndexes p.indexDims = true)
    (hCover : coversAllIndexes p.vectorIndexes p.indexDims = true) :
    let s : SwitchSettings :=
      { generation := gen,
        embeddings := p.embeddings,
        indexDims := p.indexDims }
    let d : DefinitionDelta := { base := base, switch := some s }
    validateDelta (some p) (encodeDelta d) = some d := by
  -- Generation matches `p.generation` and settings are unchanged, so `validateDelta` accepts.
  simp [validateDelta, decode_encode_delta, canonicalDelta, canonicalSwitch, settingsUnchanged,
    hPrevGen, hCanon, hNoDup, hPos, hKnown, hCover]

/-- Changing embedding settings without advancing `embeddingGeneration` is rejected. -/
theorem validate_changed_settings_same_generation_rejected (p : PrevSchema) (base : Nat)
    (s : SwitchSettings)
    (hSameGen : p.generation = some s.generation)
    (hChanged : settingsUnchanged p s = false) :
    validateDelta (some p) (rawSwitchWire base s) = none := by
  -- Inherited-generation branch requires `settingsUnchanged p s = true`, so it returns `none`.
  simp [validateDelta, decodeDelta, rawSwitchWire, hSameGen, hChanged]

/-- Advancing `embeddingGeneration` without changing embedding settings is rejected. -/
theorem validate_unchanged_settings_new_generation_rejected (p : PrevSchema) (base : Nat)
    (s : SwitchSettings)
    (hDiffGen : p.generation ≠ some s.generation)
    (hUnchanged : settingsUnchanged p s = true) :
    validateDelta (some p) (rawSwitchWire base s) = none := by
  -- Switch branch requires `!settingsUnchanged p s`, so it returns `none`.
  have hBeq : (p.generation == some s.generation) = false := beq_false_of_ne hDiffGen
  simp [validateDelta, decodeDelta, rawSwitchWire, hBeq, hUnchanged]

/-- A first collection version (with no predecessor) declaring an embedding switch is rejected. -/
theorem validate_first_version_switch_rejected (base : Nat) (s : SwitchSettings) :
    validateDelta none (rawSwitchWire base s) = none := by
  -- With `prev = none`, `validateDelta` rejects any switched wire delta.
  simp [validateDelta, decodeDelta, rawSwitchWire]

/-- A synced switch carrying a forged generation that neither matches `p.generation` nor `expectedGeneration` is rejected. -/
theorem validate_forged_generation_rejected (p : PrevSchema) (base : Nat) (s : SwitchSettings)
    (hDiffPrev : p.generation ≠ some s.generation)
    (hForge : s.generation ≠ expectedGeneration p s.embeddings s.indexDims) :
    validateDelta (some p) (rawSwitchWire base s) = none := by
  -- Both the inherited-generation and deterministic-generation checks evaluate to `false`.
  have hPrevBeq : (p.generation == some s.generation) = false := beq_false_of_ne hDiffPrev
  have hExpBeq : (s.generation == expectedGeneration p s.embeddings s.indexDims) = false :=
    beq_false_of_ne hForge
  simp [validateDelta, decodeDelta, rawSwitchWire, hPrevBeq, hExpBeq]

/-- Every accepted synced switch that changes embedding settings produces a generation distinct from its predecessor's. -/
theorem validate_generation_differs_from_predecessor (p : PrevSchema) (w : WireDelta)
    (base : Nat) (s : SwitchSettings)
    (hChanged : settingsUnchanged p s = false)
    (hValid : validateDelta (some p) w = some { base := base, switch := some s }) :
    p.generation ≠ some s.generation := by
  -- Unfold `validateDelta` and eliminate the inherited-generation branch using `hChanged`.
  unfold validateDelta at hValid
  cases hDec : decodeDelta w with
  | none => simp [hDec] at hValid
  | some d =>
    cases hSw : d.switch with
    | none =>
      simp [hDec, hSw] at hValid
      subst hValid
      simp at hSw
    | some s' =>
      simp only [hDec, hSw] at hValid
      by_cases hStruct :
          (hasNoDuplicates (s'.indexDims.map IndexDim.name) &&
            allPositiveDims s'.indexDims &&
            allKnownIndexes p.vectorIndexes s'.indexDims &&
            coversAllIndexes p.vectorIndexes s'.indexDims) = true
      · simp only [hStruct, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hValid
        by_cases hSame : (p.generation == some s'.generation) = true
        · simp only [hSame, ↓reduceIte] at hValid
          by_cases hU : settingsUnchanged p s' = true
          · simp only [hU, ↓reduceIte] at hValid
            have hEq : d = { base := base, switch := some s } := Option.some.inj hValid
            have hSeq : s' = s := by
              have : d.switch = some s := by rw [hEq]
              rw [hSw] at this
              exact Option.some.inj this
            subst hSeq
            rw [hChanged] at hU
            contradiction
          · simp [hU] at hValid
        · have hSameFalse : (p.generation == some s'.generation) = false :=
            Bool.eq_false_iff.mpr hSame
          simp only [hSameFalse, Bool.false_eq_true, ↓reduceIte] at hValid
          by_cases hOk :
              (!settingsUnchanged p s' &&
                (s'.generation == expectedGeneration p s'.embeddings s'.indexDims)) = true
          · simp only [hOk, ↓reduceIte] at hValid
            have hEq : d = { base := base, switch := some s } := Option.some.inj hValid
            have hSeq : s' = s := by
              have : d.switch = some s := by rw [hEq]
              rw [hSw] at this
              exact Option.some.inj this
            subst hSeq
            intro hGenEq
            have hTrue : (p.generation == some s'.generation) = true := beq_iff_eq.mpr hGenEq
            exact hSame hTrue
          · simp [hOk] at hValid
      · have hFalse :
            (hasNoDuplicates (s'.indexDims.map IndexDim.name) &&
              allPositiveDims s'.indexDims &&
              allKnownIndexes p.vectorIndexes s'.indexDims &&
              coversAllIndexes p.vectorIndexes s'.indexDims) = false :=
          Bool.eq_false_iff.mpr hStruct
        simp [hFalse] at hValid

/-- A synced switch naming an index that does not exist on the predecessor is rejected. -/
theorem validate_unknown_index_rejected (p : PrevSchema) (base : Nat) (s : SwitchSettings)
    (hUnknown : allKnownIndexes p.vectorIndexes s.indexDims = false) :
    validateDelta (some p) (rawSwitchWire base s) = none := by
  -- The known-index guard evaluates to `false`, so `validateDelta` returns `none`.
  simp [validateDelta, decodeDelta, rawSwitchWire, hUnknown]

/-- A synced switch naming the same vector index twice is rejected. -/
theorem validate_duplicate_index_rejected (p : PrevSchema) (base : Nat) (s : SwitchSettings)
    (hDup : hasNoDuplicates (s.indexDims.map IndexDim.name) = false) :
    validateDelta (some p) (rawSwitchWire base s) = none := by
  -- The duplicate-index guard evaluates to `false`, so `validateDelta` returns `none`.
  simp [validateDelta, decodeDelta, rawSwitchWire, hDup]

/-- A synced switch setting a vector index dimension to zero is rejected. -/
theorem validate_zero_dimension_rejected (p : PrevSchema) (base : Nat) (s : SwitchSettings)
    (hZero : allPositiveDims s.indexDims = false) :
    validateDelta (some p) (rawSwitchWire base s) = none := by
  -- The positive-dimension guard evaluates to `false`, so `validateDelta` returns `none`.
  simp [validateDelta, decodeDelta, rawSwitchWire, hZero]

end ChunkSplit.EmbeddingSwitch
