---- MODULE DaglessDocument ----
\* The story, in plain words.
\*
\* A collection is declared `@dagless`: it keeps only each document's current
\* value. There are no commit blocks, no heads and no journals. The node still
\* needs a few facts about a document:
\*   - its DocID comes from one hash over its content, so the same content
\*     always derives the same DocID;
\*   - a short node-local ID maps to that DocID, and the DocID maps back to a
\*     short ID;
\*   - a version key says which schema version the document belongs to;
\*   - one last-write-wins field is stored as (value, priority);
\*   - one counter is stored beside the field;
\*   - when the field has an index, one entry holds the field's current value.
\*
\* Several transactions act at once under optimistic snapshot validation. A
\* transaction takes a snapshot, reads the keys its decision rests on, then
\* commits atomically only if every read it validated is unchanged. Otherwise
\* it aborts and may run again, up to a bounded number of attempts. The
\* transactions are:
\*   - Create: reads the DocID map entry (validated), refuses when the identity
\*     exists, then writes the short ID to DocID map, the reverse DocID map,
\*     the version key, the field at priority 1, the counter at 0 and the
\*     index entry, all under a fresh short ID.
\*   - Update(v): resolves the DocID through the map (validated), reads the
\*     version key (validated), reads the field's priority from the stored
\*     value (not validated) and writes (v, priority + 1). The code reads the
\*     highest priority of all the document's fields; here there is one. When the field has
\*     an index, it also reads the old value (validated) and moves the index
\*     entry from that value to the new one.
\*   - Increment: resolves the DocID and version the same way, then merges +1
\*     into the current counter blindly, with no validation of the counter.
\*   - Delete: resolves the DocID and version the same way, then removes the
\*     value, the version, the DocID map and the index entry. No tombstone is
\*     left, so the same content can be created again under a fresh short ID.
\*
\* The stored field keeps the higher priority, and on a tie the larger value:
\* that is the real LWW rule. An update therefore wins over every write its
\* transaction saw. Two updates of a field without an index may overlap: both
\* commit, neither ran after the other, and either may be the one that stays.
\* This is what an update of any other collection does, whose priority comes
\* from its heads.
\*
\* What must never happen:
\*   1. an update that began after another write had committed loses to it,
\*      INV_LastWriterWins;
\*   2. a live document's counter differs from the increments committed since
\*      it was created, INV_NoLostIncrement;
\*   3. a value, counter, version or index entry exists for a short ID whose
\*      DocID map entry is gone, INV_NoGhost;
\*   4. the index of an indexed field holds anything but exactly one entry for
\*      a live document's current value, and none otherwise, INV_IndexMatches;
\*   5. one DocID has more than one live document, INV_AtMostOne;
\*   6. a mapped document lacks its value, counter or version,
\*      INV_LiveComplete;
\*   7. a mapped short ID has no stored value, INV_MapNeedsValue.
\*
\* Each guard can be switched off by one RED configuration:
\*   - ReadPriority: the update writes above the priority it read;
\*   - ValidateOldValue: the update of an indexed field validates the old value
\*     it read;
\*   - ValidateVersion: updates validate the map and version reads so a
\*     deleted document is not revived;
\*   - ValidateCreate: create validates the DocID map read;
\*   - RemoveMaps: delete removes the DocID map with the value;
\*   - MoveIndex: update removes the old index entry using the value it
\*     validated.
\*
\* The model uses 0 and -1 as absent markers rather than a string, because TLC
\* rejects comparing a number with a string.
\*
\* Rust owners: crates/database/db/src/write/dagless.rs load_update_heads,
\* identify, changed; crates/database/db/src/collection/index.rs
\* delete_with_indexes_checked; crates/database/db/src/collection/crud.rs
\* read_stored_hint; crates/database/db/src/collection/value.rs
\* merge_local_document_value; crates/database/db/src/docid/map.rs
\* set_canonical_doc_id, delete_doc_id_mappings;
\* crates/database/db/src/write/autocommit/helpers.rs register_created_doc.
EXTENDS Naturals, FiniteSets

