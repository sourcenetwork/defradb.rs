---- MODULE LiveStorageStats ----
\* A reader asks a running database for its storage report while a writer
\* changes the schema and its data together. Both passes must see the same view.
\* Rust: crates/database/db/src/database/storage_stats.rs storage_stats, collect.
EXTENDS Integers
\* Break snapshot reuse when checking the red configuration.
CONSTANT Bug
\* Store revision, pinned revision, and the revisions observed by the two passes.
VARIABLES current, pinned, schemas, entries
\* Start before the reader has opened its transaction. Minus one means unread.
Init == /\ current = 0 /\ pinned = -1 /\ schemas = -1 /\ entries = -1
\* One concurrent commit is enough to distinguish the two revisions.
Commit == /\ current = 0 /\ current' = 1 /\ UNCHANGED <<pinned, schemas, entries>>
\* The transaction pins the revision before any reads.
Open == /\ pinned = -1 /\ pinned' = current /\ UNCHANGED <<current, schemas, entries>>
\* Read the layout from the pinned revision.
ReadSchemas == /\ pinned >= 0 /\ schemas = -1 /\ schemas' = pinned
               /\ UNCHANGED <<current, pinned, entries>>
\* Read the rows from that same revision, unless the red configuration breaks reuse.
ReadEntries == /\ schemas >= 0 /\ entries = -1
               /\ entries' = IF Bug THEN current ELSE pinned
               /\ UNCHANGED <<current, pinned, schemas>>
\* The commit and report steps can interleave.
Next == Commit \/ Open \/ ReadSchemas \/ ReadEntries
\* Start in the initial state and take the allowed steps.
Spec == Init /\ [][Next]_<<current, pinned, schemas, entries>>
\* A finished report pairs the data with the layout from the same snapshot.
OneSnapshot == entries >= 0 => entries = schemas
====
