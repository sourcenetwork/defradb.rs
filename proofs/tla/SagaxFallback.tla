------------------------------ MODULE SagaxFallback ------------------------------
\* The story, in plain words.
\*
\* A node answers one request for rows. It has two ways to do it: the compiled
\* engine, which is fast, and the usual engine, which is the one we trust. The
\* data sits in pages. Either engine reads it one page at a time, and each page
\* costs one tick of the request's time limit.
\*
\* The compiled engine may fail at its start or after any page: that is a defect
\* of the compiled engine. The storage under it may also fail, or the compiled
\* engine may run out of the memory it was allowed: that is for the caller to
\* hear about. A request may start from a compiled query the node remembered for
\* the same text.
\*
\* A request here is one attempt at one GraphQL request or at one statement of
\* an atomic operation. The next statement, or the same request run again for
\* a missing input, is a new one, with its own compiled run and its own flag.
\*
\* What must never happen: the answer holds rows twice or only some of them; a
\* storage or memory error is swallowed; the request runs the compiled engine
\* twice; the two runs together take longer than one time limit; a failure of the
\* compiled engine goes uncounted; or a query that just failed stays remembered.
\*
\* The guards, one for each of those:
\*   - DiscardPartial: the rows of a failed compiled run are thrown away;
\*   - OnlyEngineFailures: only the engine's own failure starts the usual run;
\*   - OneAttempt: after a failure the request does not try the compiled engine
\*     again;
\*   - SharedLimit: the usual run gets what the compiled run left of the limit;
\*   - CountFailures: every failure adds one to the node's counter;
\*   - ForgetFailed: the remembered query that failed is dropped.
\*
\* The code: crates/engine/query/src/sagax_bridge/exec.rs execute_lowered and
\* run_prepared_stream; crates/engine/query/src/runner/remembered.rs
\* run_remembered; crates/engine/query/src/runner/query/select.rs
\* execute_select_attempt; crates/engine/query/src/runner/executor.rs
\* run_prepared.

\* Numbers are needed below.
EXTENDS Naturals

\* Pages: how many pages the data holds. Limit: how many ticks the request's
\* time limit is. The six others: TRUE keeps that guard, FALSE removes it.
CONSTANTS Pages, Limit, DiscardPartial, OnlyEngineFailures, OneAttempt,
          SharedLimit, CountFailures, ForgetFailed

\* step: where the request is. kept: a compiled query is remembered for its
\* text. attempts: compiled runs started. page: pages the current run has read.
\* sink: rows a compiled run has collected. used: ticks charged to the current
\* limit. spent: ticks since the request arrived. broke: compiled engine
\* failures that happened. failed: the node's counter. refused: a storage or
\* memory error happened. answer: what the caller got.
VARIABLES step, kept, attempts, page, sink, used, spent, broke, failed,
          refused, answer

\* All the variables together, for the "nothing else changes" shorthand.
vars == <<step, kept, attempts, page, sink, used, spent, broke, failed,
          refused, answer>>

\* No answer yet.
NoAnswer == [kind |-> "none", rows |-> 0]

\* An answer made of n rows.
Rows(n) == [kind |-> "rows", rows |-> n]

\* The answer that is an error.
Error == [kind |-> "error", rows |-> 0]

\* At the start the request has just arrived. A compiled query for its text may
\* or may not be remembered already. Nothing has run.
Init == /\ step = "arrive"
        /\ kept \in BOOLEAN
        /\ attempts = 0
        /\ page = 0
        /\ sink = 0
        /\ used = 0
        /\ spent = 0
        /\ broke = 0
        /\ failed = 0
        /\ refused = FALSE
        /\ answer = NoAnswer

\* A compiled run begins at the first page.
StartCompiled == /\ step' = "compiled"
                 /\ attempts' = attempts + 1
                 /\ page' = 0

\* A request whose text is remembered goes straight to the compiled run; any
\* other one goes the usual way, which decides below.
Arrive == /\ step = "arrive"
          /\ IF kept
             THEN StartCompiled
             ELSE step' = "choose" /\ UNCHANGED <<attempts, page>>
          /\ UNCHANGED <<kept, sink, used, spent, broke, failed, refused, answer>>

