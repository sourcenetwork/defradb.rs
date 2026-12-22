---- MODULE NodeAcpRequired ----
\* The story, in plain words.
\*
\* Some requests may be served only while node access control (NAC) is on: the
\* ones a peer sends, because anyone can make up an identity. ManageChannelGate
\* shows how one such question is answered. This model shows what happens when
\* the request then works inside a database transaction, where time passes
\* between the question and the moment the work counts.
\*
\* A request is first asked about outside any transaction, which is quick and
\* refuses most of what must be refused. Its transaction then asks again, and
\* reads NAC's status itself. The database remembers what a transaction read:
\* if someone changes the status before a write commits, the commit fails. A
\* transaction that belongs to one request is then run again from the start; a
\* transaction the caller opened itself reports the conflict and ends.
\*
\* A transaction may also have been opened by a request that does not require
\* NAC, and be used later by one that does.
\*
\* An administrator may turn NAC on or off at any moment.
\*
\* What must never happen:
\*   1. Outside development mode, a write that commits while NAC is off, or an
\*      answer read from a state where NAC is off. (INV_NothingWhileOff)
\*   2. A request refused although NAC was on when it asked, or refused on a
\*      development node. (INV_RefusedOnlyWhileOff)
\*
\* The Rust code this models:
\*   - asked before the transaction     crates/engine/query/src/runner/executor.rs prepare_request, run_prepared;
\*                                      crates/database/db/src/access/nac.rs DB::require_node_acp
\*   - asked in the request's own       crates/engine/query/src/runner/mutation.rs, atomic.rs, export.rs,
\*     transaction                      explain/mutation.rs through DocFetcher::require_node_acp;
\*                                      crates/database/db/src/access/nac.rs DB::require_node_acp_in_txn
\*   - asked at each use of an open     crates/database/db/src/txn/registry/lifecycle.rs exec_in_txn, exec_read,
\*     transaction, its commit too      commit_as, commit_detached_as, commit_unless_told_as,
\*                                      commit_confirmed_as; crates/database/db/src/txn/registry/mod.rs in_txn_for
\*   - the status read the commit       crates/database/db/src/access/nac.rs decide_required;
\*     depends on                       crates/engine/storage RegolithTxn::commit
EXTENDS Naturals

CONSTANTS
  Bug,        \* "None" for the real code; otherwise the guard a RED config breaks
  MaxChanges  \* how many times the administrator may change the status

\* Each RED value plants one bug:
\*   EdgeOnly     the transaction never asks: only the question before it counts.
\*   OwnOnly      a transaction opened by a request that does not require NAC is
\*                trusted by one that does.
\*   NotRecorded  the transaction asks, but the database does not remember that
\*                it did, so a later change does not stop the commit.
\*   DevRefused   development mode is forgotten.
ASSUME Bug \in {"None", "EdgeOnly", "OwnOnly", "NotRecorded", "DevRefused"}

VARIABLES
  status,   \* NAC now: "unset" (never set up), "on" or "off"
  changes,  \* how many times the status changed so far
  dev,      \* TRUE when the node runs in development mode
  kind,     \* what the request does: "read" or "write"
  joined,   \* TRUE when it uses a transaction some other request opened
  phase,    \* "new", "passed" the first question, "open", "asked" again, "done"
  snap,     \* the status the transaction sees: the one when it opened
  mark,     \* how many changes there had been when the transaction opened
  outcome,  \* "none", "refused", "conflict", "answered" or "committed"
  under     \* the status the outcome rests on, "none" before there is one

vars == <<status, changes, dev, kind, joined, phase, snap, mark, outcome, under>>

Statuses == {"unset", "on", "off"}   \* everything NAC can be

TypeOK ==
  /\ status \in Statuses                                 \* one of the three
  /\ changes \in 0..MaxChanges                           \* counted, and bounded
  /\ dev \in BOOLEAN                                     \* development mode or not
  /\ kind \in {"read", "write"}                          \* a read or a write
  /\ joined \in BOOLEAN                                  \* someone else's transaction or not
  /\ phase \in {"new", "passed", "open", "asked", "done"} \* where the request is
  /\ snap \in Statuses \cup {"none"}                     \* "none" before it opens
  /\ mark \in 0..MaxChanges                              \* a count of changes
  /\ outcome \in {"none", "refused", "conflict", "answered", "committed"} \* how it ended
  /\ under \in Statuses \cup {"none"}                    \* "none" until it ended