\* Indexed: the field has an index. Not a guard: both cases are correct.
\* ReadPriority: the update writes one above the priority it read, not at 1.
\* ValidateOldValue: an update of an indexed field validates the value it read.
\* ValidateVersion: updates validate the map and version reads so a deleted
\* document stays deleted.
\* ValidateCreate: create validates the DocID map read so one identity has one
\* live document.
\* RemoveMaps: delete removes the DocID map together with the value.
\* MoveIndex: update removes the old index entry using the validated value.
\* NumTxns: how many transactions run concurrently.
\* MaxAttempts: how many attempts one transaction may make, retries included.
CONSTANTS Indexed, ReadPriority, ValidateOldValue, ValidateVersion,
          ValidateCreate, RemoveMaps, MoveIndex, NumTxns, MaxAttempts

\* Every guard is a boolean, and the two bounds stay in a small finite range.
ASSUME /\ Indexed \in BOOLEAN
       /\ ReadPriority \in BOOLEAN
       /\ ValidateOldValue \in BOOLEAN
       /\ ValidateVersion \in BOOLEAN
       /\ ValidateCreate \in BOOLEAN
       /\ RemoveMaps \in BOOLEAN
       /\ MoveIndex \in BOOLEAN
       /\ NumTxns \in 1..3
       /\ MaxAttempts \in 1..3

\* The transaction slots and the short IDs a create may allocate.
\* A normal set (not an interval) so membership can be tested beside the
\* string absent marker.
Txns == {t \in 1..NumTxns : TRUE}
\* Short IDs are 1..NumTxns; txn slot t creates under short ID t when fresh.
ShortIds == {s \in 1..NumTxns : TRUE}
\* The transaction kinds.
Ops == {"create", "update", "increment", "delete"}
\* The values the LWW field may hold.
Values == {1, 2, 3}
\* The value a create writes at priority 1.
CreateValue == 1
\* Priorities start at 1 and each committed update raises one by one.
Priorities == {p \in 1..(NumTxns + 1) : TRUE}
\* Counters start at 0 and each increment adds 1.
Counts == {c \in 0..NumTxns : TRUE}
\* Numeric absent markers: a stored field is absent at priority 0, a counter
\* and an expectation are absent at -1, and a short ID or history value is
\* absent at 0.
AbsentField == <<0, 0>>
None == 0 - 1
NoShort == 0
NoValue == 0

\* mapped:  short IDs whose DocShortIDToDocIDKey maps to the one DocID.
\* ref:     the short ID in DocIDToDocRefKey for the one DocID, None when absent.
\* ver:     short IDs whose version key is present.
\* field:   each short ID's stored LWW field, AbsentField when absent, or
\*          (value, priority) when present.
\* count:   each short ID's stored counter, None when absent.
\* idx:     each short ID's set of index entries, empty without an index.
\* lastVal: history: the value the field must hold per short ID: the create's
\*          or the last update's that saw every write before it, and what the
\*          merge kept when two updates overlapped. None when no live document.
\* expectedCount: history: the increments committed since the live document
\*          was created, None when no live document.
\* hasDeleted: history: some delete of this identity has committed.
\* recreated:  history: a create committed after a delete of this identity.
VARIABLES mapped, ref, ver, field, count, idx, lastVal, expectedCount,
          hasDeleted, recreated

\* pc:       each transaction's phase: idle, active, retry, done or failed.
\* op:       each transaction's chosen kind, "none" before it starts.
\* arg:      each update's chosen value, 0 for the other kinds.
\* tries:    how many attempts the transaction has started.
\* snapRef:  the map read taken at the start of its current attempt.
\* snapShort: the short ID resolved at the start of its current attempt.
\* snapVer:  whether the version key was present when it read it.
\* snapField: the stored field read at the start of its current attempt.
VARIABLES pc, op, arg, tries, snapRef, snapShort, snapVer, snapField

\* Every variable, for stuttering steps.
vars == <<mapped, ref, ver, field, count, idx, lastVal, expectedCount,
          hasDeleted, recreated, pc, op, arg, tries, snapRef, snapShort,
          snapVer, snapField>>

