import Std

/-!
# ChunkDocId: a chunk's ID comes from its collection, generation, parent, source and hash — not its vector

The story, in plain words.

* Who acts: two nodes that split the same parent field under the same embedding
  generation, or a peer that receives a chunk composite block and its linked
  field blocks from the writer.
* What can happen: each node embeds the chunk with its own model (or floating-point
  rounding), so the vector bytes may differ, and a composite block's linked field
  blocks may arrive in any order. Both the writer and a receiving peer compute the
  chunk's DocID from the five framed parts: collection ID, embedding generation,
  parent DocID, source CID, and content hash — leaving the vector out.
* What must never happen: two nodes building the same chunk under the same generation
  get different IDs because of their vectors; two generations of the same chunk collide
  on one ID; two different 5-tuples collide through concatenation without length
  framing; a peer reading a valid genesis block's links computes a different ID than
  the writer did; or a crafted block with a mismatched link name / delta field name
  squats another chunk's ID.

* Scope: this model covers the chunked fields that keep storing their text, so a chunk
  is a stored document — an LWW register field under either store. A Text CRDT field's
  chunks are named by `ChunkOnlyText.lean` instead: the parent's DocID and the item ID of
  the chunk's first character, with no collection, generation, source CID or hash in the
  name.

The hash (SHA-256) is the assumed collision-free boundary, as in `Cid/Determinism.lean`:
equal input bytes give equal IDs, different input bytes give different IDs. So the
model's identity is the length-framed byte sequence fed into the hash.

Rust anchors:
* `crates/database/db/src/chunk/id.rs` `chunk_doc_id`: length-frames the five parts
  (`collection_id`, `generation`, `parent`, `source`, `hash`) and hashes them. Modeled
  by `encode`.
* `crates/database/db/src/chunk/id.rs` `of_document`: reads the five parts from the
  schema and chunk document, ignoring the vector. Modeled by `docId`.
* `crates/database/db/src/merge/merge_handler/chunk_identity.rs` `genesis_doc_id`: a peer
  resolves the block's own collection version, verifies each identity link's delta field
  name matches its link name without duplicates, and computes the same five-part ID from
  its links. Modeled by `peerDocId`.

Verify: `cd proofs/lean && lake build ChunkDocId`
-/

namespace ChunkDocId

-- A byte string is modeled as a list of natural numbers (each element is one byte).
abbrev Bytes := List Nat

-- The field names that can appear on a chunk composite block's links.
inductive FieldName where
  -- `_sourceID`: parent document ID.
  | parent
  -- `sourceCID`: parent field commit CID.
  | source
  -- `hash`: content hash of the chunk text.
  | hash
  -- `text`: chunk text.
  | text
  -- Embedding vector field.
  | vector
  -- Field names can be compared for equality.
  deriving DecidableEq, Repr

-- One linked field block: the composite's link name, the delta's own field name, and payload.
structure FieldLink where
  -- Name recorded on the composite block's DAGLink.
  linkName : FieldName
  -- Name recorded inside the linked field block's CRDT delta.
  deltaField : FieldName
  -- Plain field payload bytes.
  value : Bytes
  -- Two links can be compared for equality.
  deriving DecidableEq, Repr

-- The five non-vector parts that determine a chunk's generation-scoped identity.
structure Parts where
  -- Which chunk collection this chunk belongs to.
  collection : Bytes
  -- Which embedding generation this chunk belongs to (empty for generation 0).
  generation : Bytes
  -- Which parent document this chunk came from.
  parent : Bytes
  -- Which parent field version (`sourceCID`) produced this chunk.
  source : Bytes
  -- The content hash of the chunk's text.
  hash : Bytes
  -- Two sets of parts can be compared for equality.
  deriving DecidableEq, Repr

-- A full chunk document as written or received: the five identity parts plus its vector.
structure Chunk where
  -- The five identity parts.
  parts : Parts
  -- The embedding vector bytes (may vary across nodes or models).
  vector : Bytes
  -- Two chunks can be compared for equality.
  deriving DecidableEq, Repr

-- A genesis composite block received by a peer: exact schema identity plus linked field blocks.
structure PeerBlock where
  -- Collection ID from the block's exact stored `CollectionVersion`.
  collection : Bytes
  -- Embedding generation from the block's exact stored `CollectionVersion`.
  generation : Bytes
  -- Linked field blocks carried by the composite block.
  links : List FieldLink
  -- Two peer blocks can be compared for equality.
  deriving DecidableEq, Repr

-- Prefix one part with its length so the boundary between adjacent parts is unambiguous.
def frame (xs : Bytes) : Bytes :=
  -- Put the byte count first, then the bytes themselves.
  xs.length :: xs

