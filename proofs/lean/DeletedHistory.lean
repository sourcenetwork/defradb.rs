/-!
# A deleted document's history keeps its access control

The story, in plain words. An owner adds a document to a collection with an
access policy. Its create, and every grant the owner makes on it (a reader),
are operations of the policy's relationship log, which keeps every operation
for good. A node reads the document by what its log says: the owner, and the
readers the owner granted. Anyone else (a foreign actor) is denied. A
document whose create this node's log does not hold yet is nobody's.

A delete removes the document's rows but leaves its history (its commits and
blocks) on the node, and records nothing in the log, so the history is read
under the same rule as before. A purge removes the history and also leaves
the log alone: when the owner adds the same content again, under the same
DocID, the reader granted before the purge reads it again. A deleted DocID
cannot be added again while its history is there. Nobody but the owner can add
a document under that DocID, because the DocID is derived from the first
block, which names its creator's signature; so this file has one owner.

What must never happen: a delete opens the history to the foreign actor or
closes it to the owner, a revoked reader still reads it, a document whose
create has not arrived is read by anyone, or the owner adding the document
again after a purge loses the reader it granted.

Code this models:
* `execute_single_mutation` in `crates/engine/query/src/runner/mutation.rs`
  (a delete records nothing in the log),
* `DB::purge_documents` in `crates/database/db/src/collection/ops/purge.rs`
  (a purge leaves the access state alone),
* `register_created_doc` in `crates/database/db/src/write/autocommit/helpers.rs`
  (a deleted DocID is refused),
* `ZanzibarDocumentACP::check_doc_access` in
  `crates/engine/acp/src/zanzibar/acp/document_acp.rs` (the read rule: an
  object the log's view does not hold is nobody's).
-/
namespace DeletedHistory

-- The actors that may try to read the document.
inductive Actor where
  -- The owner, the document's creator.
  | owner
  -- An actor the owner may grant `reader`.
  | reader
  -- An actor with no relationship to the document.
  | foreign
  deriving DecidableEq, Repr

-- Where the document is in its life.
inductive Phase where
  -- Rows and history are on the node.
  | live
  -- The rows are gone; the history is still on the node.
  | deleted
  -- Purged: rows, history and DocID mappings are gone.
  | gone
  deriving DecidableEq, Repr

-- What the node holds for one DocID.
structure State where
  -- Where the document is.
  phase : Phase
  -- Whether the read rule finds the document's create in the log's view.
  known : Bool
  -- Whether the view holds the owner's grant to the reader.
  readerGranted : Bool
  deriving DecidableEq, Repr

-- Whether a document in this phase still has its history on the node.
def hasHistory : Phase → Bool
  -- A purged document has none.
  | .gone => false
  -- Live and deleted documents keep theirs.
  | _ => true

-- Whom the view lets read, once it holds the create.
def viewAllows (s : State) (a : Actor) : Bool :=
  -- The owner always, the reader once granted, nobody else.
  a = .owner || (a = .reader && s.readerGranted)

-- The read rule: whether actor `a` may read the document's history in
-- state `s`. A document the view does not know is nobody's.
def canRead (s : State) (a : Actor) : Bool :=
  -- Nothing to read once the history is gone, nothing for an unknown document.
  hasHistory s.phase && s.known && viewAllows s a

-- A committed delete: the rows go, the log and its view stay as they are.
def delete (s : State) : State :=
  -- Only the phase changes.
  { s with phase := .deleted }

-- What a node did before the log: the delete also removed the document's
-- access-control object.
def deleteAndUnregister (_ : State) : State :=
  -- The phase changes and the create and grants leave the view.
  { phase := .deleted, known := false, readerGranted := false }

-- The owner revokes the reader: the revocation enters the log and the view.
def revoke (s : State) : State :=
  -- The grant goes from the view, if the view holds the create it builds on.
  { s with readerGranted := if s.known then false else s.readerGranted }

-- A purge removes the history and the DocID mappings, not the log.
def purge (s : State) : State :=
  -- Only the phase changes.
  { s with phase := .gone }

-- What a node did before the log: the purge also removed the object.
def purgeAndRelease (_ : State) : State :=
  -- Nothing is left for this DocID.
  { phase := .gone, known := false, readerGranted := false }

