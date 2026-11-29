---------------------------- MODULE CarReplyPages ----------------------------
\* The story. A provider holds a document made of numbered blocks. One CAR
\* reply may carry only PageBlocks of them, so its header names what remains.
\* The receiver asks again from that frontier, repeating until every block is
\* local, or until the declared MaxPages total is exhausted.
\*
\* What must never happen:
\*   - one page carries more than PageBlocks blocks;
\*   - a page carries a block the receiver held before that request;
\*   - the transfer reports completion while a block is missing.
\*
\* Rust: crates/database/p2p/src/sync/car.rs CarCollectOutcome::continuation_cids,
\* encode_car_response_with_continuation and decode_car_continuation;
\* crates/database/p2p/src/pinc/requests.rs car_request and block_sync;
\* crates/database/p2p/src/iroh/endpoint_rpc.rs request_car_response and
\* handle_block_sync; crates/database/p2p/src/sync/coordinator/event_handler/mod.rs
\* (a response with a continuation does not complete its query).
EXTENDS Naturals, FiniteSets

\* N: the number of blocks in the document.
\* PageBlocks: the most blocks one reply may carry.
\* MaxPages: the declared total number of replies one fetch may use.
\* Bug: "none" keeps every guard; other values plant one broken guard.
CONSTANTS N, PageBlocks, MaxPages, Bug

\* Every block of the document.
Blocks == 1..N

\* has: blocks the receiver holds now.
\* before: blocks it held before the most recent page.
\* lastPage: the most recent page.
\* pages: replies received so far.
\* done: the receiver has accepted completion.
VARIABLES has, before, lastPage, pages, done

\* Every variable, for UNCHANGED and fairness.
vars == <<has, before, lastPage, pages, done>>

\* Blocks not held yet.
Missing == Blocks \ has

\* The next bounded page, unless a bug removes its frontier or its size cap.
Page ==
  IF Bug = "unbounded" THEN Missing
  ELSE IF Bug = "nofrontier" THEN {b \in Blocks : b <= PageBlocks}
  ELSE {b \in Missing : Cardinality({c \in Missing : c <= b}) <= PageBlocks}

\* Nothing is held or sent before the first request.
Init ==
  /\ has = {}
  /\ before = {}
  /\ lastPage = {}
  /\ pages = 0
  /\ done = FALSE

\* One bounded reply. Its page must fit and must come from what was missing
\* before this request. A continuation exists exactly while Missing is not
\* empty after the page lands.
Round ==
  /\ done = FALSE
  /\ Missing # {}
  /\ pages < MaxPages
  /\ LET page == Page IN
     /\ lastPage' = page
     /\ before' = has
     /\ has' = has \cup page
     /\ pages' = pages + 1
     /\ UNCHANGED done

\* Completion is accepted only once every block is local, except under the
\* planted early-completion bug.
Finish ==
  /\ done = FALSE
  /\ (Missing = {} \/ Bug = "earlycomplete")
  /\ done' = TRUE
  /\ UNCHANGED <<has, before, lastPage, pages>>

\* A page, or completion.
Next == Round \/ Finish

\* The receiver keeps requesting pages while progress is possible.
Spec == Init /\ [][Next]_vars /\ WF_vars(Round) /\ WF_vars(Finish)

\* Every variable stays in its domain.
INV_TypeOK ==
  /\ has \subseteq Blocks
  /\ before \subseteq Blocks
  /\ lastPage \subseteq Blocks
  /\ pages \in 0..MaxPages
  /\ done \in BOOLEAN

\* One reply never exceeds PageBlocks.
INV_PageBounded == Cardinality(lastPage) <= PageBlocks

\* A reply carries only blocks the receiver lacked before that request.
INV_PageFromFrontier == lastPage \subseteq Blocks \ before

\* The declared total bound is never exceeded.
INV_PagesBounded == pages <= MaxPages

\* Completion is never accepted while a block is missing.
INV_DoneComplete == done => Missing = {}

\* The transfer eventually completes.
LIVE_Completes == <>(done = TRUE)
=============================================================================
