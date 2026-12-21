---- MODULE BackupCreatedMark ----
\* The story, in plain words. While a block backup import runs, it marks each
\* document and collection it creates under the backup's header, and it stores
\* the caller's identity as the mark's value (empty when the caller has none).
\* All anonymous callers share the empty value. A document's created mark is
\* written once: a later create by a different caller neither claims nor
\* overwrites it, and a run by a different caller must neither read it as its
\* own creation nor restore a relationship on that object. A later run by the
\* same caller reads its own mark as creation.
\*
\* A backup also carries collection version records. Each record names a
\* version ID and a collection ID. The version's definition is stored under its
\* version ID and names its own collection. When an import activates an
\* unserved collection, it reads the stored version in the same transaction,
\* refuses a version whose stored collection differs from the record's
\* (`CollectionVersionMismatch`), and refuses a missing or undecodable version
\* as corrupt. Only a stored version whose collection matches the record may
\* activate, and that activation writes the collection created mark with the
\* importing caller's identity.
\*
\* Who acts: one caller at a time imports, may be replaced by another caller
\* between runs; the created marks persist across runs.
\*
\* What must never happen:
\*   - a relationship is restored on an object whose created mark carries a
\*     different caller's identity (`INV_OwnCreatedOnly`);
\*   - a collection activates through a version whose stored collection is not
\*     the record's collection, or is missing or undecodable
\*     (`INV_ActivatedVersionMatches`);
\*   - an activated collection's created mark does not carry the activating
\*     caller's identity (`INV_CollectionMarkCaller`).
\*
\* RED configurations:
\*   Red_CallerIgnored  the old created-mark check tests only whether a mark
\*     exists, not whose identity it carries: a second caller restores a
\*     relationship on the first caller's mark and passes
\*     (INV_OwnCreatedOnly fails).
\*   Red_VersionIgnored  activation trusts the version record's collection and
\*     never reads the stored version: a version whose stored collection is
\*     another one activates (INV_ActivatedVersionMatches fails).
\*   Red_Overwrite       the old last-writer-wins create writes the second
\*     caller's mark over the first caller's mark, so the second caller
\*     restores a relationship on the first caller's document
\*     (INV_OwnCreatedOnly fails).
\*
\* Code it models:
\*   crates/database/db/src/backup/car_import/record.rs
\*     caller_value (the value written into a created mark),
\*     genesis_mark, doc_mark, collection_mark (the created mark keys),
\*     has_genesis_mark (the exact caller-value comparison), and
\*     held_by_other (a present mark with another caller's value refuses the
\*     create);
\*   crates/database/db/src/backup/car_import/restore.rs
\*     Restore::created (refuses a mark another caller holds), Restore::end_span / Restore::heads
\*     (rechecks the genesis mark before claiming the DocID), and
\*     Restore::flush (writes marks once, leaving another caller's mark
\*     unchanged);
\*   crates/database/db/src/backup/car_import/state.rs
\*     store_relationships (a relationship needs the exact caller value on the
\*     document or collection mark) and activate_unserved (reads the stored
\*     version, refuses a mismatch, missing or undecodable version, and writes
\*     the collection mark with the caller's identity);
\*   crates/database/db/src/backup/error.rs
\*     BackupError::CollectionVersionMismatch (the mismatch refusal).
EXTENDS Naturals

CONSTANTS
  CheckCaller,  \* TRUE: created marks are checked against the caller's exact value; FALSE: the old existence-only check
  CheckVersion, \* TRUE: activation reads the stored version's collection and refuses a mismatch; FALSE: the old check trusts the record
  OverwriteMark \* TRUE: a later create overwrites another caller's mark (the old bug); FALSE: a mark is written once

ASSUME CheckCaller \in BOOLEAN
ASSUME CheckVersion \in BOOLEAN
ASSUME OverwriteMark \in BOOLEAN

\* The two object kinds a created mark can name: a document and a collection.
Objects == {"document", "collection"}

\* The callers the model explores: an anonymous caller and two distinct DIDs,
\* represented by their identity text.
Callers == {"anonymous", "alice", "bob"}

\* The values a created mark can hold: the empty value for an anonymous
\* caller, or a named caller's identity.
CallerValues == {"", "alice", "bob"}

\* The collection IDs a backup and a node can name.
Collections == {"users", "book"}

\* The outcomes of trying to activate an active version record.
Activations == {"idle", "activated", "alreadyServed", "clash", "mismatch", "corrupt"}

\* The value `caller_value` writes for caller `c`: the identity text, or the
\* empty string when the caller has no identity.
CallerValue(c) ==
  CASE c = "anonymous" -> ""
    [] OTHER -> c

\* The variables of the model.
VARIABLES
  caller,             \* the caller running the current import or restore attempt
  mark,               \* mark[o]: the stored created mark value, or "absent" when there is no mark
  creator,            \* creator[o]: the caller that first wrote o's created mark, or "none"
  restored,           \* the (object, caller) pairs whose relationship restore was accepted
  bad,                \* whether a relationship was restored on an object another caller created (the defect's flag)
  recordCollection,   \* the collection ID the backup's version record names
  storedCollection,   \* the collection ID the stored CollectionVersion names, or "missing"/"unreadable"
  servedCollection,   \* the collection ID the node currently serves under the record's name, or "none"
  activation,         \* what the activation transaction decided: idle, activated, alreadyServed, clash, mismatch, corrupt
  activatedBy         \* the caller whose activation wrote the collection mark, or "none"

\* Every variable, for the clauses that keep them unchanged.
vars == <<caller, mark, creator, restored, bad, recordCollection,
          storedCollection, servedCollection, activation, activatedBy>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ caller \in Callers
  /\ mark \in [Objects -> CallerValues \cup {"absent"}]
  /\ creator \in [Objects -> Callers \cup {"none"}]
  /\ restored \subseteq (Objects \X Callers)
  /\ bad \in BOOLEAN
  /\ recordCollection \in Collections
  /\ storedCollection \in Collections \cup {"missing", "unreadable"}
  /\ servedCollection \in Collections \cup {"none"}
  /\ activation \in Activations
  /\ activatedBy \in Callers \cup {"none"}

\* Nothing has run yet: no mark exists, no object has a creator, no
\* relationship is restored, no activation happened, and the version record,
\* stored version and served collection may be any of their shapes.
Init ==
  /\ caller \in Callers
  /\ mark = [o \in Objects |-> "absent"]
  /\ creator = [o \in Objects |-> "none"]
  /\ restored = {}
  /\ bad = FALSE
  /\ recordCollection \in Collections
  /\ storedCollection \in Collections \cup {"missing", "unreadable"}
  /\ servedCollection \in Collections \cup {"none"}
  /\ activation = "idle"
  /\ activatedBy = "none"

\* A later request runs as another caller, leaving every durable mark in
\* place: this is how the model reaches a second caller after a cut-off run.
SetCaller(c) ==
  /\ c \in Callers
  /\ c # caller
  /\ caller' = c
  /\ UNCHANGED <<mark, creator, restored, bad, recordCollection,
                 storedCollection, servedCollection, activation, activatedBy>>

\* The running import creates its document and writes its created mark with
\* its caller's identity value (`Restore::flush`). With `OverwriteMark` TRUE
\* (the old last-writer-wins bug) a second caller writes over the first
\* caller's mark while the first caller stays `creator["document"]`. With
\* `OverwriteMark` FALSE the mark is written once: only an absent mark is
\* written, and another caller's mark refuses the create, so no transition.
CreateDocument ==
  /\ mark["document"] # CallerValue(caller)
  /\ IF OverwriteMark
        THEN /\ mark' = [mark EXCEPT !["document"] = CallerValue(caller)]
             /\ creator' = [creator EXCEPT !["document"] =
                  IF creator["document"] = "none"
                     THEN caller
                     ELSE creator["document"]]
        ELSE /\ mark["document"] = "absent"
             /\ mark' = [mark EXCEPT !["document"] = CallerValue(caller)]
             /\ creator' = [creator EXCEPT !["document"] = caller]
  /\ UNCHANGED <<caller, restored, bad, recordCollection, storedCollection,
                 servedCollection, activation, activatedBy>>

\* The running import reaches a relationship for object `o` whose created mark
\* is not absent (`store_relationships`). With CheckCaller the exact caller
\* value must equal the current caller's value; without it (the old bug) any
\* present mark is enough. A refusal is represented by no transition, since
\* the code stops the import before writing the relationship. A restore on an
\* object first marked by another caller is the defect flag `bad`.
RestoreRelationship(o) ==
  /\ o \in Objects
  /\ mark[o] # "absent"
  /\ (~CheckCaller \/ mark[o] = CallerValue(caller))
  /\ <<o, caller>> \notin restored
  /\ restored' = restored \cup {<<o, caller>>}
  /\ bad' = (bad \/ (mark[o] # CallerValue(caller)) \/ (creator[o] # caller))
  /\ UNCHANGED <<caller, mark, creator, recordCollection, storedCollection,
                 servedCollection, activation, activatedBy>>

\* The running import activates the active version record (`activate_unserved`).
\* With CheckVersion it first reads the stored version under the version ID:
\* missing or undecodable bytes are corrupt, a different collection is a
\* mismatch, and only a match reaches the served check. Without CheckVersion
\* (the old bug) it trusts the record's collection and never reads the stored
\* version. When the collection is unserved and activation commits, the
\* collection mark is written with the activating caller's identity, and that
\* caller becomes its creator.
Activate ==
  /\ activation = "idle"
  /\ IF ~CheckVersion
        THEN \* The old code: trust the version record's collection.
             IF servedCollection = "none"
                THEN /\ activation' = "activated"
                     /\ activatedBy' = caller
                     /\ mark' = [mark EXCEPT !["collection"] = CallerValue(caller)]
                     /\ creator' = [creator EXCEPT !["collection"] = caller]
                ELSE IF servedCollection = recordCollection
                     THEN /\ activation' = "alreadyServed"
                          /\ UNCHANGED <<mark, creator, activatedBy>>
                     ELSE /\ activation' = "clash"
                          /\ UNCHANGED <<mark, creator, activatedBy>>
        ELSE \* The code: read the stored version and require the same collection.
             IF storedCollection \notin Collections
                THEN /\ activation' = "corrupt"
                     /\ UNCHANGED <<mark, creator, activatedBy>>
                ELSE IF storedCollection # recordCollection
                     THEN /\ activation' = "mismatch"
                          /\ UNCHANGED <<mark, creator, activatedBy>>
                     ELSE IF servedCollection = "none"
                          THEN /\ activation' = "activated"
                               /\ activatedBy' = caller
                               /\ mark' = [mark EXCEPT !["collection"] = CallerValue(caller)]
                               /\ creator' = [creator EXCEPT !["collection"] = caller]
                          ELSE IF servedCollection = recordCollection
                               THEN /\ activation' = "alreadyServed"
                                    /\ UNCHANGED <<mark, creator, activatedBy>>
                               ELSE /\ activation' = "clash"
                                    /\ UNCHANGED <<mark, creator, activatedBy>>
  /\ UNCHANGED <<caller, restored, bad, recordCollection, storedCollection,
                 servedCollection>>

\* One step: switch caller, create the document mark, restore a relationship,
\* or activate the collection version.
Next ==
  \/ (\E c \in Callers : SetCaller(c))
  \/ CreateDocument
  \/ (\E o \in Objects : RestoreRelationship(o))
  \/ Activate

\* The whole run: start in Init and take one Next step at a time.
Spec == Init /\ [][Next]_vars

\* No relationship was ever restored on an object whose created mark carried
\* another caller's identity.
INV_OwnCreatedOnly == ~bad

\* A collection is activated only through a stored version whose definition
\* names the collection the record names (and so is present and readable).
INV_ActivatedVersionMatches ==
  activation = "activated" => storedCollection = recordCollection

\* An activated collection's created mark carries the activating caller's
\* identity.
INV_CollectionMarkCaller ==
  activation = "activated" => mark["collection"] = CallerValue(activatedBy)

====
