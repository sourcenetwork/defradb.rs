---------------------------- MODULE IndexFormatGuard ----------------------------
\* Older and unstamped stores rebuild their secondary indexes into the tagged
\* keyspace. The old keys remain untouched because they can overlap other data.
\* Only after every rebuild succeeds may the current format be stamped and the
\* node open. A failed rebuild keeps the old stamp, so the next open retries.
\* Deferred position records may still name old keys, including after the
\* rebuild when a document is absent. Replace and drain may remove such a
\* record, but delete its referenced key only when it has the current index
\* prefix. A crash or rebuild failure leaves the stamp old and retry safe.
\* Each attempt uses a fresh reindex token. A pre-upgrade walk cursor is
\* never resumed, and a retry starts rebuilding each collection again.
\* Format 8 rebuilds ordered JSON indexes in formats 5, 6 and 7: backfill
\* could have mixed native scalar keys with JSON leaf keys. Format 5 also
\* lacked empty-array entries. Format 9 names a Blob by its identity in an
\* index: formats 5 to 8 kept the text it was stored as, so a lookup by identity
\* would miss every document written before. A model collection represents one index;
\* vector indexes are not ordered JSON indexes. Collections ranges over
\* indexes that can rebuild immediately. Independent mode debt and failed
\* unique indexes deferred to settlement are outside this plan; the native regression
\* format_upgrade_leaves_a_failed_unique_json_index_to_settlement covers
\* failed debt with and without a sibling. Future formats refuse writes.
\*
\* Rust: crates/database/db/src/definition/migration/format.rs
\* DB::check_index_format, DB::migrate_index_format, DB::rebuild_every_index,
\* DB::rebuild_indexes_owed, DB::stamp_index_format; crates/database/db/src/database/mod.rs DB::finish_open;
\* crates/database/db/src/index/deferred/drain.rs move_entries;
\* crates/database/db/src/index/manager/deferred.rs IndexManager::replace.
EXTENDS FiniteSets
CONSTANTS Collections, Rebuild, StampLast, RefuseFuture, RetainLegacy, GuardRecordedKeys, FreshToken
\* JsonCollections: the collections with a JSON index. RebuildJson: the guard
\* that a previous-format store rebuilds them (FALSE plants the bug).
CONSTANTS JsonCollections, RebuildJson
\* BlobCollections and RebuildBlob: the same for the collections with an index
\* on a Blob field.
CONSTANTS BlobCollections, RebuildBlob
ASSUME /\ Rebuild \in BOOLEAN /\ StampLast \in BOOLEAN /\ RefuseFuture \in BOOLEAN /\ RetainLegacy \in BOOLEAN /\ GuardRecordedKeys \in BOOLEAN /\ FreshToken \in BOOLEAN
\* The JSON collections are some of the collections, and the guard is on or off.
ASSUME /\ JsonCollections \subseteq Collections /\ RebuildJson \in BOOLEAN
\* So are the Blob collections, with a guard of their own.
ASSUME /\ BlobCollections \subseteq Collections /\ RebuildBlob \in BOOLEAN
VARIABLES stamp, initialStamp, rebuilt, phase, legacyIntact, wrote, oldRecords, staleProgress, attemptDone
vars == <<stamp, initialStamp, rebuilt, phase, legacyIntact, wrote, oldRecords, staleProgress, attemptDone>>
JsonFormats == {"Format5", "Format6", "Format7"}  \* Only ordered JSON keys are stale.
BlobFormats == JsonFormats \cup {"Format8"}  \* Blob keys are stale in one format more.
Stamps == {"Old", "None", "Current", "Future"} \cup BlobFormats
TypeOK == /\ stamp \in Stamps
          /\ initialStamp \in Stamps
          /\ rebuilt \subseteq Collections
          /\ phase \in {"Check", "Rebuild", "Open", "Failed", "Refused"}
          /\ legacyIntact \in BOOLEAN /\ wrote \in BOOLEAN
          /\ oldRecords \subseteq Collections /\ staleProgress \subseteq Collections
          /\ attemptDone \subseteq Collections
\* The collections whose entries already match the current format when an
\* attempt starts: none in an old or unstamped store, all but the JSON and the
\* Blob ones in formats 5 to 7, all but the Blob ones in format 8.
AlreadyCurrent == IF initialStamp \in JsonFormats THEN Collections \ (JsonCollections \cup BlobCollections)
                  ELSE IF initialStamp \in BlobFormats THEN Collections \ BlobCollections
                  ELSE {}
