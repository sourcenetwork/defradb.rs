/-!
# A chunk's DocID never depends on its vector

The story, in plain words. An article's text is cut into chunks, and each
chunk is a document of its own with a DocID. Every node that holds the
article must give the same chunk the same DocID, or one paragraph would show
up as several documents. A chunk carries a vector that a model computed from
its text, and two nodes' models can answer slightly different numbers. So
the DocID is made only from four strings every node agrees on: the chunk
collection's ID, the article's DocID, the commit the text was cut from
(`sourceCID`), and the hash of the chunk's text. The vector is not one of them.

The four strings are written one after another, each after its length, and
the bytes are hashed. Who acts: the node that writes the chunk, and every
node that later receives the chunk's first block and works out its DocID
from the fields in it. What can happen: models disagree, and a malicious
string could try to look like two other strings glued together. What must
never happen:

* two chunks that agree on the four strings but carry different vectors get
  different DocIDs (`vector_does_not_change_the_id`);
* two different lists of four strings are written as the same bytes, so two
  different chunks would share a DocID whenever the hash is collision free
  (`encode_injective`, `different_parts_different_bytes`);
* the receiver, reading the four strings back from the block, works out a
  different DocID than the writer did (`peer_gets_the_writers_id`).

Two broken designs are shown failing: hashing the vector too
(`id_with_vector_differs`), and gluing the strings without their lengths
(`unframed_glue_collides`).

Rust owner: crates/database/db/src/chunk/id.rs `chunk_doc_id`, `of_document`;
the writer in crates/database/db/src/chunk/sync/write.rs `ChunkWrites::create`
and `doc_id_of` in crates/database/db/src/chunk/rebuild.rs; the receiver,
`DbMergeHandler::genesis_doc_id` in
crates/database/db/src/merge/merge_handler/chunk_identity.rs, which a merge calls
whether it takes a history at once (doc_identity.rs) or in turns (history_walk.rs). The model writes each length as one symbol;
the Rust writes it as eight fixed bytes, which give every length below 2^64
exactly one spelling, so the two framings tell the same lists apart. The
model treats the hash (SHA-256) as the boundary it is: equal bytes give equal
DocIDs, and nothing here relies on how it mixes them.
-/

namespace ChunkDocId

-- A string, as the list of its bytes.
abbrev Bytes := List Nat

-- A chunk as the writer holds it: four strings that name it, and its vector.
structure Chunk where
  -- The chunk collection's stable ID.
  collection : Bytes
  -- The DocID of the article the chunk was cut from.
  parent : Bytes
  -- The commit of the article's text the chunk was first cut from.
  source : Bytes
  -- The hash of the chunk's text.
  hash : Bytes
  -- The vector the writer's model gave the text.
  vector : List Nat
  deriving DecidableEq, Repr

-- One string after its length, so a reader knows where it ends.
def frame (b : Bytes) : Bytes := b.length :: b

-- The bytes that get hashed: the four strings, each framed, in a fixed order.
-- The Rust starts them with a fixed tag, which is the same for every chunk,
-- so it changes nothing here and is left out.
def encode (c : Chunk) : Bytes :=
  frame c.collection ++ frame c.parent ++ frame c.source ++ frame c.hash

-- A chunk's DocID is the hash of its encoded bytes. `h` stands for SHA-256.
def chunkId (h : Bytes → Nat) (c : Chunk) : Nat := h (encode c)

-- Read one framed string off the front of `bs`: its length, then that many
-- bytes. Returns the string and what follows it, or nothing if `bs` is too short.
def unframe : Bytes → Option (Bytes × Bytes)
  -- An empty input has no length to read.
  | [] => none
  -- Take `n` bytes after the length, if there are that many.
  | n :: rest => if n ≤ rest.length then some (rest.take n, rest.drop n) else none

-- Reading a framed string back gives the string and leaves the rest untouched.
theorem unframe_frame (b rest : Bytes) : unframe (frame b ++ rest) = some (b, rest) := by
  -- Unfold the frame: the length, then the string, then the rest.
  simp [frame, unframe, List.take_append_of_le_length, List.drop_append_of_le_length]

-- The last framed string, with nothing after it, reads back with nothing left.
theorem unframe_frame_last (b : Bytes) : unframe (frame b) = some (b, []) := by
  -- It is the case above with an empty rest.
  simpa using unframe_frame b []

-- Read all four strings back, in the order `encode` wrote them.
def decode (bs : Bytes) : Option (Bytes × Bytes × Bytes × Bytes) := do
  -- The collection ID comes first.
  let (a, r1) ← unframe bs
  -- Then the article's DocID.
  let (b, r2) ← unframe r1
  -- Then the source commit.
  let (c, r3) ← unframe r2
  -- Then the text's hash, which must end the bytes.
  let (d, r4) ← unframe r3
  if r4 = [] then some (a, b, c, d) else none