\* Nothing exists yet, no transaction has started and no delete has committed.
Init ==
    \* No short ID maps to the identity.
    /\ mapped = {}
    \* The DocID has no reverse mapping.
    /\ ref = NoShort
    \* No version key exists.
    /\ ver = {}
    \* No short ID holds a field.
    /\ field = [s \in ShortIds |-> AbsentField]
    \* No short ID holds a counter.
    /\ count = [s \in ShortIds |-> None]
    \* No short ID holds an index entry.
    /\ idx = [s \in ShortIds |-> {}]
    \* No short ID has a last-writer history value.
    /\ lastVal = [s \in ShortIds |-> NoValue]
    \* No short ID has an increment history value.
    /\ expectedCount = [s \in ShortIds |-> None]
    \* No delete has committed for this identity.
    /\ hasDeleted = FALSE
    \* The identity has not been recreated.
    /\ recreated = FALSE
    \* Every transaction is idle.
    /\ pc = [t \in Txns |-> "idle"]
    \* No transaction has chosen an operation.
    /\ op = [t \in Txns |-> "none"]
    \* No transaction has an update value.
    /\ arg = [t \in Txns |-> 0]
    \* No transaction has made an attempt.
    /\ tries = [t \in Txns |-> 0]
    \* No transaction has a map snapshot.
    /\ snapRef = [t \in Txns |-> NoShort]
    \* No transaction has a short ID snapshot.
    /\ snapShort = [t \in Txns |-> NoShort]
    \* No transaction has a version snapshot.
    /\ snapVer = [t \in Txns |-> FALSE]
    \* No transaction has a field snapshot.
    /\ snapField = [t \in Txns |-> AbsentField]

\* The stored field at a short ID, safe to call with None.
FieldAt(s) == IF s = NoShort THEN AbsentField ELSE field[s]
\* The stored counter at a short ID, safe to call with None.
CountAt(s) == IF s = NoShort THEN None ELSE count[s]
\* Whether a stored field is present (not the absent marker).
HasField(f) == f # AbsentField
\* Whether a stored counter is present.
HasCount(c) == c # None
\* The document is live at the snapshot: mapped, versioned, with field and counter.
DocLive ==
    /\ ref # NoShort
    /\ ref \in mapped
    /\ ref \in ver
    /\ HasField(FieldAt(ref))
    /\ HasCount(CountAt(ref))
\* An operation can start only when its initial read finds what it needs.
CanStart(o) ==
    \* Create needs the identity absent, so the create is refused when it exists.
    IF o = "create" THEN ref = NoShort
    \* Update, increment and delete need a live document.
    ELSE IF o \in {"update", "increment", "delete"} THEN DocLive
    \* No other operation kind exists.
    ELSE FALSE

\* Record the reads of the current attempt from the present committed state.
TakeSnapshot(t, o) ==
    \* Remember the DocID map entry it read.
    /\ snapRef' = [snapRef EXCEPT ![t] = ref]
    \* Create reads no short ID yet; the others resolve the ref short ID.
    /\ snapShort' = [snapShort EXCEPT ![t] = IF o = "create" THEN NoShort ELSE ref]
    \* Remember whether the version key was present.
    /\ snapVer' = [snapVer EXCEPT ![t] = IF ref = NoShort THEN FALSE ELSE ref \in ver]
    \* Remember the stored field it read, which holds the old value and priority.
    /\ snapField' = [snapField EXCEPT ![t] = FieldAt(ref)]

\* Start a transaction from idle: pick its kind and value, take its snapshot.
Start(t, o, v) ==
    \* Only an idle transaction starts.
    /\ pc[t] = "idle"
    \* Its first read must find the document it needs.
    /\ CanStart(o)
    \* Only an update carries a value; the other kinds carry zero.
    /\ \/ o = "update" /\ v \in Values
       \/ o # "update" /\ v = 0
    \* Save the reads this attempt validates and decides on.
    /\ TakeSnapshot(t, o)
    \* Remember the chosen kind for a later retry.
    /\ op' = [op EXCEPT ![t] = o]
    \* Remember the update value for a later retry.
    /\ arg' = [arg EXCEPT ![t] = v]
    \* This is attempt number one.
    /\ tries' = [tries EXCEPT ![t] = 1]
    \* The transaction now holds an active attempt.
    /\ pc' = [pc EXCEPT ![t] = "active"]
    \* The committed document and map did not change at start.
    /\ UNCHANGED <<mapped, ref, ver, field, count, idx, lastVal, expectedCount,
                   hasDeleted, recreated>>

