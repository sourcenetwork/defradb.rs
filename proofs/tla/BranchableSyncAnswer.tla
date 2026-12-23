---- MODULE BranchableSyncAnswer ----
\* The story, in plain words.
\*
\* A node syncs a branchable collection (sync_branchable_collection in
\* crates/surfaces/p2p-adapter/src/pinc.rs). It asks each connected peer for
\* its heads of the collection, each on its own and at most 16 at a time,
\* and waits for every request to end (ask_branchable_peer). Every phase of
\* a request ends on a deadline (the dial, the stream open, the request
\* write in open_request in crates/database/pinc/src/requests.rs, the
\* reply), so every request does end, one of five ways: the peer answers
\* with heads, answers with no heads, answers with an error instead of its
\* heads (a rate-limited request, for one), takes the request and never
\* answers or answers another request or collection (pinc's
\* Outbound::AskAnswered reports Error::NoReply; classify counts a stray
\* reply as none), or the request cannot be sent at all, a write the peer
\* stopped taking included. Once every request has ended, the
\* sync's result comes from what the peers did (conclude in
\* crates/surfaces/p2p-adapter/src/pinc/branchable_sync.rs): Ok when some
\* peer answered with its heads, none included; otherwise an error naming
\* the case: no peer connected, no request sent, every answering peer
\* refused, or no peer answered.
\*
\* What must never happen:
\*   1. the caller is told Ok while no peer answered with its heads -
\*      INV_OkMeansAnswered;
\*   2. the caller is told an error while some peer answered with its
\*      heads - INV_ErrorMeansNoAnswer;
\*   3. the sync decides while a request has not ended, so a peer that was
\*      still to answer is reported as one that did not -
\*      INV_DecidedOnceSettled;
\*   4. the error names a case that did not happen - INV_CaseNamed;
\*   5. the caller is never told, because the request to a peer that
\*      stopped taking it never ends - PROP_CallerTold.
\*
\* The merge wait that follows an Ok for heads that were sent is the
\* existing best-effort wait and is not modelled.
\*
\* The Rust code each guard models:
\*   RequireAnswer  TRUE: the fix, conclude's result. FALSE: the code
\*                  before, which returned Ok whatever the peers did, with
\*                  no peer connected too;
\*   RefusalIsAnswer FALSE: an error reply is not an answer (PeerAnswer::Refused
\*                  counts for neither tally that makes Ok). TRUE: an error
\*                  reply would count as an answer;
\*   WaitAll        TRUE: the answers come from every peer's request
\*                  (the buffered stream over every peer). FALSE:
\*                  deciding before every request ended;
\*   NameCase       TRUE: conclude tells "no request sent" apart (every
\*                  answer PeerAnswer::NotSent). FALSE: it is reported as
\*                  "no peer answered";
\*   WriteBounded   TRUE: open_request gives each step of the request's
\*                  write request_write_timeout to make progress, so a peer
\*                  that stops taking it has the stream reset and the
\*                  request ends "unsent".
\*                  FALSE: the code before, whose write and finish had no
\*                  deadline, so such a request could hang for good.

EXTENDS Naturals, FiniteSets

CONSTANTS
  Peers,            \* the peers connected when the sync starts (may be none)
  RequireAnswer,    \* TRUE: the fix; FALSE: Ok whatever happened
  RefusalIsAnswer,  \* TRUE: an error reply would count as an answer
  WaitAll,          \* TRUE: decide only once every request ended
  NameCase,         \* TRUE: "no request sent" is its own error
  WriteBounded      \* TRUE: a request's write ends on a deadline

VARIABLES
  status,  \* status[p]: "pending", "stuck", "heads", "empty", "refused", "silent" or "unsent"
  result   \* "none" yet, "ok", or the error: "no_peers", "unsent", "refused", "silent"

vars == <<status, result>>  \* every variable

Ended == {"heads", "empty", "refused", "silent", "unsent"}  \* how a request can end