\* The usual way may still hand the query to the compiled engine. With the
\* guard it does so only when no compiled run has been made for this request.
Choose == /\ step = "choose"
          /\ \/ /\ (OneAttempt => attempts = 0)
                /\ StartCompiled
             \* Or the query is one the compiled engine does not take, or may
             \* not take any more: the usual engine starts.
             \/ /\ step' = "usual"
                /\ page' = 0
                /\ UNCHANGED attempts
          /\ UNCHANGED <<kept, sink, used, spent, broke, failed, refused, answer>>

\* The compiled run reads a page and keeps its rows, one row a page.
CompiledPage == /\ step = "compiled"
                /\ page < Pages
                /\ used < Limit
                /\ page' = page + 1
                /\ sink' = sink + 1
                /\ used' = used + 1
                /\ spent' = spent + 1
                /\ UNCHANGED <<step, kept, attempts, broke, failed, refused, answer>>

\* The compiled run reached the end: its rows are the answer. The node
\* remembers the query, unless a run of this request failed.
CompiledDone == /\ step = "compiled"
                /\ page = Pages
                /\ answer' = Rows(sink)
                /\ kept' = (kept \/ broke = 0)
                /\ step' = "done"
                /\ UNCHANGED <<attempts, page, sink, used, spent, broke, failed, refused>>

\* The compiled engine fails. Its rows are dropped, the failure is counted, the
\* remembered query is forgotten and the usual way takes over, with what is
\* left of the limit.
CompiledFails == /\ step = "compiled"
                 /\ broke' = broke + 1
                 /\ failed' = IF CountFailures THEN failed + 1 ELSE failed
                 /\ sink' = IF DiscardPartial THEN 0 ELSE sink
                 /\ kept' = IF ForgetFailed THEN FALSE ELSE kept
                 /\ used' = IF SharedLimit THEN used ELSE 0
                 /\ step' = "choose"
                 /\ UNCHANGED <<attempts, page, spent, refused, answer>>

\* The storage fails, or the compiled engine's memory budget is used up. With
\* the guard the caller gets that error and nothing else runs.
CompiledRefused == /\ step = "compiled"
                   /\ refused' = TRUE
                   /\ IF OnlyEngineFailures
                      THEN step' = "done" /\ answer' = Error /\ UNCHANGED sink
                      ELSE step' = "choose" /\ sink' = 0 /\ UNCHANGED answer
                   /\ UNCHANGED <<kept, attempts, page, used, spent, broke, failed>>

\* A run that still has pages to read and no time left is stopped.
TimedOut == /\ step \in {"compiled", "usual"}
            /\ page < Pages
            /\ used = Limit
            /\ answer' = Error
            /\ step' = "done"
            /\ UNCHANGED <<kept, attempts, page, sink, used, spent, broke, failed, refused>>

\* The usual engine reads a page.
UsualPage == /\ step = "usual"
             /\ page < Pages
             /\ used < Limit
             /\ page' = page + 1
             /\ used' = used + 1
             /\ spent' = spent + 1
             /\ UNCHANGED <<step, kept, attempts, sink, broke, failed, refused, answer>>

\* The usual engine reached the end: its rows, plus any a failed run left
\* behind, are the answer.
UsualDone == /\ step = "usual"
             /\ page = Pages
             /\ answer' = Rows(Pages + sink)
             /\ step' = "done"
             /\ UNCHANGED <<kept, attempts, page, sink, used, spent, broke, failed, refused>>

\* Anything that can happen next.
Next == \/ Arrive
        \/ Choose
        \/ CompiledPage
        \/ CompiledDone
        \/ CompiledFails
        \/ CompiledRefused
        \/ TimedOut
        \/ UsualPage
        \/ UsualDone

\* Every behaviour of the model.
Spec == Init /\ [][Next]_vars

\* Promise: one attempt at a request starts the compiled engine at most once.
INV_OneAttempt == attempts <= 1

\* Promise: rows that are answered are all the rows, each once.
INV_ExactRows == answer.kind = "rows" => answer.rows = Pages

\* Promise: a storage or memory error is what the caller gets.
INV_ErrorsReturned == (refused /\ step = "done") => answer = Error

\* Promise: the request never takes longer than one time limit.
INV_OneLimit == spent <= Limit

\* Promise: every failure of the compiled engine is counted.
INV_Counted == failed = broke

\* Promise: a query whose compiled run failed is not left remembered.
INV_Forgotten == (broke > 0) => ~kept
=============================================================================