\* The map or version read no longer matches the snapshot.
MapVersionConflict(t) ==
    \* The DocID reverse map points somewhere else now.
    \/ ref # snapRef[t]
    \* The resolved short ID no longer has a DocID map entry.
    \/ ~(snapShort[t] \in mapped)
    \* The version key appeared, disappeared or changed presence.
    \/ ((snapShort[t] \in ver) # snapVer[t])
\* The stored field used for index cleanup changed since it was read.
FieldConflict(t) ==
    \* A missing field means some other transaction removed or changed it.
    IF FieldAt(snapShort[t]) = AbsentField THEN TRUE
    \* Otherwise the whole stored field must equal what was read.
    ELSE FieldAt(snapShort[t]) # snapField[t]
\* Whether this transaction's validated reads changed since its snapshot.
Conflict(t) ==
    \* A create validates the DocID map read only when ValidateCreate is on.
    IF op[t] = "create" THEN
        IF ValidateCreate THEN ref # snapRef[t] ELSE FALSE
    \* An update validates map and version under ValidateVersion, and the old
    \* value of an indexed field under ValidateOldValue. It never validates a
    \* field without an index.
    ELSE IF op[t] = "update" THEN
        (IF ValidateVersion THEN MapVersionConflict(t) ELSE FALSE)
        \/ (IF Indexed /\ ValidateOldValue THEN FieldConflict(t) ELSE FALSE)
    \* An increment validates map and version only; its counter merge is blind.
    ELSE IF op[t] = "increment" THEN
        IF ValidateVersion THEN MapVersionConflict(t) ELSE FALSE
    \* A delete validates map and version under ValidateVersion, and always
    \* validates the field value it read to remove the old index entry.
    ELSE
        (IF ValidateVersion THEN MapVersionConflict(t) ELSE FALSE)
        \/ FieldConflict(t)

\* Clear only the snapshot of the failed attempt.
ClearSnapshots(t) ==
    \* Forget the map read.
    /\ snapRef' = [snapRef EXCEPT ![t] = NoShort]
    \* Forget the short ID read.
    /\ snapShort' = [snapShort EXCEPT ![t] = NoShort]
    \* Forget the version read.
    /\ snapVer' = [snapVer EXCEPT ![t] = FALSE]
    \* Forget the field read.
    /\ snapField' = [snapField EXCEPT ![t] = AbsentField]
\* A finished transaction keeps no operation, attempt or snapshot state.
FinishTxn(t) ==
    \* Clear the snapshot.
    /\ ClearSnapshots(t)
    \* Forget the operation.
    /\ op' = [op EXCEPT ![t] = "none"]
    \* Forget the update value.
    /\ arg' = [arg EXCEPT ![t] = 0]
    \* Forget the attempt count.
    /\ tries' = [tries EXCEPT ![t] = 0]

\* Begin another attempt of the same transaction after a conflict.
RetryBegin(t) ==
    \* Only a transaction that aborted and may retry begins again.
    /\ pc[t] = "retry"
    \* Retries stay within MaxAttempts attempts in total.
    /\ tries[t] < MaxAttempts
    \* The fresh read either finds what the transaction needs and starts an
    \* attempt, or finds it gone and refuses the transaction.
    /\ \/ /\ CanStart(op[t])
          \* Take a new snapshot for the new attempt.
          /\ TakeSnapshot(t, op[t])
          \* Count this new attempt.
          /\ tries' = [tries EXCEPT ![t] = tries[t] + 1]
          \* The transaction is active again.
          /\ pc' = [pc EXCEPT ![t] = "active"]
          \* The chosen operation and value stay the same on a retry.
          /\ UNCHANGED <<op, arg, mapped, ref, ver, field, count, idx, lastVal,
                         expectedCount, hasDeleted, recreated>>
       \/ /\ ~CanStart(op[t])
          \* The re-run finds nothing to act on, so the transaction fails.
          /\ pc' = [pc EXCEPT ![t] = "failed"]
          \* A failed transaction holds no attempt state.
          /\ FinishTxn(t)
          \* The committed document is unchanged by the refusal.
          /\ UNCHANGED <<mapped, ref, ver, field, count, idx, lastVal,
                         expectedCount, hasDeleted, recreated>>

\* Abort an active attempt whose validated read changed.
Abort(t) ==
    \* Only an active transaction can abort.
    /\ pc[t] = "active"
    \* It aborts only when one of its validated reads changed.
    /\ Conflict(t)
    \* The transaction aborts and may retry while attempts remain.
    /\ \/ /\ tries[t] < MaxAttempts
          \* It waits in retry with the same operation and value.
          /\ pc' = [pc EXCEPT ![t] = "retry"]
          \* Its old snapshot is gone.
          /\ ClearSnapshots(t)
          \* The committed document is unchanged by an abort.
          /\ UNCHANGED <<op, arg, tries, mapped, ref, ver, field, count, idx,
                         lastVal, expectedCount, hasDeleted, recreated>>
       \/ /\ tries[t] >= MaxAttempts
          \* The retry bound is reached, so the transaction gives up.
          /\ pc' = [pc EXCEPT ![t] = "failed"]
          \* A failed transaction holds no transaction state.
          /\ FinishTxn(t)
          \* The committed document is unchanged by a failure.
          /\ UNCHANGED <<mapped, ref, ver, field, count, idx, lastVal,
                         expectedCount, hasDeleted, recreated>>

\* Commit a create that validated the DocID map read when required.
CommitCreate(t) ==
    \* Only an active create can commit here.
    /\ pc[t] = "active"
    \* It must not conflict on its validated read.
    /\ op[t] = "create"
    \* A validated create conflicts when the identity appeared since its read.
    /\ ~Conflict(t)
    \* The fresh short ID is the transaction slot t.
    /\ mapped' = mapped \cup {t}
    \* The reverse DocID map points at this fresh short ID.
    /\ ref' = t
    \* The version key is written for the fresh short ID.
    /\ ver' = ver \cup {t}
    \* The field is written at create value and priority 1.
    /\ field' = [field EXCEPT ![t] = <<CreateValue, 1>>]
    \* The counter starts at zero.
    /\ count' = [count EXCEPT ![t] = 0]
    \* The index entry, if the field has an index, holds the initial value.
    /\ idx' = [idx EXCEPT ![t] = IF Indexed THEN {CreateValue} ELSE {}]
    \* The last-writer history for the new document is its create value.
    /\ lastVal' = [lastVal EXCEPT ![t] = CreateValue]
    \* The increment history restarts at zero.
    /\ expectedCount' = [expectedCount EXCEPT ![t] = 0]
    \* A create after a committed delete is a recreation of the identity.
    /\ recreated' = (recreated \/ hasDeleted)
    \* The delete history stays TRUE once set.
    /\ UNCHANGED <<hasDeleted>>
    \* The transaction is finished.
    /\ pc' = [pc EXCEPT ![t] = "done"]
    \* The finished transaction keeps no attempt state.
    /\ FinishTxn(t)

\* Commit an update whose validated reads are unchanged.
CommitUpdate(t) ==
    \* The short ID resolved at the snapshot.
    LET s == snapShort[t]
        \* The currently stored field for that short ID.
        cur == field[s]
        \* The candidate write is the new value at one priority above the read.
        \* The bug writes at 1, the priority of a create.
        cand == <<arg[t], IF ReadPriority THEN snapField[t][2] + 1 ELSE 1>>
        \* LWW keeps the higher priority, and on a tie the larger value.
        merged == IF cur = AbsentField THEN cand
                  ELSE IF cand[2] > cur[2] THEN cand
                  ELSE IF cand[2] = cur[2] /\ cand[1] > cur[1] THEN cand
                  ELSE cur
        \* The old value it read, used to remove the old index entry.
        oldVal == snapField[t][1]
        \* The stored field's winning value, which the index must hold.
        newVal == merged[1]
    IN /\ pc[t] = "active"
       \* Only an active update reaches this commit.
       /\ op[t] = "update"
       \* A validated update conflicts when a read it validated changed.
       /\ ~Conflict(t)
       \* Store the LWW winner.
       /\ field' = [field EXCEPT ![s] = merged]
       \* Move the index entry under MoveIndex; the bug leaves the old entry.
       \* Without an index there is no entry to move.
       /\ idx' = [idx EXCEPT ![s] =
            IF ~Indexed THEN {}
            ELSE (IF MoveIndex THEN idx[s] \ {oldVal} ELSE idx[s])
                 \cup {newVal}]
       \* No write landed since this update read the field: its value must
       \* stay. Otherwise the two overlapped and either one may stay.
       /\ lastVal' = [lastVal EXCEPT ![s] =
            IF cur = snapField[t] THEN arg[t] ELSE newVal]
       \* The transaction is done.
       /\ pc' = [pc EXCEPT ![t] = "done"]
       \* The finished transaction keeps no attempt state.
       /\ FinishTxn(t)
       \* Map, version, counter, history flags stay as they are.
       /\ UNCHANGED <<mapped, ref, ver, count, expectedCount, hasDeleted,
                      recreated>>

