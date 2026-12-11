---- MODULE IndexedFilterCandidates ----
\* The story. A collection has an index on `owner`, and two documents, r0
\* and r1, share one owner. An explicit transaction T runs a filtered
\* mutation whose filter compares `owner` and other fields. The index names
\* both documents as candidates; the rest of the filter matches some of
\* them, or none. T then acts: an update, a delete or an upsert that matched
\* writes the matched documents, and an upsert that matched nothing adds a
\* new document. Meanwhile an autocommit writer W changes, in one document,
\* a field T's filter compares, and commits. Then T tries to commit.
\*
\* What T's outcome rests on (its decision): the documents it matched, or,
\* for an upsert that matched nothing, every candidate, because it adds only
\* while none of them matches.
\*
\* What must never happen:
\*   - T loses its commit although W changed no document T's outcome rests
\*     on (a read that validates more than its decision needs is a defect,
\*     AGENTS.md "Reads and writes");
\*   - T commits a write to a matched document W changed, which may no
\*     longer match the filter;
\*   - T commits the document an upsert adds although W changed a candidate,
\*     which may now match the filter, so two matching documents are stored.
\*
\* Three guards keep these promises:
\*   - the candidate field read is unvalidated (`get_parts(key, &[])`);
\*   - T reads each matched document again, validated, before writing it;
\*   - an upsert that matched nothing reads every candidate again, validated.
\*
\* The model leaves out the deletion marker and stored version of a
\* candidate, which the candidate read validates as the collection scan
\* does, and fields the filter does not compare, which no read here
\* validates. It covers current-version candidates without migration
\* writeback. IndexedFilterHiddenMatch models the later ACP filtering.
\*
\* Rust:
\*   crates/engine/query/src/runner/filter_index.rs
\*     QueryRunner::index_filter_candidates (the candidate read) and
\*     QueryRunner::decide_no_match (the upsert's decision on no match);
\*   crates/database/db/src/read/lensed/fetcher/candidates.rs
\*     LensedDocFetcher::get_candidates_by_ids_impl (the field hint);
\*   crates/engine/query/src/runner/mutation_inputs.rs
\*     QueryRunner::resolve_filter_to_doc_ids (matching, and the call of
\*     decide_no_match);
\*   crates/engine/query/src/plan/mutation/update.rs UpdateNode::next,
\*   crates/engine/query/src/plan/mutation/delete.rs DeleteNode::next, and
\*   crates/engine/query/src/plan/mutation/upsert.rs UpsertNode::upsert_by_id
\*     (the validated read of each retained document before its write).

\* ValidateCandidates: TRUE plants the bug where the candidate read counts.
\* ValidateMatched: FALSE plants the bug where a matched document is written
\*   without its validated read.
\* DecideNoMatch: FALSE plants the bug where an upsert that matched nothing
\*   adds without reading the candidates again.
CONSTANTS ValidateCandidates, ValidateMatched, DecideNoMatch

\* The two documents the index names for T's filter.
Docs == {"r0", "r1"}

\* matched: the candidates T's whole filter matches at T's snapshot.
\* adds: whether T is an upsert, which adds a document when nothing matches.
\* phase: where T is ("start", "read", "decided", "done").
\* validated: the documents T's commit checks for crossing writes.
\* changed: the documents another writer committed a change to after T began.
\* wDone: whether W has committed.
\* outcome: what T's commit did ("none", "commit" or "abort").
VARIABLES matched, adds, phase, validated, changed, wDone, outcome

\* All the variables, for stuttering steps.
vars == <<matched, adds, phase, validated, changed, wDone, outcome>>

\* The documents T's outcome rests on: the ones it matched, or every
\* candidate for an upsert that matched nothing, or none for an update or
\* delete that matched nothing and so writes nothing.
DecidedOn ==
    \* A mutation that matched something decides on what it matched.
    IF matched # {} THEN matched
    \* An upsert that matched nothing decides on every candidate.
    ELSE IF adds THEN Docs
    \* Any other mutation that matched nothing decides on nothing.
    ELSE {}

\* At the start T has begun, with any filter result and either kind of
\* mutation, and nothing has happened yet.
Init ==
    \* The filter may match both candidates, one of them, or none.
    /\ matched \in SUBSET Docs
    \* T may be an upsert or not.
    /\ adds \in BOOLEAN
    \* T has begun but not yet read.
    /\ phase = "start"
    \* T's commit checks no documents yet.
    /\ validated = {}
    \* Nobody else has committed since T began.
    /\ changed = {}
    \* W has not run yet.
    /\ wDone = FALSE
    \* T has not tried to commit.
    /\ outcome = "none"

\* T reads the candidates the index names. Only the buggy version adds them
\* to the documents its commit checks.
TReadCandidates ==
    \* T must not have read already.
    /\ phase = "start"
    \* The candidate read is checked at commit only in the planted bug.
    /\ validated' = IF ValidateCandidates THEN Docs ELSE {}
    \* T moves on to its decision.
    /\ phase' = "read"
    \* Nothing else changes.
    /\ UNCHANGED <<matched, adds, changed, wDone, outcome>>

\* T decides and writes. It reads each matched document again before
\* writing it; an upsert that matched nothing reads every candidate again
\* before it adds. Each of these reads is checked at commit unless its bug
\* is planted.
TDecide ==
    \* T must have read its candidates.
    /\ phase = "read"
    \* The reads T's commit checks grow by the decision reads that count.
    /\ validated' = validated \cup
         \* A matched document's read before its write, if that read counts.
         (IF matched # {} THEN (IF ValidateMatched THEN matched ELSE {})
          \* An upsert's reads of every candidate, if it makes them.
          ELSE IF adds /\ DecideNoMatch THEN Docs
          \* An update or delete that matched nothing reads nothing again.
          ELSE {})
    \* T is ready to commit.
    /\ phase' = "decided"
    \* Nothing else changes.
    /\ UNCHANGED <<matched, adds, changed, wDone, outcome>>

\* W changes, in one document, a field T's filter compares, in one
\* autocommit step, while T is still open. That is a change T's commit can
\* see; a write after T finished crosses nothing.
WWrite(doc) ==
    \* W runs once.
    /\ ~wDone
    \* W commits before T does.
    /\ phase # "done"
    \* W is finished.
    /\ wDone' = TRUE
    \* The document W wrote has changed since T began.
    /\ changed' = changed \cup {doc}
    \* T is not involved.
    /\ UNCHANGED <<matched, adds, phase, validated, outcome>>

\* T commits: it aborts when a document it checks was changed by someone
\* else after it began; otherwise its writes land.
TCommit ==
    \* T must have decided and written.
    /\ phase = "decided"
    \* T is finished either way.
    /\ phase' = "done"
    \* A checked document that someone else changed aborts the commit.
    /\ outcome' = IF validated \cap changed # {} THEN "abort" ELSE "commit"
    \* Nothing else changes.
    /\ UNCHANGED <<matched, adds, validated, changed, wDone>>

\* Any one of the steps above, in any order.
Next ==
    \/ TReadCandidates
    \/ TDecide
    \/ \E doc \in Docs : WWrite(doc)
    \/ TCommit

\* The whole behaviour: start in Init, then take steps.
Spec == Init /\ [][Next]_vars

\* Promise 1: T loses its commit only if W changed a document T's outcome
\* rests on.
INV_RejectedCandidateDecidesNothing ==
    outcome = "abort" => DecidedOn \cap changed # {}

\* Promise 2: T commits a write to a matched document only if W did not
\* change it.
INV_MatchedUnchanged ==
    (outcome = "commit" /\ matched # {}) => matched \cap changed = {}

\* Promise 3: an upsert that matched nothing commits its added document
\* only if W changed no candidate.
INV_NoAddBesideNewMatch ==
    (outcome = "commit" /\ matched = {} /\ adds) => changed = {}
====
