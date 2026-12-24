---- MODULE DeletedHistory ----
\* The story, in plain words.
\*
\* An owner adds a document to a collection that has an access policy. The
\* document's create, and every grant and revocation the owner makes on it,
\* are operations of the policy's relationship log, and the log keeps every
\* operation for good. A node reads the document by what its log says: the
\* owner, and the readers the owner granted. Everyone else (a foreign actor)
\* is denied. A document whose create this node's log does not hold yet (it
\* came from a peer before its create did) is nobody's: nobody reads it.
\*
\* When the owner deletes the document, its rows go, but its history stays on
\* the node: the commits `_commits` lists, the blocks served by CID and over
\* P2P. The history stays under the same decision as before the delete,
\* because the log still holds the create and the grants: the reader still
\* reads, the foreign actor still does not, and the owner can still revoke the
\* reader. The delete commits in one transaction, or not at all.
\*
\* A deleted document's DocID cannot be added again while its history is
\* there. A purge removes the history from the node and leaves the log alone,
\* so when the owner adds the same content again, under the same DocID, the
\* new create counts with the first, and the reader granted before the purge
\* reads it again. Nobody else can add a document under that DocID: it is
\* derived from the first block, whose signature names its creator, so another
\* creator's same content gets another DocID.
\*
\* What must never happen:
\*   - anyone reads a document's history whom its owner has not let read it
\*     (INV_NoUnintendedRead);
\*   - the owner, or a reader the owner means to read, cannot read the history
\*     the node keeps once its create has arrived (INV_IntendedReads);
\*   - the DocID changes owner (INV_OwnerFixed);
\*   - a deleted DocID comes back to life while its history is there
\*     (INV_NoResurrection).
\*
\* Code this models:
\*   crates/engine/query/src/runner/mutation.rs             execute_single_mutation (a
\*       delete records nothing in the policy's log)
\*   crates/database/db/src/collection/ops/purge.rs         DB::purge_documents (a purge
\*       removes rows and history and leaves the access state alone)
\*   crates/database/db/src/write/autocommit/helpers.rs     register_created_doc (refuses
\*       a document that has been deleted: the fence)
\*   crates/database/db/src/block/builder/compute.rs        compute_document_blocks_with_access (the
\*       first block names its signature before its CID, and the DocID is derived from it)
\*   crates/engine/acp/src/zanzibar/acp/document_acp.rs     ZanzibarDocumentACP::check_doc_access
\*       (an object the log's view does not hold is nobody's)
EXTENDS Naturals

\* Each guard can be switched off by a RED configuration.
\* KeepOnDelete:     a committed delete leaves the log's create and grants alone.
\* KeepOnPurge:      a purge leaves them alone too.
\* FenceRecreate:    a create of a DocID whose deleted history is still there is refused.
\* BindDocID:        the DocID commits to its creator's signature.
\* UnknownIsNobodys: a document whose create the log does not hold is read by nobody.
CONSTANTS KeepOnDelete, KeepOnPurge, FenceRecreate, BindDocID, UnknownIsNobodys

\* The owner, another creator, a reader the owner may grant, and a stranger.
Owner == "owner"
OtherOwner == "other-owner"
Reader == "reader"
Foreign == "foreign"
\* Everyone who might try to read.
Actors == {Owner, OtherOwner, Reader, Foreign}

\* phase: "live" (rows and history), "deleted" (history only) or "gone" (purged).
\* pending: a delete is staged in an open transaction.
\* arrived: the create has reached this node's log; an oracle no bug clears.
\* known: the read rule finds the create in the log's view.
\* owner: the creator the DocID belongs to.
\* grants: the readers the view lets read besides the owner.
\* intended: whom the owner means to let read, besides itself; the oracle.
\* leaked: someone outside the owner's intent read the history.
\* resurrected: a deleted DocID was added again while its history was there.
VARIABLES phase, pending, arrived, known, owner, grants, intended, leaked, resurrected

\* Every variable, for stuttering steps.
vars == <<phase, pending, arrived, known, owner, grants, intended, leaked, resurrected>>

\* The kinds of values each variable may hold.
TypeOK ==
  /\ phase \in {"live", "deleted", "gone"}
  /\ pending \in BOOLEAN
  /\ arrived \in BOOLEAN
  /\ known \in BOOLEAN
  /\ owner \in Actors
  /\ grants \subseteq {Reader}
  /\ intended \subseteq {Reader}
  /\ leaked \in BOOLEAN
  /\ resurrected \in BOOLEAN

\* The history is on the node while the document is live or deleted.
HasHistory == phase \in {"live", "deleted"}

\* The read rule: with the create in the view, the owner and its grants read;
\* without it nobody does. Without UnknownIsNobodys an unknown document reads
\* as public, as the node did before.
Allows(a) == IF known THEN a = owner \/ a \in grants ELSE ~UnknownIsNobodys

\* The document is live. Its create may already be in this node's log (the
\* owner wrote it here), or still on its way from a peer.
Init ==
  /\ phase = "live"
  /\ pending = FALSE
  /\ arrived \in BOOLEAN
  /\ known = arrived
  /\ owner = Owner
  /\ grants = {}
  /\ intended = {}
  /\ leaked = FALSE
  /\ resurrected = FALSE