\* Commit an increment that merges +1 blindly into the current counter.
CommitIncrement(t) ==
    \* The short ID resolved at the snapshot.
    LET s == snapShort[t]
        \* The counter now stored for that short ID.
        curCount == count[s]
        \* The increment history value now recorded.
        curExpected == expectedCount[s]
    IN /\ pc[t] = "active"
       \* Only an active increment reaches this commit.
       /\ op[t] = "increment"
       \* The increment validates map and version but never the counter.
       /\ ~Conflict(t)
       \* Merge +1 into the current counter, creating a value if it is absent.
       /\ count' = [count EXCEPT ![s] =
            IF curCount = None THEN 1 ELSE curCount + 1]
       \* Record one more committed increment for the history oracle.
       /\ expectedCount' = [expectedCount EXCEPT ![s] =
            IF curExpected = None THEN 1 ELSE curExpected + 1]
       \* The transaction is done.
       /\ pc' = [pc EXCEPT ![t] = "done"]
       \* The finished transaction keeps no attempt state.
       /\ FinishTxn(t)
       \* Map, version, field, index, history flags stay as they are.
       /\ UNCHANGED <<mapped, ref, ver, field, idx, lastVal, hasDeleted,
                      recreated>>

\* Commit a delete that removes the value, version, map and index entry.
CommitDelete(t) ==
    \* The short ID resolved at the snapshot.
    LET s == snapShort[t]
        \* The old field value read by the delete, used to remove its index entry.
        oldVal == snapField[t][1]
    IN /\ pc[t] = "active"
       \* Only an active delete reaches this commit.
       /\ op[t] = "delete"
       \* A validated delete conflicts when a read it validated changed.
       /\ ~Conflict(t)
       \* Remove the document value.
       /\ field' = [field EXCEPT ![s] = AbsentField]
       \* Remove the counter with the value.
       /\ count' = [count EXCEPT ![s] = None]
       \* Remove the version key so a delete leaves no tombstone.
       /\ ver' = ver \ {s}
       \* Remove the index entry for the old value.
       /\ idx' = [idx EXCEPT ![s] = idx[s] \ {oldVal}]
       \* Remove the DocID map entry only when RemoveMaps is on.
       /\ mapped' = IF RemoveMaps THEN mapped \ {s} ELSE mapped
       \* Clear the reverse DocID map when the map entry is removed.
       /\ ref' = IF RemoveMaps /\ ref = s THEN NoShort ELSE ref
       \* Forget the last-writer history for the deleted document.
       /\ lastVal' = [lastVal EXCEPT ![s] = NoValue]
       \* Forget the increment history for the deleted document.
       /\ expectedCount' = [expectedCount EXCEPT ![s] = None]
       \* Record that this identity was deleted, for the recreation probe.
       /\ hasDeleted' = TRUE
       \* The transaction is done.
       /\ pc' = [pc EXCEPT ![t] = "done"]
       \* The finished transaction keeps no attempt state.
       /\ FinishTxn(t)
       \* The recreate history flag stays as it is on a delete.
       /\ UNCHANGED <<recreated>>

