---- MODULE BackupHeldDocument ----
\* The story, in plain words.
\*
\* A block backup import must know, for each document of the file, whether
\* the node holds it already. A document the node holds keeps its own access:
\* a relationship the file carries on it is not the import's to store. A
\* document the import creates gets the relationships the file holds.
\*
\* An import merges a document in one write, which gives its first block an
\* owner (the document it belongs to), and marks that block merged in a
\* second write. It keeps two marks of what it created:
\*   - by the document's first block, on the node from before the merge: it
\*     is how a run of the same import knows the document for its own;
\*   - by the document's ID, written in a third write of its own, after the
\*     merged mark: only a document with it gets the import's relationships.
\* An import may stop after any of the first two writes.
\*
\* Who acts: a first import, by the caller First, which may stop before its
\* last write and be run again; and a second import, of another backup that
\* holds the same document under other relationships.
\*
\* What must never happen:
\*   1. the second import stores its relationships on the document the first
\*      one merged (INV_HeldKeepsAccess);
\*   2. the first import, run to its end, leaves its document without its own
\*      relationships (INV_OwnFinishes).
\*
\* The guards, each with a RED configuration that breaks it:
\*   - a document is held from the write that merged it (ByOwner TRUE).
\*     Red_ByMergedMark reads the merged mark alone, so a document merged and
\*     not marked yet looks like one the node does not hold.
\*   - a held document with the import's mark by first block is still its own
\*     (ByClaim TRUE). Red_NoClaim ignores that mark, so a run again takes
\*     the document it merged for one the node had, and never writes the mark
\*     by ID.
\*
\* What is abstracted: one document; history pruning, purges, peers and chains are left out.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_import/restore.rs Restore::created
\*     whether the node holds the document and whether it is the import's
\*     own; Restore::settle  the second write; Restore::flush_relationships
\*   crates/database/db/src/backup/car_import/restore/batch.rs
\*     Restore::publish_created  the third write
\*   crates/database/db/src/backup/car_import/record.rs owned, genesis_mark,
\*     has_genesis_mark, doc_mark
\*   crates/database/db/src/backup/car_import/state.rs created  the mark by
\*     ID a relationship needs

CONSTANT
  \* TRUE: a block a document owns is held | FALSE: only a block marked merged
  ByOwner,
  \* TRUE: a held document with the mark by first block is the import's own |
  \* FALSE: only a document the node does not hold is
  ByClaim

ASSUME ByOwner \in BOOLEAN
ASSUME ByClaim \in BOOLEAN

VARIABLES
  owned,   \* whether the document owns its first block: the merge committed
  marked,  \* whether that block is marked merged
  claimed, \* whether the first import's mark by first block is stored
  noted,   \* whether its mark by document ID is stored
  own,     \* whether its run in progress takes the document for its own
  access,  \* whose relationships the document has: nobody's, "first" or "second"
  first,   \* where the first import is
  second   \* where the second import is

\* All the variables, for steps that change nothing.
vars == <<owned, marked, claimed, noted, own, access, first, second>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ owned \in BOOLEAN
  /\ marked \in BOOLEAN
  /\ claimed \in BOOLEAN
  /\ noted \in BOOLEAN
  /\ own \in BOOLEAN
  /\ access \subseteq {"first", "second"}
  /\ first \in {"start", "merged", "marked", "noted", "stopped", "ended"}
  /\ second \in {"waiting", "ended"}

\* An empty node.
Init ==
  /\ owned = FALSE
  /\ marked = FALSE
  /\ claimed = FALSE
  /\ noted = FALSE
  /\ own = FALSE
  /\ access = {}
  /\ first = "start"
  /\ second = "waiting"

\* Whether an import finds the document on the node as it reads its record.
Held == marked \/ (ByOwner /\ owned)

\* The first import's merge: the document is new to it, so it is its own; its
\* mark by first block is on the node and the document owns that block.
Merge ==
  /\ first = "start"
  /\ first' = "merged"
  /\ owned' = TRUE
  /\ claimed' = TRUE
  /\ own' = TRUE
  /\ UNCHANGED <<marked, noted, access, second>>

\* Its second write: the block is marked merged.
Mark ==
  /\ first = "merged"
  /\ first' = "marked"
  /\ marked' = TRUE
  /\ UNCHANGED <<owned, claimed, noted, own, access, second>>

\* Its third write: the mark by document ID, only by a run that takes the
\* document for its own. Another run writes nothing and goes on.
Note ==
  /\ first = "marked"
  /\ first' = "noted"
  /\ noted' = (noted \/ own)
  /\ UNCHANGED <<owned, marked, claimed, own, access, second>>

\* It ends, storing its relationships only on a document with the mark by ID.
Relate ==
  /\ first = "noted"
  /\ first' = "ended"
  /\ access' = IF noted THEN access \cup {"first"} ELSE access
  /\ UNCHANGED <<owned, marked, claimed, noted, own, second>>

\* It stops after its merge, or after the merged mark, before the mark by ID.
Stop ==
  /\ first \in {"merged", "marked"}
  /\ first' = "stopped"
  /\ UNCHANGED <<owned, marked, claimed, noted, own, access, second>>

\* Its caller runs it again. The document is its own when the node does not
\* hold it, or when it does and the mark by first block says so.
RunAgain ==
  /\ first = "stopped"
  /\ first' = "merged"
  /\ own' = (~Held \/ (ByClaim /\ claimed))
  /\ UNCHANGED <<owned, marked, claimed, noted, access, second>>

\* The second import, which comes once the first one merged: it reads the
\* document's record and, only when it does not find the document on the node,
\* takes it for one it creates and stores its relationships on it. One step,
\* as what it found when it read decides what it stores.
SecondImports ==
  /\ second = "waiting"
  /\ owned
  /\ second' = "ended"
  /\ access' = IF Held THEN access ELSE access \cup {"second"}
  /\ UNCHANGED <<owned, marked, claimed, noted, own, first>>

\* Both imports are over.
Done ==
  /\ first = "ended"
  /\ second = "ended"
  /\ UNCHANGED vars

\* Any of the steps above, in any order.
Next ==
  \/ Merge \/ Mark \/ Note \/ Relate \/ Stop \/ RunAgain
  \/ SecondImports \/ Done

\* The whole behaviour: start empty, then any steps.
Spec == Init /\ [][Next]_vars

\* The document never takes the second backup's relationships.
INV_HeldKeepsAccess == "second" \notin access

\* Once the first import ended, its document has its own relationships.
INV_OwnFinishes == first = "ended" => "first" \in access

====
