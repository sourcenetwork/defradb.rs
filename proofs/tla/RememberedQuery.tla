---- MODULE RememberedQuery ----
\* The story, in plain words.
\*
\* A node remembers a query by the exact text of the request, together with the
\* plan it built for that text, so the same text asked again can be answered
\* without reading the text, checking it and planning it again. This model
\* follows ONE text.
\*
\* Who acts: requests, which all carry that same text. They run at the same
\* time on different threads.
\*
\* What can happen: requests with the same text are not all alike. Each one
\* sees its own things:
\*   - the collection as its own transaction sees it (the schema may have
\*     changed, or the transaction changed it itself and has not committed);
\*   - the limits its node puts on a query;
\*   - whether its reads may use indexes;
\*   - whether its filters must be checked against the schema (a request a
\*     client wrote) or not (a request the node built itself).
\* A request picks up the remembered query first, on the thread that received
\* it, and decides whether to use it later, on the thread that reads the data.
\* In between, other requests may remember something else for the text.
\*
\* What must never happen: a request gets, from a remembered query, an answer
\* other than the one it would get by doing all the work itself. That covers a
\* plan built for another collection, for other limits or for another way of
\* reading, and it covers a request that must be refused being answered.
\*
\* The guards: a request uses a remembered query only when
\*   - CheckCollection: it was built for the very collection the request sees;
\*   - CheckLimits: it was built under the very limits of the request;
\*   - CheckIndexes: it reads the way the request's reads may read;
\*   - CheckFilters: its filters were checked, when the request's must be.
\*
\* crates/engine/query/src/sagax_bridge/remembered.rs RememberedQuery::serves
\* is the decision. crates/engine/query/src/runner/remembered.rs has the rest:
\* answer_remembered asks the decision through serves_request and then reads
\* with run_remembered, and remember stores a query. When the compiled run of
\* a remembered query fails, run_remembered forgets the query and the request
\* does the work itself (SagaxFallback.tla has the rest of that story). In
\* crates/engine/query/src/runner/executor.rs, run_prepared picks the
\* remembered query up.

\* Numbers are needed below.
EXTENDS Naturals

\* Requests: the requests. Collections: the collections a request may see, as
\* numbers from 1. Limits: the limits a node may have, as numbers from 1.
\* IndexChoices: the ways a request's reads may read (TRUE: may use indexes).
\* CheckChoices: the kinds of request (TRUE: its filters must be checked).
\* ShapeOk: whether the text's filters fit the schema. The four Check
\* constants: TRUE keeps that guard, FALSE removes it.
CONSTANTS Requests, Collections, Limits, IndexChoices, CheckChoices, ShapeOk,
          CheckCollection, CheckLimits, CheckIndexes, CheckFilters

\* kept: the query remembered for the text now. at: where each request is in
\* its work. view: what each request sees. took: the remembered query a request
\* picked up. answer: what each request was answered.
VARIABLES kept, at, view, took, answer

\* All the variables together, for the "nothing else changes" shorthand.
vars == <<kept, at, view, took, answer>>

\* "Nothing is remembered": a remembered query that is marked as absent.
Nothing == [has |-> FALSE, col |-> 0, lim |-> 0, idx |-> FALSE, checked |-> FALSE]

\* "The request was refused": an answer that is marked as a refusal.
Refused == [ok |-> FALSE, col |-> 0, lim |-> 0, idx |-> FALSE]

\* Everything a request may see: a collection, limits, whether its reads may
\* use indexes, and whether its filters must be checked.
Views == [col : Collections, lim : Limits, idx : IndexChoices, checks : CheckChoices]

\* The answer a request gets by doing all the work itself: a refusal when its
\* filters must be checked and do not fit, otherwise the answer of the plan
\* built for exactly what it sees.
Fresh(v) == IF v.checks /\ ~ShapeOk
            THEN Refused
            ELSE [ok |-> TRUE, col |-> v.col, lim |-> v.lim, idx |-> v.idx]

\* The answer a remembered query gives: the answer of the plan it holds.
Replay(k) == [ok |-> TRUE, col |-> k.col, lim |-> k.lim, idx |-> k.idx]

