/-!
# DiskAnnCodesOnly: a trained node's vector is rebuilt from its document

The story, in plain words. A DiskANN index created with `codesOnly` keeps no
copy of a vector in its nodes once it is trained. Each node is an id and a
"deleted" flag; the vector lives only in the document the node indexes. When a
search (or a merge) reads such a node, the store looks the document up and puts
the vector back: it decodes the document's one indexed field and prepares it
the way the index always prepared a vector (narrowed to `f32`, and under cosine
scaled to unit length). A node that still holds its own copy is returned as it
is. A node whose document is gone, or whose field no longer holds a vector the
index would have accepted, reads as deleted.

Who acts: a writer stores a node, either with its vector or, when the
collection allows it, without. The training pass may strip the vectors from
nodes it already holds. A reader fills a node in from its document.

What must never happen:
* a node rebuilt from its document ranks by a different vector than the copy
  the index used to keep would have (`reconstructed_equals_kept`);
* stripping the copy at training changes what any read returns
  (`training_drop_preserves_reads`);
* a rebuilt vector is anything other than what preparing the document's field
  gives (`reconstructed_vector_is_prepared`);
* a node whose document was cleared or deleted comes back as a live node
  (`cleared_document_is_a_tombstone`), or a deleted node comes back to life
  (`fill_leaves_a_tombstone`);
* a collection that is not allowed to drop vectors (a lens is somewhere in its
  history, so stored bytes are not what was indexed) reads a node by the
  document instead of by the copy it kept (`kept_copy_ignores_the_document`);
* reading a node twice gives two different answers (`fill_idempotent`).

Rust anchors: `KvNodeStore::get_node`, `document_vector` and `scan_records`
(`crates/database/db/src/index/vector/store/kv.rs`), `VectorField::decode` and
`prepare` (`crates/database/db/src/index/vector/documents.rs`), the training
drop in `DiskAnn::train_and_build`
(`crates/database/db/src/index/vector/engine/diskann/build.rs`) and the
trained insert in `DiskAnn::insert_prepared`
(`crates/database/db/src/index/vector/engine/diskann/mod.rs`).

How the model reads the Rust. A vector is a type `Vec` the proofs never look
inside. The document's field value is a `Raw`. `prep` is `VectorField::prepare`:
it turns a raw value into the vector the index ranks by, or into `none` for a
value a document write would not have indexed (empty, or with no direction
under cosine). The Rust node's "empty vector" is `none` here. The index's own
write path prepares the same raw value with the same function, which is the
hypothesis `prep r = some v` below.
-/

namespace DiskAnnCodesOnly

-- The proofs work for any kinds of raw value and prepared vector.
variable {Raw Vec : Type}

-- A stored node: the copy of its vector it keeps (`none` is the empty vector
-- of a codes-only node) and whether it is a tombstone.
structure Node (Vec : Type) where
  -- The vector held in the node's own value, if it holds one.
  stored : Option Vec
  -- Whether the node is a tombstone, never ranked.
  deleted : Bool
deriving DecidableEq, Repr

-- Writing a node. When the collection allows dropping vectors the node keeps
-- none; otherwise it keeps the vector it was given. (Rust: `nodes_hold_no_vector`
-- choosing between `Vec::new()` and the vector in `insert_prepared` and
-- `train_and_build`.)
def writeNode (drops : Bool) (v : Vec) : Node Vec :=
  -- A live node, with or without its copy.
  { stored := if drops then none else some v, deleted := false }

-- What the training pass does to a node it already holds: when the collection
-- allows dropping, a node holding a copy loses it. (Rust: the
-- `write_node(id, Vec::new())` after `graph_insert` in `train_and_build`.)
def trainDrop (drops : Bool) (n : Node Vec) : Node Vec :=
  -- Only a node that holds a copy, in a collection that allows dropping, changes.
  if drops && n.stored.isSome then { n with stored := none } else n

-- Reading a node, given what its document holds. (Rust: `KvNodeStore::get_node`
-- with `document_vector`.)
def fill (prep : Raw → Option Vec) (doc : Option Raw) (n : Node Vec) : Node Vec :=
  -- A tombstone is never ranked, so its document is never read.
  if n.deleted then n
  else match n.stored with
    -- A node with its own copy is returned as stored.
    | some _ => n
    -- A node with no copy takes the vector prepared from its document ...
    | none =>
      match doc.bind prep with
      | some v => { stored := some v, deleted := false }
      -- ... and when there is none to rank, it is a tombstone.
      | none => { n with deleted := true }

-- Promise: a node that holds its own copy is returned exactly as stored.
theorem fill_keeps_a_stored_copy
    (prep : Raw → Option Vec) (doc : Option Raw) (v : Vec)
    : fill prep doc (⟨some v, false⟩ : Node Vec) = ⟨some v, false⟩ := by
  -- A live node with a copy takes the "own copy" branch.
  simp [fill]

