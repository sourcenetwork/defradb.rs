-------------------- MODULE FulltextRead --------------------
\* A reader opens a snapshot before, during or after a rebuild. The rebuild
\* may start or finish before the reader asks for scores. Only the snapshot
\* holding the postings decides whether the requested field can be scored.
\* Rust: crates/database/db/src/collection/loader.rs load_collection_for_fulltext
\* reads the selected version; index_status.rs IndexStatuses::load_for reads its debt.
\* crates/database/db/src/collection/mod.rs Collection::fulltext_index_for_query
\* gates crates/database/db/src/read/fulltext.rs search before reading postings.
EXTENDS TLC  \* Use booleans and a finite set of choices.
CONSTANT Fault  \* Each red run changes one decision made by the reader.
VARIABLES owed, snapshot, version, field, answer  \* Current debt, reader's view and result.
vars == <<owed, snapshot, version, field, answer>>  \* All the state that can change.
\* The active version has only an SDL index. An older pinned version has a dynamic one.
Indexed(v) == IF v = "active" THEN "title" ELSE "body"  \* Both versions have both fields.
Init == /\ owed = FALSE /\ snapshot = FALSE  \* Initially the postings are complete.
        /\ version = "" /\ field = "" /\ answer = ""  \* No request has started.
Rebuild == /\ owed' = ~owed  \* Start or settle the rebuild in a separate commit.
           /\ UNCHANGED <<snapshot, version, field, answer>>  \* The reader keeps its view.
Open == /\ version = ""  \* Start one request at any point in the rebuild.
        /\ version' \in {"active", "pinned"}  \* Select a version, not just a name.
        /\ field' \in {"body", "title"}  \* Ask for a real index or its unindexed sibling.
        /\ snapshot' = owed  \* Capture the state of the postings in this transaction.
        /\ UNCHANGED <<owed, answer>>  \* Opening a read changes no data.
Read == /\ version # "" /\ answer = ""  \* The transaction is open and has not answered.
        /\ LET selected == IF Fault = "Active" THEN "active" ELSE version  \* Honor the pin.
               indexed == field = Indexed(selected)  \* Check the actual full-text declaration.
               marker == IF Fault = "Latest" THEN owed ELSE snapshot  \* Use the posting snapshot.
               blocked == marker /\ ~(Fault = "SkipSDL" /\ selected = "active")  \* SDL counts too.
           IN answer' = IF blocked /\ (indexed \/ Fault = "AllFields") THEN "not ready"  \* Refuse incomplete indexes only.
                        ELSE IF indexed THEN "scores" ELSE "missing"  \* No index contributes no scores.
        /\ UNCHANGED <<owed, snapshot, version, field>>  \* Answering writes nothing.
Next == Rebuild \/ Open \/ Read  \* The rebuild can race either reader step.
Spec == Init /\ [][Next]_vars  \* Allow pauses between steps.
\* Every indexed read uses exactly the debt visible with its postings.
IndexVisibility == (answer # "" /\ field = Indexed(version)) =>  \* An indexed field was queried.
                   answer = IF snapshot THEN "not ready" ELSE "scores"  \* Only complete postings answer.
\* Debt never changes a missing-index result into a query error.
SiblingMissing == (answer # "" /\ field # Indexed(version)) => answer = "missing"  \* The other field has no index.
=====================================================================