-- Read back one length-framed part from the front of a byte stream, returning the part and rest.
def unframe (bs : Bytes) : Option (Bytes × Bytes) :=
  match bs with
  -- An empty stream has no length prefix.
  | [] => none
  -- Take `n` bytes as the part and return whatever follows.
  | n :: rest =>
    if n ≤ rest.length then
      some (rest.take n, rest.drop n)
    else
      none

-- Encode all five parts in order by concatenating their length-framed representations.
def encode (p : Parts) : Bytes :=
  -- Collection, generation, parent, source, hash — never the vector.
  frame p.collection ++ frame p.generation ++ frame p.parent ++ frame p.source ++ frame p.hash

-- Decode five length-framed parts back from a byte stream.
def decode (bs : Bytes) : Option Parts := do
  -- Peel off each part in the exact order `encode` wrote them.
  let (col, r1) ← unframe bs
  let (gen, r2) ← unframe r1
  let (par, r3) ← unframe r2
  let (src, r4) ← unframe r3
  let (hsh, r5) ← unframe r4
  -- Reject any trailing garbage bytes.
  if r5.isEmpty then
    some { collection := col, generation := gen, parent := par, source := src, hash := hsh }
  else
    none

-- The writer's generation-scoped DocID for a chunk: `encode` of its five parts, ignoring `vector`.
def docId (c : Chunk) : Bytes :=
  -- The vector is intentionally left out.
  encode c.parts

-- Build the canonical genesis block a writer emits for chunk `c` and text `txt`.
def buildBlock (c : Chunk) (txt : Bytes) : PeerBlock :=
  -- Emit one honest link per field, including the vector link.
  { collection := c.parts.collection,
    generation := c.parts.generation,
    links :=
      [ { linkName := .parent, deltaField := .parent, value := c.parts.parent },
        { linkName := .source, deltaField := .source, value := c.parts.source },
        { linkName := .text,   deltaField := .text,   value := txt },
        { linkName := .hash,   deltaField := .hash,   value := c.parts.hash },
        { linkName := .vector, deltaField := .vector, value := c.vector } ] }

-- Look up a single verified link for `field`: rejects duplicates and mismatched delta names.
def verifiedLink (links : List FieldLink) (field : FieldName) : Option Bytes :=
  match links.filter (fun l => l.linkName == field) with
  -- Exactly one link matching `field`, and its delta field name agrees with `field`.
  | [l] => if l.deltaField == field then some l.value else none
  -- Missing or duplicate links fail verification.
  | _ => none

-- The peer's DocID when merging a genesis block under its exact collection version.
def peerDocId (b : PeerBlock) : Option Bytes := do
  -- Extract and verify each of the three linked identity fields, ignoring text and vector.
  let par ← verifiedLink b.links .parent
  let src ← verifiedLink b.links .source
  let hsh ← verifiedLink b.links .hash
  -- Encode the exact five parts: collection, generation, parent, source, hash.
  some (encode { collection := b.collection, generation := b.generation,
                 parent := par, source := src, hash := hsh })

-- Buggy baseline 1: deriving the ID with the vector included (the old genesis-CID rule).
def idWithVector (c : Chunk) : Bytes :=
  -- Appending the framed vector makes the ID depend on the vector bytes.
  encode c.parts ++ frame c.vector

-- Buggy baseline 2: omitting the generation from the ID (breaks generation separation).
def idWithoutGeneration (p : Parts) : Bytes :=
  -- Only four parts are framed; `generation` is dropped.
  frame p.collection ++ frame p.parent ++ frame p.source ++ frame p.hash

-- Buggy baseline 3: concatenating parts without length prefixes.
def unframedGlue (p : Parts) : Bytes :=
  -- Raw concatenation lets bytes slide across field boundaries.
  p.collection ++ p.generation ++ p.parent ++ p.source ++ p.hash

/-! ## Framing round-trip and injectivity -/

/-- Unframing a framed part followed by any tail recovers the exact part and the exact tail. -/
theorem unframe_frame (xs rest : Bytes) :
    unframe (frame xs ++ rest) = some (xs, rest) := by
  -- Expand the definitions and simplify length/take/drop on `xs ++ rest`.
  simp [frame, unframe, List.take_left, List.drop_left]

/-- Unframing a single framed part at the end of the stream leaves an empty tail. -/
theorem unframe_frame_nil (xs : Bytes) :
    unframe (frame xs) = some (xs, []) := by
  -- Treat `frame xs` as `frame xs ++ []` and apply `unframe_frame`.
  simpa using unframe_frame xs []

/-- Decoding what `encode` wrote recovers the exact five parts. -/
theorem decode_encode (p : Parts) : decode (encode p) = some p := by
  -- Unpack the five fields of `p`.
  cases p with
  | mk col gen par src hsh =>
    -- Re-associate the concatenations and peel each length-framed part off in turn.
    simp [encode, decode, List.append_assoc, unframe_frame, unframe_frame_nil]