\* Any enabled step of any transaction, in any order.
Next ==
    \* A transaction starts from idle.
    \/ \E t \in Txns, o \in Ops, v \in Values \cup {0} : Start(t, o, v)
    \* A retry begins, an attempt aborts, or one operation commits.
    \/ \E t \in Txns :
         RetryBegin(t) \/ Abort(t) \/ CommitCreate(t) \/ CommitUpdate(t)
         \/ CommitIncrement(t) \/ CommitDelete(t)

\* Every behaviour starts at Init and takes any step, or stutters.
Spec == Init /\ [][Next]_vars

\* Promise: every variable always holds a value of its intended kind.
TypeOK ==
    \* Mapped short IDs come from the ones a create may take.
    /\ mapped \subseteq ShortIds
    \* The DocID points at a short ID or at nothing.
    /\ IF ref = NoShort THEN TRUE ELSE ref \in ShortIds
    \* Version keys exist only for short IDs.
    /\ ver \subseteq ShortIds
    \* A stored field is a value and a priority.
    /\ \A s \in ShortIds :
         IF HasField(field[s]) THEN field[s] \in Values \X Priorities ELSE TRUE
    \* A stored counter counts no more increments than there are transactions.
    /\ \A s \in ShortIds :
         count[s] \in Counts \cup {None}
    \* The index holds field values.
    /\ idx \in [ShortIds -> SUBSET Values]
    \* The expected field value is a value or nothing.
    /\ \A s \in ShortIds :
         IF lastVal[s] = NoValue THEN TRUE ELSE lastVal[s] \in Values
    \* The expected counter is a count or nothing.
    /\ \A s \in ShortIds :
         expectedCount[s] \in Counts \cup {None}
    \* The two history flags are yes or no.
    /\ hasDeleted \in BOOLEAN
    /\ recreated \in BOOLEAN
    \* A transaction is in one of its five phases.
    /\ pc \in [Txns -> {"idle", "active", "retry", "done", "failed"}]
    \* It has chosen one of the four operations, or none yet.
    /\ op \in [Txns -> Ops \cup {"none"}]
    \* An update's value, or 0 for the others.
    /\ arg \in [Txns -> 0..3]
    \* It never starts more attempts than allowed.
    /\ tries \in [Txns -> 0..MaxAttempts]
    \* What an attempt read from the map is a short ID or nothing.
    /\ \A t \in Txns :
         IF snapRef[t] = NoShort THEN TRUE ELSE snapRef[t] \in ShortIds
    /\ \A t \in Txns :
         IF snapShort[t] = NoShort THEN TRUE ELSE snapShort[t] \in ShortIds
    \* It read a version key or found none.
    /\ snapVer \in [Txns -> BOOLEAN]
    \* The field it read is a value and a priority, or nothing.
    /\ \A t \in Txns :
         IF HasField(snapField[t]) THEN snapField[t] \in Values \X Priorities
         ELSE TRUE

