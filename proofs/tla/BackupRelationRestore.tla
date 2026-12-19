---- MODULE BackupRelationRestore ----
\* The story, in plain words.
\*
\* A node restores a CAR block backup that holds a collection version with a
\* relation record: the blocks rebuild the version's fields, but a relation's
\* secondary side (the field that reads the relation the other way) and a
\* field whose shape no block carries are no block at all. The version record
\* carries them, and the restore's prelude applies them to the stored version
\* before the version's documents merge:
\*   1. Policies: a version record names the policy its definition could not
\*      resolve (name_policies). A version the node serves as a plain
\*      collection is refused (PolicyOnPublicVersion): the file would change
\*      who reads the node's documents.
\*   2. Branchable: a version record marks a `@branchable` collection
\*      (mark_branchable). A version the node serves as a plain collection is
\*      refused (BranchableOnPlainVersion): the file would give a collection
\*      with no collection history one.
\*   3. Relate: the record's relation metadata, collection set and field
\*      order are written to the stored version (relate, relate_field,
\*      order_fields). A version the node already serves under its name keeps
\*      what it serves when the operator declared the collection: a relation's
\*      secondary side is local-only by design, so a file never rewrites the
\*      local half of an operator's definition (SkipWhenServed). A collection
\*      an import activated is the import's own (ImportOwned): a later chain
\*      file or a corrected retry may reconcile the relation metadata onto the
\*      served version that import activated (CheckOwned).
\*   4. Activate: the version is made active and served under its name
\*      (activate, stage_restored_collection_version). From then on the node
\*      serves it.
\*   5. Body: the file's documents merge (Restore::record calls Restore::body,
\*      which runs the prelude first). A document's relation field resolves
\*      through the version's definition: if relate has not run, the field
\*      is not in the collection the merge handler reads and the document's
\*      relation value does not land.
\*
\* Who acts: one restorer, executing one step of its chosen order at a time.
\* What happens: each step may refuse or record what it did; once every step
\* is done the import is complete.
\*
\* What must never happen:
\*   1. a valid file refused - INV_NoRefusal: name_policies and
\*      mark_branchable must run before activate serves the version, or a
\*      plain version that the record makes policied/branchable is refused
\*      once activation already serves it;
\*   2. the stored version left without the relation fields its record
\*      carried - INV_RelationsRestored: relate must run before activate,
\*      because a version the node serves under its name is left as served
\*      (skip guard);
\*   3. a document merged before the relations its field resolves through -
\*      INV_DocRelationApplied: relate must run before the body, or a
\*      document's relation value does not land;
\*   4. a document merged before the prelude finished -
\*      INV_PreludeBeforeBody;
\*   5. a version the node served before the import as the operator's schema
\*      rewritten by the file - INV_ServedKept: relate's SkipWhenServed guard
\*      for a collection the import did not activate;
\*   6. the metadata a later chain file or corrected retry supplies for a
\*      served version the import activated left unapplied -
\*      INV_OwnedServedReconciled: relate checks ImportOwned and reconciles it.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_import/restore.rs
\*     Restore::prelude (name_policies, mark_branchable, relate, activate
\*     in that order), Restore::body (calls prelude before any document),
\*     Restore::record (Doc calls body);
\*   crates/database/db/src/backup/car_import/state.rs
\*     name_policies (PolicyOnPublicVersion), mark_branchable
\*     (BranchableOnPlainVersion), relate (served version skipped unless the
\*     collection is import-owned), relate_field, order_fields, place,
\*     activate (activate_unserved, stage_restored_collection_version,
\*     CollectionClash); crates/database/db/src/backup/mod.rs
\*     activated_collection_key (the import-owned collection mark).
\*
\* What is abstracted: one stored version with one relation record, its
\* document with a relation value, and one step per prelude phase. Policy
\* bodies, indexes, field blocks, signatures and crashes are other models'
\* (BackupVersionState, BackupRestoreResume, BackupRestoreOrder).
EXTENDS Naturals, Sequences

CONSTANTS
  Stream,          \* which order below this cfg runs
  SkipWhenServed,  \* TRUE: relate leaves a served version as the node serves it
  ServedBefore,    \* TRUE: the node already served this version before the import
  ImportOwned,     \* TRUE: the served version's collection was activated by an import of this chain
  CheckOwned,      \* TRUE: relate checks ImportOwned; FALSE: it skips every served version
  Branchable,      \* TRUE: the version record marks the collection branchable
  Policied         \* TRUE: the version record names a policy

\* The contract's order: the four prelude phases, then the body. name_policies
\* and mark_branchable see the version before activation serves it, relate
\* writes the version's relation metadata while it is still unserved, and
\* activate serves it before any document merges.
GreenOrder ==
  <<"Policies", "Branchable", "Relate", "Activate", "Body">>