-- Decoding the encoded bytes gives back exactly the four strings.
theorem decode_encode (c : Chunk) :
    decode (encode c) = some (c.collection, c.parent, c.source, c.hash) := by
  -- Regroup the bytes so each frame sits in front of what follows it.
  have h : encode c =
      frame c.collection ++ (frame c.parent ++ (frame c.source ++ (frame c.hash ++ []))) := by
    simp [encode, List.append_assoc]
  -- Read the four frames off one after another.
  rw [h]
  simp [decode, unframe_frame, unframe_frame_last]

-- Equal bytes mean equal strings: no two lists of four strings share an encoding.
theorem encode_injective {c c' : Chunk} (h : encode c = encode c') :
    c.collection = c'.collection ∧ c.parent = c'.parent ∧
    c.source = c'.source ∧ c.hash = c'.hash := by
  -- Both decode to their own strings, and the inputs to decode are equal.
  have hd := congrArg decode h
  -- So the decoded strings are equal, one by one.
  rw [decode_encode, decode_encode] at hd
  simp at hd
  exact hd

-- Two chunks that differ in any of the four strings are written differently.
theorem different_parts_different_bytes {c c' : Chunk}
    (h : ¬ (c.collection = c'.collection ∧ c.parent = c'.parent ∧
            c.source = c'.source ∧ c.hash = c'.hash)) :
    encode c ≠ encode c' := by
  -- If the bytes were equal, the strings would be equal too.
  intro heq
  exact h (encode_injective heq)

-- Two chunks that agree on the four strings get the same DocID, whatever
-- vectors their models gave them.
theorem vector_does_not_change_the_id (h : Bytes → Nat) {c c' : Chunk}
    (hcol : c.collection = c'.collection) (hpar : c.parent = c'.parent)
    (hsrc : c.source = c'.source) (hhash : c.hash = c'.hash) :
    chunkId h c = chunkId h c' := by
  -- The DocID reads only the four strings, and they are equal.
  simp [chunkId, encode, hcol, hpar, hsrc, hhash]

-- What a receiving node reads from a chunk's first block: the four strings
-- the block's fields hold, and the vector it carries.
structure Received where
  -- The `_sourceID` field.
  sourceId : Bytes
  -- The `sourceCID` field.
  sourceCid : Bytes
  -- The `hash` field.
  hashField : Bytes
  -- The vector field, which the receiver does not use for the DocID.
  vector : List Nat

-- The receiver's DocID: the same encoding over the fields it read, under the
-- chunk collection it knows from the block.
def receiverId (h : Bytes → Nat) (collection : Bytes) (r : Received) : Nat :=
  h (frame collection ++ frame r.sourceId ++ frame r.sourceCid ++ frame r.hashField)

-- A block holds what its writer put in it, so the receiver gets the writer's
-- DocID, even when its own model would have given another vector.
theorem peer_gets_the_writers_id (h : Bytes → Nat) (c : Chunk) (r : Received)
    (hpar : r.sourceId = c.parent) (hsrc : r.sourceCid = c.source)
    (hhash : r.hashField = c.hash) :
    receiverId h c.collection r = chunkId h c := by
  -- Both sides hash the same four framed strings.
  simp [receiverId, chunkId, encode, hpar, hsrc, hhash]

-- The broken design that hashed the vector too: the old DocID came from the
-- chunk's first block, which carries the vector.
def idWithVector (c : Chunk) : Bytes := encode c ++ frame c.vector

-- Under that design two nodes whose models differ give one chunk two DocIDs.
theorem id_with_vector_differs :
    ∃ c c' : Chunk, c.collection = c'.collection ∧ c.parent = c'.parent ∧
      c.source = c'.source ∧ c.hash = c'.hash ∧ idWithVector c ≠ idWithVector c' := by
  -- One chunk, two vectors: [1] from one model, [2] from another.
  refine ⟨⟨[1], [2], [3], [4], [1]⟩, ⟨[1], [2], [3], [4], [2]⟩, rfl, rfl, rfl, rfl, ?_⟩
  -- The bytes differ in the vector's last byte.
  decide

-- The broken framing that glued the strings without their lengths.
def unframed (c : Chunk) : Bytes := c.collection ++ c.parent ++ c.source ++ c.hash

-- Without lengths, moving a byte from one string to the next gives the same
-- bytes, so two different chunks would share a DocID.
theorem unframed_glue_collides :
    ∃ c c' : Chunk, unframed c = unframed c' ∧ c.collection ≠ c'.collection := by
  -- "ab" + "c" and "a" + "bc" glue to the same "abc".
  refine ⟨⟨[1, 2], [3], [], [], []⟩, ⟨[1], [2, 3], [], [], []⟩, rfl, ?_⟩
  -- The collection IDs differ.
  decide

end ChunkDocId
