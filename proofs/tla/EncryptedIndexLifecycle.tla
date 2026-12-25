---- MODULE EncryptedIndexLifecycle ----
\* A replicator drops a field's index and later adds it again. Another
\* field must stay searchable. A discarded drop must leave the old matches
\* intact, and a delayed record must not become part of the new index.
\* crates/database/db/src/collection/encrypted_index.rs: DB::rewrite_definition_in
\* uses collection/ops/mod.rs delete_prefix in the definition's transaction.
\* crates/engine/storage/src/keys/datastore/misc.rs: DatastoreSE::index_prefix
\* selects just the named field, not a longer name with the same beginning.
CONSTANT Fault  \* Each red run substitutes one incorrect rule.
VARIABLES phase, rows, staged  \* Definition lifecycle, public records, private sweep.
vars == <<phase, rows, staged>>  \* All the state that can change.
Target == {"old", "late"}  \* Two matches under the field being changed.
Others == {"nameLong", "otherCollection"}  \* Unrelated records.
Initial == Others \cup {"old"}  \* The delayed match has not arrived yet.

Init ==  \* One existing index has a match.
    /\ phase = "active"  \* Nobody has tried to delete it yet.
    /\ rows = Initial  \* All existing matches are visible.
    /\ staged = {}  \* There is no transaction yet.

Stage ==  \* Scan the prefix, staging just the matching keys for deletion.
    /\ phase \in {"active", "absent"}  \* Drop first, then recreate.
    /\ phase' = IF phase = "active" THEN "dropping" ELSE "adding"  \* Start the change.
    /\ staged' = IF Fault = "wide" THEN rows ELSE rows \cap Target  \* Only this field.
    /\ rows' = IF Fault = "early" THEN rows \ staged' ELSE rows  \* Wait for commit.

Discard ==  \* The caller can abandon a drop.
    /\ phase = "dropping"  \* It has not committed.
    /\ phase' = "active"  \* The old definition still stands.
    /\ staged' = {}  \* Forget the private deletions.
    /\ UNCHANGED rows  \* No public row changed.

Receive ==  \* A delayed record can arrive before the addition commits.
    /\ phase \in {"absent", "adding"}  \* The definition is absent.
    /\ "late" \notin rows  \* Deliver the record once.
    /\ rows' = rows \cup {"late"}  \* Store it under the reused field name.
    /\ UNCHANGED <<phase, staged>>  \* A prior scan did not see this arrival.

Finish ==  \* Validate the scan and publish the change or roll it back.
    /\ phase \in {"dropping", "adding"}  \* There is a pending change.
    /\ IF (rows \cap Target) \ staged # {} /\ Fault # "unchecked"  \* A new key appeared.
          THEN /\ phase' = "absent"  \* Only the add can race the delivery here.
               /\ UNCHANGED rows  \* Conflict: the next attempt scans again.
          ELSE /\ phase' = IF phase = "dropping" THEN "absent" ELSE "fresh"  \* Publish.
               /\ rows' = IF Fault = phase THEN rows ELSE rows \ staged  \* Apply the sweep.
    /\ staged' = {}  \* No outstanding transaction remains.

Next == Stage \/ Discard \/ Receive \/ Finish  \* Any currently possible step.
Spec == Init /\ [][Next]_vars  \* Also allow the system to rest.

\* A drop that has not committed cannot take away the previous matches.
INV_Rollback == phase = "active" => rows = Initial
\* Once dropped, no old record is still visible, even before recreation.
INV_Dropped == phase = "absent" => "old" \notin rows
\* A new definition cannot inherit any previous match, even a late one.
INV_Fresh == phase = "fresh" => rows \cap Target = {}
\* Both the other field and the other collection always keep their records.
INV_Others == Others \subseteq rows
====