\* The create reaches this node's log.
CreateArrives ==
  /\ ~arrived
  /\ arrived' = TRUE
  /\ known' = TRUE
  /\ UNCHANGED <<phase, pending, owner, grants, intended, leaked, resurrected>>

\* The owner grants the reader; on this node a grant counts once the create
\* it builds on is held.
Grant ==
  /\ known
  /\ grants' = grants \cup {Reader}
  \* The owner now means the reader to read.
  /\ intended' = intended \cup {Reader}
  /\ UNCHANGED <<phase, pending, arrived, known, owner, leaked, resurrected>>

\* The owner revokes the reader. The owner's intent changes at once; the view
\* changes once the revocation is in this node's log.
Revoke ==
  /\ intended' = intended \ {Reader}
  /\ grants' = IF known THEN grants \ {Reader} ELSE grants
  /\ UNCHANGED <<phase, pending, arrived, known, owner, leaked, resurrected>>

\* The owner stages a delete of the live document in a transaction.
BeginDelete ==
  /\ phase = "live" /\ ~pending
  /\ pending' = TRUE
  /\ UNCHANGED <<phase, arrived, known, owner, grants, intended, leaked, resurrected>>

\* The transaction commits: the rows go, the history stays. A delete merged
\* from a peer commits the same way. Without KeepOnDelete the delete also
\* drops the create and grants from what the read rule sees.
CommitDelete ==
  /\ pending
  /\ pending' = FALSE
  /\ phase' = "deleted"
  /\ known' = (known /\ KeepOnDelete)
  /\ grants' = IF KeepOnDelete THEN grants ELSE {}
  /\ UNCHANGED <<arrived, owner, intended, leaked, resurrected>>

\* The transaction is discarded, or the node restarts before it commits:
\* nothing it staged lands.
AbortDelete ==
  /\ pending
  /\ pending' = FALSE
  /\ UNCHANGED <<phase, arrived, known, owner, grants, intended, leaked, resurrected>>

\* A purge removes the history and the DocID mappings. Without KeepOnPurge it
\* also drops the create and grants from what the read rule sees.
Purge ==
  /\ HasHistory /\ ~pending
  /\ phase' = "gone"
  /\ known' = (known /\ KeepOnPurge)
  /\ grants' = IF KeepOnPurge THEN grants ELSE {}
  /\ UNCHANGED <<pending, arrived, owner, intended, leaked, resurrected>>

\* The DocID is added again: a purged one, or, without FenceRecreate, a
\* deleted one. With BindDocID only its owner's create can name it; without,
\* another creator's same content names it too. The new create is in the log
\* beside the first, so the read rule finds a create again.
Recreate ==
  \E creator \in IF BindDocID THEN {owner} ELSE {Owner, OtherOwner} :
    /\ phase = "gone" \/ (phase = "deleted" /\ ~FenceRecreate)
    /\ ~pending
    /\ phase' = "live"
    /\ resurrected' = (resurrected \/ phase = "deleted")
    /\ owner' = creator
    /\ arrived' = TRUE
    /\ known' = TRUE
    /\ UNCHANGED <<pending, grants, intended, leaked>>

\* Actor a reads the history (`_commits`, a block, a P2P fetch). A read the
\* rule allows to someone outside the owner's intent is a leak.
Read(a) ==
  /\ HasHistory /\ Allows(a)
  /\ leaked' = (leaked \/ (a # owner /\ a \notin intended))
  /\ UNCHANGED <<phase, pending, arrived, known, owner, grants, intended, resurrected>>

\* One step is any of the above.
Next ==
  \/ CreateArrives \/ Grant \/ Revoke
  \/ BeginDelete \/ CommitDelete \/ AbortDelete
  \/ Purge \/ Recreate
  \/ \E a \in Actors : Read(a)

\* Every behaviour starts at Init and takes steps of Next.
Spec == Init /\ [][Next]_vars

\* Nobody ever reads a document's history whom its owner has not let read it:
\* not the foreign actor after a delete, not a revoked reader, and nobody
\* before the create arrives.
INV_NoUnintendedRead == ~leaked

\* Once the create has arrived, the owner and every reader it means to read
\* can read the history the node keeps, deleted or added again.
INV_IntendedReads ==
  (HasHistory /\ arrived) => \A a \in {owner} \cup intended : Allows(a)

\* The DocID belongs to its first creator for good.
INV_OwnerFixed == owner = Owner

\* A deleted DocID is not added again while its history is there.
INV_NoResurrection == ~resurrected
====