\* What each guard adds to the plan; a guard that is off adds nothing.
JsonPlan == IF RebuildJson /\ initialStamp \in JsonFormats THEN JsonCollections ELSE {}
BlobPlan == IF RebuildBlob THEN BlobCollections ELSE {}
\* The collections the code plans to rebuild: only the stale ones in formats 5
\* to 8, all in an older store.
Plan == IF initialStamp \in BlobFormats THEN JsonPlan \cup BlobPlan ELSE Collections
Init == /\ initialStamp \in Stamps
        /\ stamp = initialStamp
        /\ rebuilt = IF stamp = "Current" THEN Collections ELSE {}
        /\ phase = "Check" /\ legacyIntact = TRUE /\ wrote = FALSE
        /\ oldRecords \in SUBSET Collections
        /\ staleProgress \in SUBSET Collections
        /\ attemptDone = IF stamp = "Current" THEN Collections ELSE {}
Check == /\ phase = "Check"
         /\ IF stamp = "Future" /\ RefuseFuture
               THEN /\ phase' = "Refused" /\ rebuilt' = rebuilt
               ELSE IF stamp = "Current" \/ stamp = "Future"
                    THEN /\ phase' = "Open" /\ rebuilt' = rebuilt
                    ELSE /\ phase' = "Rebuild"
                         \* the current collections count as done; a stale cursor may claim more
                         /\ rebuilt' = AlreadyCurrent \cup (IF FreshToken THEN {} ELSE staleProgress)
         \* a new attempt has done only what was already current
         /\ attemptDone' = IF phase' = "Rebuild" THEN AlreadyCurrent ELSE attemptDone
         /\ UNCHANGED <<stamp, initialStamp, legacyIntact, wrote, oldRecords, staleProgress>>
\* The code rebuilds one planned collection it has not rebuilt yet.
RebuildOne == /\ phase = "Rebuild" /\ Rebuild /\ Plan \ rebuilt # {}
              /\ \E c \in Plan \ rebuilt: /\ rebuilt' = rebuilt \cup {c}
                                                /\ attemptDone' = attemptDone \cup {c}
              /\ wrote' = TRUE /\ legacyIntact' = (legacyIntact /\ RetainLegacy)
              /\ UNCHANGED <<stamp, initialStamp, phase, oldRecords, staleProgress>>
\* The code stamps once its plan is rebuilt (or early, in the RED stamp bug).
Finish == /\ phase = "Rebuild"
          /\ (Plan \subseteq rebuilt \/ ~StampLast \/ ~Rebuild)
          /\ stamp' = "Current" /\ phase' = "Open" /\ wrote' = TRUE
          /\ UNCHANGED <<initialStamp, rebuilt, legacyIntact, oldRecords, staleProgress, attemptDone>>
Fail == /\ phase = "Rebuild" /\ phase' = "Failed"
        /\ UNCHANGED <<stamp, initialStamp, rebuilt, legacyIntact, wrote, oldRecords, staleProgress, attemptDone>>
Retry == /\ phase = "Failed" /\ phase' = "Check"
         /\ UNCHANGED <<stamp, initialStamp, rebuilt, legacyIntact, wrote, oldRecords, staleProgress, attemptDone>>
\* Replace during rebuilding or drain after open can consume a legacy record.
\* Its referenced key is ambiguous, so the guard must leave that key alone.
ConsumeOldRecord == /\ phase \in {"Rebuild", "Open"} /\ oldRecords # {}
                    /\ \E c \in oldRecords: oldRecords' = oldRecords \ {c}
                    /\ legacyIntact' = (legacyIntact /\ GuardRecordedKeys)
                    /\ wrote' = TRUE
                    /\ UNCHANGED <<stamp, initialStamp, rebuilt, phase, staleProgress, attemptDone>>
Next == Check \/ RebuildOne \/ Finish \/ Fail \/ Retry \/ ConsumeOldRecord
Spec == Init /\ [][Next]_vars
INV_TypeOK == TypeOK
INV_OpenCompatible == phase = "Open" => stamp = "Current" /\ rebuilt = Collections
\* The stale cursor must never count as work done in this attempt.
INV_FreshAttempt == phase = "Rebuild" => rebuilt \subseteq attemptDone
INV_FailureKeepsStamp == phase = "Failed" => stamp = initialStamp
INV_FutureRefusedUntouched == initialStamp = "Future" => phase = "Check" \/ (phase = "Refused" /\ ~wrote)
INV_LegacyIntact == legacyIntact
====