Init ==
  /\ status \in Statuses                    \* start in any status
  /\ changes = 0                            \* nothing changed yet
  /\ dev \in BOOLEAN                        \* on any kind of node
  /\ kind \in {"read", "write"}             \* any kind of request
  /\ joined \in BOOLEAN                     \* in its own transaction or another's
  /\ phase = "new"                          \* nothing was asked
  /\ snap = "none"                          \* no transaction is open
  /\ mark = 0                               \* so there is nothing to compare with
  /\ outcome = "none"                       \* not ended
  /\ under = "none"                         \* resting on nothing

\* An administrator changes NAC's status: set up or re-enabled, or disabled.
Toggle ==
  /\ phase # "done"                         \* later changes no longer matter
  /\ changes < MaxChanges                   \* bounded, to keep the model small
  /\ status' = IF status = "on" THEN "off" ELSE "on"  \* on becomes off, else on
  /\ changes' = changes + 1                 \* the stored status was written
  /\ UNCHANGED <<dev, kind, joined, phase, snap, mark, outcome, under>>

\* Whether a request that requires NAC may go on when it sees status s.
\* RED DevRefused forgets that a development node serves everyone.
MayGoOn(s) == s = "on" \/ (dev /\ Bug # "DevRefused")

\* The request ends with outcome o, resting on status s.
End(o, s) == phase' = "done" /\ outcome' = o /\ under' = s

\* The question before the transaction, answered from the status right now.
AskFirst ==
  /\ phase = "new"                          \* the first step
  /\ ~joined                                \* the other request's transaction opens unasked
  /\ IF MayGoOn(status)
       THEN phase' = "passed" /\ UNCHANGED <<outcome, under>>  \* go on
       ELSE End("refused", status)          \* refused at once
  /\ UNCHANGED <<status, changes, dev, kind, joined, snap, mark>>

\* The transaction opens and from now on sees the status as it is at this
\* moment. Its own request opens it after the first question; another request,
\* which does not require NAC, opens it without any question.
Open ==
  /\ phase = (IF joined THEN "new" ELSE "passed")  \* whose transaction it is
  /\ phase' = "open"                        \* the transaction is open
  /\ snap' = status                         \* it sees this status until it ends
  /\ mark' = changes                        \* and this many changes
  /\ UNCHANGED <<status, changes, dev, kind, joined, outcome, under>>

\* The two REDs in which the open transaction is not asked.
Skipped == Bug = "EdgeOnly" \/ (Bug = "OwnOnly" /\ joined)

\* The question inside the transaction, answered from the status it sees.
AskInside ==
  /\ phase = "open"                         \* the transaction is open
  /\ IF Skipped \/ MayGoOn(snap)
       THEN phase' = "asked" /\ UNCHANGED <<outcome, under>>  \* go on
       ELSE End("refused", snap)            \* refused, nothing was written
  /\ UNCHANGED <<status, changes, dev, kind, joined, snap, mark>>

\* Whether the commit goes through: the status the transaction read is still the
\* stored one. A question never asked, or one the database does not remember,
\* cannot stop it.
Holds == mark = changes \/ Skipped \/ Bug = "NotRecorded"

\* The request ends. A read answers from what the transaction saw. A write
\* commits if what it read still holds; if not, its own transaction runs again
\* from the start, and one a caller opened reports the conflict.
Finish ==
  /\ phase = "asked"                        \* the transaction was asked
  /\ IF kind = "read" THEN End("answered", snap) /\ UNCHANGED <<snap, mark>>  \* a read
     ELSE IF Holds THEN End("committed", status) /\ UNCHANGED <<snap, mark>>  \* a write
     ELSE IF joined THEN End("conflict", status) /\ UNCHANGED <<snap, mark>>  \* reported
     ELSE /\ phase' = "passed"              \* run the transaction again
          /\ snap' = "none"                 \* on a new view of the store
          /\ mark' = 0                      \* with nothing to compare yet
          /\ UNCHANGED <<outcome, under>>   \* and no outcome
  /\ UNCHANGED <<status, changes, dev, kind, joined>>

Next == Toggle \/ AskFirst \/ Open \/ AskInside \/ Finish   \* any one step

Spec == Init /\ [][Next]_vars

\* Promise 1: outside development mode, a write commits only while NAC is on,
\* and a read answers only from a state in which it is on.
INV_NothingWhileOff ==
  (outcome \in {"answered", "committed"} /\ ~dev) => under = "on"

\* Promise 2: a refusal means the request met NAC off, on a node that is not in
\* development mode.
INV_RefusedOnlyWhileOff ==
  outcome = "refused" => (under # "on" /\ ~dev)
====