-- The owner adds the same content again. Refused (none) while a deleted
-- document's history is there; after a purge the new create is in the log
-- beside the first, so the view holds a create and keeps its grants.
def recreate (s : State) : Option State :=
  -- The answer depends only on where the document is.
  match s.phase with
  -- A purged DocID is added again, the grants the view holds kept.
  | .gone => some { s with phase := .live, known := true }
  -- A live or deleted DocID cannot be added again.
  | _ => none

-- A live document whose create is in the view, with or without the reader's grant.
def created (granted : Bool) : State :=
  -- Live, known, with or without the grant.
  { phase := .live, known := true, readerGranted := granted }

-- A live document that came from a peer before its create did.
def arrivedBeforeItsCreate : State :=
  -- Live, unknown, nothing granted that this node holds.
  { phase := .live, known := false, readerGranted := false }

/-- A delete changes nobody's access to the document's history. -/
theorem delete_keeps_access (s : State) (a : Actor) (h : s.phase = .live) :
    canRead (delete s) a = canRead s a := by
  -- Both states have history and the same view, so the rule answers alike.
  cases a <;> simp [delete, canRead, hasHistory, viewAllows, h]

/-- After a delete, the foreign actor still cannot read a protected document's history. -/
theorem deleted_history_hidden_from_foreign (granted : Bool) :
    canRead (delete (created granted)) .foreign = false := by
  -- The view still holds the create and names no foreign grant.
  simp [delete, created, canRead, hasHistory, viewAllows]

/-- The owner still reads its deleted document's history. -/
theorem owner_reads_deleted_history (granted : Bool) :
    canRead (delete (created granted)) .owner = true := by
  -- The view still holds the owner's create.
  simp [delete, created, canRead, hasHistory, viewAllows]

/-- A reader granted before the delete still reads after it. -/
theorem reader_keeps_grant_after_delete :
    canRead (delete (created true)) .reader = true := by
  -- The grant is in the log, which the delete left alone.
  simp [delete, created, canRead, hasHistory, viewAllows]

/-- Revoking the reader after the delete denies it. -/
theorem revoke_after_delete_denies_reader (granted : Bool) :
    canRead (revoke (delete (created granted))) .reader = false := by
  -- The view holds the create, so the revocation takes the grant away.
  simp [revoke, delete, created, canRead, hasHistory, viewAllows]

/-- A document whose create has not arrived is read by nobody. -/
theorem unknown_is_nobodys (a : Actor) :
    canRead arrivedBeforeItsCreate a = false := by
  -- The view does not hold the create, so the rule says no to everyone.
  simp [arrivedBeforeItsCreate, canRead]

/-- The old behaviour, under the rule that an unknown document is nobody's:
removing the object on delete leaks nothing but locks the owner out. -/
theorem unregister_on_delete_denies_owner (granted : Bool) :
    canRead (deleteAndUnregister (created granted)) .owner = false := by
  -- With the create gone from the view nobody reads, the owner included.
  simp [deleteAndUnregister, canRead]

/-- A deleted DocID cannot be added again while its history is there. -/
theorem recreate_refused_while_deleted (granted : Bool) :
    recreate (delete (created granted)) = none := by
  -- The deleted phase is not `gone`, so the create is refused.
  simp [recreate, delete, created]

/-- After a purge, the owner adding the same DocID again keeps the reader it granted. -/
theorem purged_then_recreated_keeps_reader :
    (recreate (purge (created true))).map (fun t => canRead t .reader) = some true := by
  -- The purge left the log, and so the grant, in place.
  simp [recreate, purge, created, canRead, hasHistory, viewAllows]

/-- After a purge, the document added again still denies the foreign actor. -/
theorem purged_then_recreated_hides_from_foreign (granted : Bool) :
    (recreate (purge (created granted))).map (fun t => canRead t .foreign) = some false := by
  -- The view names no foreign grant before or after.
  simp [recreate, purge, created, canRead, hasHistory, viewAllows]

/-- The old behaviour: a purge that removed the object made the document added
again lose the reader its owner had granted. -/
theorem release_on_purge_loses_reader :
    (recreate (purgeAndRelease (created true))).map (fun t => canRead t .reader) = some false := by
  -- The released view held no grant, so the new create starts with none.
  simp [recreate, purgeAndRelease, created, canRead, hasHistory, viewAllows]

end DeletedHistory