\* Activation before relate: the version is served when relate meets it, so
\* relate skips its relation metadata (INV_RelationsRestored, and the
\* document's relation value is not applied).
RelateAfterActivateOrder ==
  <<"Policies", "Branchable", "Activate", "Relate", "Body">>

\* A document before relate: the body runs while the version lacks the
\* relation fields its record carries (INV_DocRelationApplied,
\* INV_PreludeBeforeBody).
BodyBeforeRelateOrder ==
  <<"Policies", "Branchable", "Body", "Relate", "Activate">>

\* Activation before mark_branchable: the newly served plain version is
\* refused BranchableOnPlainVersion (INV_NoRefusal).
BranchableAfterActivateOrder ==
  <<"Policies", "Relate", "Activate", "Branchable", "Body">>

\* Activation before name_policies: the newly served version without a
\* policy is refused PolicyOnPublicVersion (INV_NoRefusal).
PoliciesAfterActivateOrder ==
  <<"Branchable", "Relate", "Activate", "Policies", "Body">>

Orders ==
  [green |-> GreenOrder,
   relateAfterActivate |-> RelateAfterActivateOrder,
   bodyBeforeRelate |-> BodyBeforeRelateOrder,
   branchableAfterActivate |-> BranchableAfterActivateOrder,
   policiesAfterActivate |-> PoliciesAfterActivateOrder]

Order == Orders[Stream]

VARIABLES
  pos, metadata, served, active, policiesRun, branchableRun,
  relateRun, activateRun, docsMerged, docRelationApplied, refused

vars == <<pos, metadata, served, active, policiesRun, branchableRun,
          relateRun, activateRun, docsMerged, docRelationApplied, refused>>

\* Whether every step of the order is done.
done == pos = Len(Order)

TypeOK ==
  /\ pos \in 0..Len(Order)
  /\ metadata \in BOOLEAN
  /\ served \in BOOLEAN
  /\ active \in BOOLEAN
  /\ policiesRun \in BOOLEAN
  /\ branchableRun \in BOOLEAN
  /\ relateRun \in BOOLEAN
  /\ activateRun \in BOOLEAN
  /\ docsMerged \in BOOLEAN
  /\ docRelationApplied \in BOOLEAN
  /\ refused \in {"", "PolicyOnPublicVersion", "BranchableOnPlainVersion"}

Init ==
  /\ pos = 0
  /\ metadata = FALSE
  /\ served = ServedBefore
  /\ active = ServedBefore
  /\ policiesRun = FALSE
  /\ branchableRun = FALSE
  /\ relateRun = FALSE
  /\ activateRun = FALSE
  /\ docsMerged = FALSE
  /\ docRelationApplied = FALSE
  /\ refused = ""

\* name_policies: a version record names a policy; a version the node serves
\* as a plain collection is refused.
PoliciesAction ==
  /\ policiesRun' = TRUE
  /\ IF Policied /\ served /\ ~ServedBefore
       THEN refused' = "PolicyOnPublicVersion"
       ELSE refused' = refused
  /\ UNCHANGED <<metadata, served, active, branchableRun, relateRun,
                 activateRun, docsMerged, docRelationApplied>>

\* mark_branchable: a version record marks a branchable collection; a
\* version the node serves as a plain collection is refused.
BranchableAction ==
  /\ branchableRun' = TRUE
  /\ IF Branchable /\ served /\ ~ServedBefore
       THEN refused' = "BranchableOnPlainVersion"
       ELSE refused' = refused
  /\ UNCHANGED <<metadata, served, active, policiesRun, relateRun,
                 activateRun, docsMerged, docRelationApplied>>

\* relate: write the record's relation metadata to the stored version, unless
\* the node already serves this version under its name, the guard is on, and
\* the served collection is the operator's (not activation by an import).
RelateAction ==
  /\ relateRun' = TRUE
  /\ metadata' = IF SkipWhenServed /\ served /\ (~CheckOwned \/ ~ImportOwned)
                   THEN metadata
                   ELSE TRUE
  /\ UNCHANGED <<served, active, policiesRun, branchableRun,
                 activateRun, docsMerged, docRelationApplied, refused>>

\* activate: the version is staged active and served under its name.
ActivateAction ==
  /\ activateRun' = TRUE
  /\ served' = TRUE
  /\ active' = TRUE
  /\ UNCHANGED <<metadata, policiesRun, branchableRun, relateRun,
                 docsMerged, docRelationApplied, refused>>

\* body: the document merges. Its relation field resolves through the
\* version's definition, so relation metadata must already be in place (or
\* the node already served its own version).
BodyAction ==
  /\ docsMerged' = TRUE
  /\ docRelationApplied' = (metadata \/ ServedBefore)
  /\ UNCHANGED <<metadata, served, active, policiesRun, branchableRun,
                 relateRun, activateRun, refused>>

Step(name) ==
  CASE name = "Policies" -> PoliciesAction
    [] name = "Branchable" -> BranchableAction
    [] name = "Relate" -> RelateAction
    [] name = "Activate" -> ActivateAction
    [] name = "Body" -> BodyAction

Next ==
  \/ done /\ UNCHANGED vars
  \/ ~done /\ Step(Order[pos + 1]) /\ pos' = pos + 1

Spec == Init /\ [][Next]_vars

\* A valid file is never refused.
INV_NoRefusal ==
  refused = ""

\* Every version's record-applied relation metadata is in place once the
\* import is done, unless the node already served its own version.
INV_RelationsRestored ==
  done => (metadata \/ ServedBefore)

\* A document's relation value lands only if the version's relation
\* metadata was in place when it merged (or the node served it before).
INV_DocRelationApplied ==
  docsMerged => docRelationApplied

\* Documents merge only after every prelude phase ran.
INV_PreludeBeforeBody ==
  docsMerged => (policiesRun /\ branchableRun /\ relateRun /\ activateRun)

\* The file never rewrites a version the node served before the import as
\* the operator's own schema.
INV_ServedKept ==
  (ServedBefore /\ ~ImportOwned) => (metadata = FALSE)

\* A served version the node's import activated gets the metadata a later
\* chain file or corrected retry supplies: the ownership check does not skip
\* it like an operator-declared version.
INV_OwnedServedReconciled ==
  done => ((ServedBefore /\ ImportOwned) => (metadata = TRUE))

====
