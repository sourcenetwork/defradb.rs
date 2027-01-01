/-!
# ParallelBackEdges: patches planned ahead write what patches made in turn write

The story, in plain words. A DiskANN merge ends a slice by adding back-edges:
every node owed some is read, gets them, and is written. A merge on several
threads takes a chunk of owed nodes, works out every rewritten record before
writing any, and then writes them in order. A patch reads the record of its own
node, and codes, which no patch writes; and no node is owed twice, since the
edges owed are kept by node. So each record read ahead of the writes is the
record the patch would have read in its turn.

A tiny example. Nodes 1 and 2 are owed an edge to 9. Ahead: read 1 = [4],
read 2 = [5]; write 1 = [4, 9], write 2 = [5, 9]. In turn: read 1, write 1,
read 2 (untouched by that write), write 2. The same two records. Owe node 1
twice, once an edge to 8 and once to 9, and reading both ahead writes [4, 9]:
the edge to 8 is lost.

What must never happen: the records written after planning ahead differ from
the records written in turn (`planned_eq_serial`). Planning two patches of one
node ahead loses an edge (`planning_a_node_twice_loses_an_edge`).

Rust anchors: `DiskAnn::merge_slice_on`
(`crates/database/db/src/index/vector/engine/diskann/parallel.rs`) and
`DiskAnn::plan_back_edges` / `DiskAnn::stage_patch`
(`crates/database/db/src/index/vector/engine/diskann/back_edges.rs`). Checked
against the merge on one thread by the tests of
`crates/database/db/tests/vector/diskann_merge_parallel.rs`.
-/

namespace ParallelBackEdges

-- The records, by node.
variable {Record Edges : Type}

-- Write one node's record, leave the others.
def write (records : Nat → Record) (node : Nat) (record : Record) : Nat → Record :=
  -- the node written takes the new record, every other keeps its own
  fun other => if other = node then record else records other

-- In turn: each patch reads its node's record as the patches before left it.
def serial (patch : Edges → Record → Record) (records : Nat → Record) :
    List (Nat × Edges) → (Nat → Record)
  -- nothing owed, nothing written
  | [] => records
  -- read, patch, write, then the rest over what was written
  | owed :: rest => serial patch (write records owed.1 (patch owed.2 (records owed.1))) rest

-- Planned ahead: each patch reads its node's record as it was before any write.
def planned (patch : Edges → Record → Record) (before records : Nat → Record) :
    List (Nat × Edges) → (Nat → Record)
  -- nothing owed, nothing written
  | [] => records
  -- patch the record read ahead, write it in the patch's turn
  | owed :: rest =>
    planned patch before (write records owed.1 (patch owed.2 (before owed.1))) rest

-- With no node owed twice and none of the owed nodes written yet, the two write
-- the same records.
theorem planned_eq_serial (patch : Edges → Record → Record) (before records : Nat → Record)
    (owed : List (Nat × Edges)) (distinct : (owed.map Prod.fst).Nodup)
    (unwritten : ∀ node ∈ owed.map Prod.fst, records node = before node) :
    planned patch before records owed = serial patch records owed := by
  -- patch by patch, for any records the ones before have left
  induction owed generalizing records with
  -- no patches: both leave the records alone
  | nil => rfl
  | cons first rest ih =>
    -- the first node is none of the later ones, which are distinct
    simp only [List.map_cons, List.nodup_cons] at distinct
    simp only [planned, serial]
    -- its record is still the one read ahead
    rw [unwritten first.1 (by simp)]
    -- the rest agree if their records are still unwritten
    apply ih
    · exact distinct.2
    · intro node later
      -- a later node is not the one just written
      have other : node ≠ first.1 := fun same => distinct.1 (same ▸ later)
      simp only [write, if_neg other]
      exact unwritten node (by simp [later])

-- Node 1 owed twice: planned ahead, the second write drops the first edge.
theorem planning_a_node_twice_loses_an_edge :
    planned (fun edge edges => edge :: edges) (fun _ => []) (fun _ => []) [(1, 2), (1, 3)] 1
      ≠ serial (fun edge edges => edge :: edges) (fun _ => []) [(1, 2), (1, 3)] 1 := by
  -- planned leaves one edge, in turn leaves both
  simp [planned, serial, write]

end ParallelBackEdges