\* The answers that make the sync succeed.
Answered == {"heads", "empty"} \cup (IF RefusalIsAnswer THEN {"refused"} ELSE {})

\* conclude: the result from what the peers did.
Conclude ==
  IF ~RequireAnswer THEN "ok"                                    \* MUTATION require_answer: the code before
  ELSE IF Peers = {} THEN "no_peers"                             \* NoPeerConnected
  ELSE IF \E p \in Peers : status[p] \in Answered THEN "ok"      \* a peer answered
  ELSE IF NameCase /\ \A p \in Peers : status[p] = "unsent"      \* MUTATION name_case
       THEN "unsent"                                             \* NoRequestSent
  ELSE IF \E p \in Peers : status[p] = "refused" THEN "refused"  \* Refused
  ELSE "silent"                                                  \* NoPeerAnswered

Init ==                                   \* at the start:
  /\ status = [p \in Peers |-> "pending"] \* every request is on its way
  /\ result = "none"                      \* and nothing is decided

\* Peer p's request ends one of the five ways.
End(p) ==
  /\ status[p] = "pending"                \* its request had not ended
  /\ \E how \in Ended : status' = [status EXCEPT ![p] = how]  \* it ends
  /\ result = "none"                      \* before the decision
  /\ UNCHANGED result                     \* nothing decided yet

\* Peer p stops taking the request while it is being written. With the
\* write deadline this is just one way to end "unsent" (End above); without
\* it the request hangs: no step ever leaves "stuck".
Stall(p) ==
  /\ ~WriteBounded                        \* MUTATION write_bounded: no write deadline
  /\ status[p] = "pending"                \* its request was being written
  /\ status' = [status EXCEPT ![p] = "stuck"]  \* and stays half-written
  /\ UNCHANGED result                     \* nothing decided yet

\* The sync decides.
Decide ==
  /\ result = "none"                      \* not decided yet
  /\ WaitAll => \A p \in Peers : status[p] \in Ended  \* MUTATION wait_all: decide early
  /\ result' = Conclude                   \* the caller is told
  /\ UNCHANGED status                     \* the peers' answers stay

Next ==                                   \* any of these, in any order:
  \/ \E p \in Peers : End(p)              \* a request ends
  \/ \E p \in Peers : Stall(p)            \* a peer stops taking a request
  \/ Decide                               \* the sync decides

Spec == Init /\ [][Next]_vars             \* every behaviour

\* Every request that can end does end (its deadlines fire), and a sync that
\* can decide does decide.
Fairness ==
  /\ \A p \in Peers : WF_vars(End(p))     \* a pending request ends
  /\ WF_vars(Decide)                      \* a settled sync decides

LiveSpec == Spec /\ Fairness              \* every fair behaviour

TypeOK ==                                 \* every variable holds what it should
  /\ status \in [Peers -> Ended \cup {"pending", "stuck"}]
  /\ result \in {"none", "ok", "no_peers", "unsent", "refused", "silent"}

\* Ok only when some peer answered with its heads (none included).
INV_OkMeansAnswered ==
  result = "ok" => \E p \in Peers : status[p] \in {"heads", "empty"}

\* An error only when no peer answered with its heads.
INV_ErrorMeansNoAnswer ==
  result \notin {"none", "ok"} => \A p \in Peers : status[p] \notin {"heads", "empty"}

\* No decision while a request has not ended.
INV_DecidedOnceSettled ==
  result # "none" => \A p \in Peers : status[p] \in Ended

\* The error names what happened.
INV_CaseNamed ==
  /\ result = "no_peers" => Peers = {}
  /\ result = "unsent" => \A p \in Peers : status[p] = "unsent"
  /\ result = "refused" => \E p \in Peers : status[p] = "refused"
  /\ result = "silent" => \E p \in Peers : status[p] = "silent"

\* The caller is always told: every sync ends with a result.
PROP_CallerTold == <>(result # "none")
====