/-- Equal encoded bytes come from equal five-part tuples. -/
theorem encode_injective {p p' : Parts} (h : encode p = encode p') : p = p' := by
  -- Apply `decode` to both sides of the equality.
  have hd := congrArg decode h
  -- Both sides simplify to `some p = some p'`.
  simpa [decode_encode] using hd

/-- Any change in any of the five parts produces different encoded bytes. -/
theorem different_parts_different_bytes {p p' : Parts} (h : p ≠ p') :
    encode p ≠ encode p' := by
  -- Equal bytes would force equal parts, contradicting `h`.
  intro heq
  exact h (encode_injective heq)

/-! ## Convergence and generation separation -/

/-- Two chunks with the same five parts and different vectors get the exact same ID. -/
theorem vector_does_not_change_the_id (p : Parts) (v1 v2 : Bytes) :
    docId { parts := p, vector := v1 } = docId { parts := p, vector := v2 } := by
  -- Both sides reduce to `encode p`.
  rfl

/-- Two generations of the same chunk always get different IDs. -/
theorem different_generation_different_id
    (col g1 g2 par src hsh v1 v2 : Bytes) (hg : g1 ≠ g2) :
    docId { parts := ⟨col, g1, par, src, hsh⟩, vector := v1 } ≠
      docId { parts := ⟨col, g2, par, src, hsh⟩, vector := v2 } := by
  -- Equal IDs would force equal parts, hence `g1 = g2`.
  intro h
  have hp := encode_injective h
  injection hp with _ hgen
  exact hg hgen

/-- A peer reading the writer's genesis block under its exact collection version recovers the writer's ID. -/
theorem peer_gets_the_writers_id (c : Chunk) (txt : Bytes) :
    peerDocId (buildBlock c txt) = some (docId c) := by
  -- Unpack `c` and its five parts, then simplify the link lookups on `buildBlock`.
  cases c with
  | mk parts vec =>
    cases parts with
    | mk col gen par src hsh =>
      simp [peerDocId, buildBlock, verifiedLink, docId]

/-- A block whose `_sourceID` link points at a `text` delta is refused by the peer, whatever
its collection, generation and other links: a duplicate `_sourceID` link is refused too, and a
single one fails the delta-field check. -/
theorem mismatched_link_rejected (b : PeerBlock) (v : Bytes)
    (h : { linkName := .parent, deltaField := .text, value := v } ∈ b.links) :
    peerDocId b = none := by
  -- The parent link lookup fails, so `peerDocId` stops at its first bind.
  have hv : verifiedLink b.links .parent = none := by
    unfold verifiedLink
    split
    · -- The only `_sourceID` link is the mismatched one, whose delta names `text`.
      rename_i l hl
      have hm : ({ linkName := .parent, deltaField := .text, value := v } : FieldLink) ∈
          b.links.filter (fun l => l.linkName == .parent) :=
        List.mem_filter.mpr ⟨h, by simp⟩
      rw [hl, List.mem_singleton] at hm
      subst hm
      simp
    · -- No single `_sourceID` link: missing or duplicated.
      rfl
  simp [peerDocId, hv]

/-! ## Why each defective design fails -/

/-- Including the vector gives two nodes with different vectors different IDs (duplicates). -/
theorem id_with_vector_differs :
    ∃ (p : Parts) (v1 v2 : Bytes),
      v1 ≠ v2 ∧ idWithVector { parts := p, vector := v1 } ≠ idWithVector { parts := p, vector := v2 } := by
  -- Same chunk text, vector `[1]` on node A and vector `[2]` on node B.
  refine ⟨⟨[1], [], [2], [3], [4]⟩, [1], [2], ?_, ?_⟩
  -- The two vectors differ,
  · decide
  -- and including them produces different IDs.
  · decide

/-- Leaving out the generation makes gen-0 and gen-1 chunks collide on the same ID. -/
theorem without_generation_collides :
    ∃ p1 p2 : Parts,
      p1.generation ≠ p2.generation ∧ idWithoutGeneration p1 = idWithoutGeneration p2 := by
  -- Same collection, parent, source, hash; empty generation vs generation `[1]`.
  refine ⟨⟨[1], [], [2], [3], [4]⟩, ⟨[1], [1], [2], [3], [4]⟩, ?_, rfl⟩
  -- The two generations differ, yet `idWithoutGeneration` gives the same bytes.
  decide

/-- Concatenating parts without length framing lets distinct tuples collide. -/
theorem unframed_glue_collides :
    ∃ p1 p2 : Parts, p1 ≠ p2 ∧ unframedGlue p1 = unframedGlue p2 := by
  -- Moving byte `2` from `collection` to `generation` keeps raw concatenation identical.
  refine ⟨⟨[1, 2], [], [3], [4], [5]⟩, ⟨[1], [2], [3], [4], [5]⟩, ?_, rfl⟩
  -- The two 5-tuples are different, yet their unframed bytes are equal.
  decide

end ChunkDocId