\* Promise: at most one live document exists for the one DocID.
INV_AtMostOne == Cardinality(mapped) <= 1

\* Promise: an update that began after every other write had committed is the
\* one the field holds.
INV_LastWriterWins ==
    \A s \in ShortIds :
        s \in mapped =>
            (field[s][1] = lastVal[s])

\* Promise: a live document's counter equals the increments committed since
\* the live document was created.
INV_NoLostIncrement ==
    \A s \in ShortIds :
        s \in mapped =>
            (count[s] = expectedCount[s])

\* Promise: no value, counter, version or index entry exists for a short ID
\* whose DocID map entry is gone.
INV_NoGhost ==
    \A s \in ShortIds :
        s \notin mapped =>
            /\ field[s] = AbsentField
            /\ count[s] = None
            /\ s \notin ver
            /\ idx[s] = {}

\* Promise: the index holds exactly one entry for a live document, for its
\* current field value, and none otherwise or without an index.
INV_IndexMatches ==
    \A s \in ShortIds :
        \* An indexed live document has its one entry.
        IF Indexed /\ s \in mapped
        THEN idx[s] = {field[s][1]}
        ELSE idx[s] = {}

\* Promise: every mapped document has its value, counter and version present.
INV_LiveComplete ==
    \A s \in ShortIds :
        s \in mapped =>
            /\ HasField(field[s])
            /\ HasCount(count[s])
            /\ s \in ver

\* Promise: every mapped short ID has a stored value, so a delete never leaves
\* the DocID map entry behind with no value.
INV_MapNeedsValue ==
    \A s \in ShortIds :
        s \in mapped => HasField(field[s])

\* Probe: this deliberately false claim fails once a deleted identity is
\* created again; it shows the recreation path is reachable.
INV_NoRecreate == ~recreated
====