\* The decision: whether remembered query k is the one a request that sees v
\* would build for itself. Each line is one guard.
Serves(k, v) == /\ k.has
                \* Built for the very collection the request sees.
                /\ (CheckCollection => k.col = v.col)
                \* Built under the very limits of the request.
                /\ (CheckLimits => k.lim = v.lim)
                \* Reads the way the request's reads may read.
                /\ (CheckIndexes => k.idx = v.idx)
                \* Its filters were checked, when the request's must be.
                /\ (CheckFilters => (k.checked \/ ~v.checks))

\* At the start nothing is remembered, every request is idle, and no request
\* has picked anything up or been answered.
Init == /\ kept = Nothing
        /\ at = [r \in Requests |-> "idle"]
        /\ view = [r \in Requests |-> CHOOSE v \in Views : TRUE]
        /\ took = [r \in Requests |-> Nothing]
        /\ answer = [r \in Requests |-> Refused]

\* A request arrives. What it sees is its own, whatever the others see. It
\* picks up the query remembered for the text right now.
Arrive(r) == /\ at[r] = "idle"
             \* It sees some collection, limits, way of reading and checking.
             /\ \E v \in Views : view' = [view EXCEPT ![r] = v]
             \* It keeps hold of what is remembered now, whatever comes later.
             /\ took' = [took EXCEPT ![r] = kept]
             \* It now waits for the thread that reads the data.
             /\ at' = [at EXCEPT ![r] = "picked"]
             \* Nothing else changes.
             /\ UNCHANGED <<kept, answer>>

\* A request that may use what it picked up is answered from it, with no work.
Repeat(r) == /\ at[r] = "picked"
             \* The decision says yes for what this request sees.
             /\ Serves(took[r], view[r])
             \* The answer is the remembered plan's answer.
             /\ answer' = [answer EXCEPT ![r] = Replay(took[r])]
             \* The request is finished.
             /\ at' = [at EXCEPT ![r] = "done"]
             \* Nothing else changes.
             /\ UNCHANGED <<kept, view, took>>

\* A request that may use what it picked up runs it, and the compiled engine
\* fails. Whatever is remembered for the text is forgotten, and the request is
\* answered by doing the work itself, remembering nothing.
Fail(r) == /\ at[r] = "picked"
           \* The decision says yes for what this request sees.
           /\ Serves(took[r], view[r])
           \* The answer is its own.
           /\ answer' = [answer EXCEPT ![r] = Fresh(view[r])]
           \* The remembered query for the text is gone.
           /\ kept' = Nothing
           \* The request is finished.
           /\ at' = [at EXCEPT ![r] = "done"]
           \* Nothing else changes.
           /\ UNCHANGED <<view, took>>

\* A request that may not use what it picked up does all the work itself. When
\* it is answered, and what is remembered now would not serve a request like
\* it, it remembers its own plan in its place.
Work(r) == /\ at[r] = "picked"
           \* The decision says no for what this request sees.
           /\ ~Serves(took[r], view[r])
           \* The answer is its own.
           /\ answer' = [answer EXCEPT ![r] = Fresh(view[r])]
           \* A refused request remembers nothing; so does one already served
           \* by what is remembered now. Any other remembers its own plan, and
           \* notes whether its filters were checked.
           /\ kept' = IF Fresh(view[r]).ok /\ ~Serves(kept, view[r])
                      THEN [has |-> TRUE, col |-> view[r].col, lim |-> view[r].lim,
                            idx |-> view[r].idx, checked |-> view[r].checks]
                      ELSE kept
           \* The request is finished.
           /\ at' = [at EXCEPT ![r] = "done"]
           \* Nothing else changes.
           /\ UNCHANGED <<view, took>>

\* One step of the system: some request does one of its steps.
Next == \E r \in Requests : \/ Arrive(r)
                            \/ Repeat(r)
                            \/ Fail(r)
                            \/ Work(r)

\* The whole behaviour: start as in Init, then take steps (or stand still).
Spec == Init /\ [][Next]_vars

\* Promise: every finished request has the answer it would get by doing all
\* the work itself.
INV_SameAsFresh == \A r \in Requests : at[r] = "done" => answer[r] = Fresh(view[r])

\* Promise: a remembered query marked as checked really passed the check.
INV_CheckedMeansFits == (kept.has /\ kept.checked) => ShapeOk

====