-- Promise: a tombstone stays a tombstone and is returned unchanged, whatever
-- its document says.
theorem fill_leaves_a_tombstone
    (prep : Raw → Option Vec) (doc : Option Raw) (n : Node Vec)
    (h : n.deleted = true)
    : fill prep doc n = n := by
  -- The first branch of `fill` returns the node.
  simp [fill, h]

-- Promise: a node rebuilt from its document ranks by exactly the vector the
-- index used to keep in it. Writing the node without its copy and reading it
-- gives the same node as writing it with the copy, so dropping the copy changes
-- nothing a search can see.
theorem reconstructed_equals_kept
    (prep : Raw → Option Vec) (r : Raw) (v : Vec) (h : prep r = some v)
    (drops : Bool)
    : fill prep (some r) (writeNode drops v) = ⟨some v, false⟩ := by
  -- Split on whether the collection drops vectors; both reads end at `some v`.
  cases drops <;> simp [fill, writeNode, h]

-- Promise: stripping the copy when training finishes changes no read. A node
-- written with its vector, then stripped, reads as the node before stripping.
theorem training_drop_preserves_reads
    (prep : Raw → Option Vec) (r : Raw) (v : Vec) (h : prep r = some v)
    (drops : Bool)
    : fill prep (some r) (trainDrop drops (writeNode false v))
        = fill prep (some r) (writeNode false v) := by
  -- Split on dropping; after a strip the read rebuilds `some v` from the document.
  cases drops <;> simp [fill, writeNode, trainDrop, h]

-- Promise: a vector the store rebuilds is exactly what preparing the document's
-- field gives, never anything else.
theorem reconstructed_vector_is_prepared
    (prep : Raw → Option Vec) (doc : Option Raw) (n : Node Vec) (w : Vec)
    (hnone : n.stored = none) (hlive : n.deleted = false)
    (hw : (fill prep doc n).stored = some w)
    : doc.bind prep = some w := by
  -- Unfold the read; only the "rebuild from the document" branch can give `some w`.
  unfold fill at hw
  simp only [hlive, hnone] at hw
  -- Split on what the document gives.
  cases hd : doc.bind prep with
  | none => simp [hd] at hw
  | some v =>
    -- The rebuilt node holds `v`, so `v = w`.
    simp [hd] at hw
    simp [hw]

-- Promise: when the document is updated, a node with no copy ranks by the new
-- value, which is what keeps a codes-only index exact after an update.
theorem updated_document_ranks_by_the_new_vector
    (prep : Raw → Option Vec) (old new : Raw) (v v' : Vec)
    (_hold : prep old = some v) (hnew : prep new = some v')
    : fill prep (some new) (writeNode true v) = ⟨some v', false⟩ := by
  -- The node holds no copy, so the read goes to the new document value.
  simp [fill, writeNode, hnew]

-- Promise: a node whose document is gone, or holds no vector the index would
-- have accepted, reads as a tombstone: never returned.
theorem cleared_document_is_a_tombstone
    (prep : Raw → Option Vec) (doc : Option Raw) (v : Vec)
    (h : doc.bind prep = none)
    : (fill prep doc (writeNode true v)).deleted = true := by
  -- A codes-only node reads its document, finds nothing to rank, and is marked deleted.
  simp [fill, writeNode, h]

-- Promise: a collection that may not drop vectors keeps its copy and ignores the
-- document when reading, so a migrated vector the index recorded still wins
-- over the stored bytes.
theorem kept_copy_ignores_the_document
    (prep : Raw → Option Vec) (doc : Option Raw) (v : Vec)
    : fill prep doc (writeNode false v) = ⟨some v, false⟩ := by
  -- The node holds its copy, so the read never reaches the document.
  simp [fill, writeNode]

-- Promise: reading a node twice gives the answer of reading it once.
theorem fill_idempotent
    (prep : Raw → Option Vec) (doc : Option Raw) (n : Node Vec)
    : fill prep doc (fill prep doc n) = fill prep doc n := by
  -- Split on every branch of the read; each result is already a fixed point.
  unfold fill
  cases hd : n.deleted <;> cases hs : n.stored <;> simp [hd, hs] <;>
    (cases hp : doc.bind prep <;> simp [hp])

-- A concrete case: with prepare as the identity on non-empty vectors, a
-- document holding `[7]` rebuilds a copy-less node as `[7]`, and a cleared
-- document makes it a tombstone.
theorem rebuilds_from_the_document :
    let prep : List Nat → Option (List Nat) := fun r => if r = [] then none else some r
    fill prep (some [7]) (writeNode true [7]) = ⟨some [7], false⟩
    ∧ (fill prep none (writeNode true [7])).deleted = true := by
  -- Compute both reads.
  decide

end DiskAnnCodesOnly
