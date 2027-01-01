---------------------------- MODULE VectorRoutedPage ----------------------------
\* A reader asks for the nearest few documents it may read. The collection is
\* protected: a document the reader may not read is hidden from it, but the
\* vector index still returns the nearest documents overall, readable or not.
\*
\* So the scan walks the index from nearest to farthest and hands each
\* candidate to the permission filter, which decides readability one document
\* at a time, up to a fixed window of checks in flight. A decision is consumed
\* in the order the candidates were handed over, exactly as `FuturesOrdered`
\* yields them: a later check may finish first, but it waits its turn.
\*
\* The filter does not pull a row whenever it has room. A routed page is full
\* when `Limit + Offset` rows cleared the checks, so pulling one more row while
\* the checks already in flight could fill the page is wasted: the scan would
\* see a short page and widen the search, or read the whole collection, for rows
\* the reader never asked for. During the routed phase the filter therefore
\* pulls only while `accepted + pending < Limit + Offset` (or nothing is in
\* flight), so every decision the scan makes about a short page is exact: even
\* if every pending check passes, the page is still short. The fallback drops
\* that page target, so it may fill its check window freely.
\*
\* The index holds only the documents that have a vector (`IndexSize` of the
\* `N` documents); the rest are outside it. When the index cannot fill the page
\* the scan reads the whole collection, skipping the documents the routed phase
\* already handed over. That read is storage order, not similarity order: it
\* may hand over any document still unread, in any order, and it must go on
\* until it has read every document (`fbunread = {}`), because a row the page still
\* owes may sit anywhere in it. Asking the index for more than
\* `MaxBudget` candidates ends the routed phase without a search, so the
\* fallback carries the page from there. The consumer sorts what it is handed by similarity and
\* keeps the page of `Limit` rows after `Offset`.
\*
\* The story must end with the same page the exhaustive path returns: the top
\* `Limit` readable documents after the `Offset`, no document twice, and a
\* finished scan. A count taken from what the scan emitted rather than from
\* what the read check let through returns a short page; a fallback that does
\* not skip already-produced documents returns one twice; a filter that pulls
\* past the page opens the fallback when the index already held the page.
\*
\* Rust: crates/engine/query/src/plan/scan.rs ScanNode::next,
\* ScanNode::open_vector_stream, ScanNode::open_vector_fallback_scan,
\* ScanNode::page_is_short, ScanNode::routed_page_is_full and MAX_VECTOR_CANDIDATES;
\* crates/engine/query/src/plan/permission_filter.rs
\* PermissionFilterNode::next, PermissionFilterNode::may_pull,
\* PermissionFilterNode::yield_allowed; crates/engine/query/src/planner/
\* vector_routing.rs AcceptedRows.
EXTENDS Naturals, FiniteSets, Sequences \* Count rows, compare their ranks, hold finite sets and the in-flight queue.

CONSTANT N \* How many documents the collection holds.
CONSTANT Limit \* How many rows the reader's page keeps.
CONSTANT Offset \* How many readable rows the page skips first.
CONSTANT Width \* How many read checks may be in flight at once (`MAX_IN_FLIGHT_PERMISSION_CHECKS`, 16 in Rust; small here).
CONSTANT IndexSize \* How many documents carry a vector, so how many the index holds; `IndexSize <= N`, the rest are outside it.
CONSTANT MaxBudget \* The widest search the scan pays for (`MAX_VECTOR_CANDIDATES` in Rust; small here). Asking wider ends the routed phase.
CONSTANT Fault \* Which guard to break: "none", "countEmitted", "noDedup", "noPullRule", "deliverHidden", "finishEarly", "noWiden" or "noPageStop".

VARIABLES
  phase, \* "route" while reading the index, "fallback" while reading the collection, "done".
  budget, \* How many nearest candidates the last successful index search was asked for.
  stopped, \* Whether the index is done offering candidates: a widen request passed `MaxBudget` (no search followed it), or, under the "noWiden" fault, a same-width ask returned nothing new.
  pulled, \* How many index candidates the filter pulled from the scan (the scan's `emitted`).
  pending, \* The candidates pulled but not yet yielded, as a queue in pull order.
  ready, \* Which positions of `pending` have their answer; a later check may answer before an earlier one.
  emitted, \* The candidates the filter has consumed: readable and hidden together.
  delivered, \* The rows the filter let through to the reader.
  yields, \* How many rows the filter has delivered in all, duplicates included.
  fbunread, \* Which collection documents the fallback has not read yet, in storage order.
  readable \* Which documents this reader may read, by similarity rank; chosen in `Init`.

vars == <<phase, budget, stopped, pulled, pending, ready, emitted, delivered, yields, fbunread, readable>>

Rows == 1..N \* The documents, named by similarity rank: 1 is the nearest.
Indexed == 1..IndexSize \* The documents with a vector, so the ones the index can return: the nearest `IndexSize`.
Page == Limit + Offset \* How many readable rows the scan must find.

\* The smaller of two numbers, so the model needs no library operator for it.
MinOf(a, b) == IF a <= b THEN a ELSE b

\* How many candidates the index returns when asked for `b`: all of them if the
\* index holds that many, otherwise its whole contents.
Available(b) == MinOf(b, IndexSize)

\* The widest search the scan will pay for. Asking for more ends the routed
\* phase, as `next_k > MAX_VECTOR_CANDIDATES` does in Rust.
TooWide == stopped

\* The index has nothing left: an ask wider than the index came back short, the
\* scan already saw that asking wider returns no new ids, or the next ask would
\* pass the candidate budget.
Exhausted == budget > IndexSize \/ TooWide

\* The rows delivered to the reader; the page protocol counts this set. For a
\* correct filter it is `{ r \in emitted : r \in readable }`; tracking the
\* delivery itself makes the readable-only invariant below non-tautological.
Accepted == delivered

\* The documents the routed phase produced: the index candidates the scan handed
\* over, nearest first, up to what the last search returned. Rust keeps exactly
\* these in `vector_returned`, and that is what the fallback skips.
Produced == 1..Available(budget)

\* The widths the scan asks the index for: the page, then twice as many each
\* time (`vector_k.saturating_mul(2)` in Rust).
Widths == { Page * (2 ^ i) : i \in 0..MaxBudget }

\* The widest search the scan can pay for by doubling from the page, or none
\* when even the first ask passes the candidate budget.
Widest ==
  IF Page > MaxBudget THEN 0
  ELSE CHOOSE w \in Widths : w <= MaxBudget /\ \A v \in Widths : v <= MaxBudget => v <= w

\* What the index can return within the candidate budget, at the widest search
\* the scan can reach.
Returnable == 1..Available(Widest)

\* Everything the model keeps has its declared type. The queue never holds more
\* than the in-flight window.
TypeOK ==
  /\ phase \in {"route", "fallback", "done"}
  /\ budget \in 0..(MaxBudget + 2)
  /\ stopped \in BOOLEAN
  /\ pulled \in 0..N
  /\ pending \in Seq(Rows)
  /\ Len(pending) <= Width
  /\ ready \subseteq 1..Len(pending)
  /\ emitted \subseteq Rows
  /\ delivered \subseteq Rows
  /\ yields \in 0..(2 * N)
  /\ fbunread \subseteq Rows
  /\ readable \subseteq Rows

\* Whether the routed page still owes rows. Counting what the read check let
\* through is the correct rule; counting what the scan emitted is the bug the
\* "countEmitted" fault plants, which stops the scan while hidden rows still
\* fill the page.
PageShort ==
  IF Fault = "countEmitted"
  THEN Cardinality(emitted) < Page
  ELSE Cardinality(Accepted) < Page

\* Whether the filter may pull one more row. With nothing in flight there is
\* nothing to wait for, so it pulls. Otherwise it pulls only while the rows
\* already in flight could not fill the page even if every one of them passes:
\* one more row would be past the page. The "noPullRule" fault is the old loop,
\* which pulls whenever the window has room.
MayPull ==
  \/ Fault = "noPullRule"
  \/ phase = "fallback"
  \/ Len(pending) = 0
  \/ Cardinality(Accepted) + Len(pending) < Page

\* The filter may hand one more row to a check: only within the window, and
\* only while one more row can still fill the page.
HasRoom ==
  /\ Len(pending) < Width \* Only within the in-flight window.
  /\ MayPull \* Only while one more row can still fill the page.

\* The filter pulls the next-nearest index candidate and queues its check. Only
\* a candidate the index was asked for, and only while the page is short: once
\* the rows that cleared the checks fill it, `ScanNode::next` stops the stream
\* (`routed_page_is_full`) instead of pulling the rest of the batch. The
\* "noPageStop" fault pulls on.
PullRoute ==
  /\ phase = "route" \* Only while reading the index.
  /\ (Fault = "noPageStop" \/ PageShort) \* Not once the page is full.
  /\ pulled < Available(budget) \* Only a candidate the index returned.
  /\ HasRoom
  /\ pending' = Append(pending, pulled + 1) \* Hand the next-nearest rank over.
  /\ pulled' = pulled + 1 \* It has been handed over once.
  /\ UNCHANGED <<phase, budget, stopped, ready, emitted, delivered, yields, fbunread, readable>>

\* A check computes its answer. Any queued check may finish at any time: a later
\* one may answer before an earlier one, exactly as an async check can. Its
\* answer waits in place, at its own queue position.
Decide ==
  /\ Len(pending) > 0 \* Only a queued check can answer.
  /\ \E i \in 1..Len(pending) : ready' = ready \cup {i} \* This queued row's check now has its answer.
  /\ UNCHANGED <<phase, budget, stopped, pulled, pending, emitted, delivered, yields, fbunread, readable>>

\* Whether the head row's check lets it through to the reader. The
\* "deliverHidden" fault plants a filter that delivers a denied row.
Delivers(row) == Fault = "deliverHidden" \/ row \in readable

\* The filter yields the answer at the head of the queue and moves on, which is
\* the only way a row reaches the page. A later row that already answered
\* cannot overtake it, which is `FuturesOrdered`: the checks finish out of
\* order, the rows come out in order.
Consume ==
  /\ Len(pending) > 0 \* There is a row to yield.
  /\ 1 \in ready \* The head's check has answered; the ones behind it wait.
  /\ emitted' = emitted \cup {Head(pending)} \* It has been consumed.
  /\ delivered' = IF Delivers(Head(pending)) THEN delivered \cup {Head(pending)} ELSE delivered
  /\ yields' = IF Delivers(Head(pending)) THEN yields + 1 ELSE yields \* A delivered row counts once, duplicate deliveries included.
  /\ pending' = Tail(pending) \* The queue moves on; positions shift down by one.
  /\ ready' = { i - 1 : i \in ready \ {1} } \* Every remaining answer moves down with its row.
  /\ UNCHANGED <<phase, budget, stopped, pulled, fbunread, readable>>

\* The index stream ran dry and the page is short: ask for twice as many. The
\* pull that found the dry stream was allowed by `HasRoom`, so the short page is
\* real, not a page whose in-flight rows are still to arrive.
Widen ==
  /\ phase = "route" \* Only while reading the index.
  /\ pulled = Available(budget) \* The current index stream is drained.
  /\ ~Exhausted \* The index has more to offer.
  /\ HasRoom \* The filter pulled, and one more row could still fill the page.
  /\ PageShort \* The reader's page is still short.
  /\ IF 2 * budget <= MaxBudget \* The next ask is within the candidate budget.
     THEN IF Fault = "noWiden"
          \* The fault asks for the same width again. The search returns only ids
          \* the scan has seen, so nothing is new and the scan marks the index
          \* exhausted (`fresh.is_empty()` in Rust) with the budget unchanged.
          THEN /\ budget' = budget
               /\ stopped' = TRUE
          ELSE /\ budget' = 2 * budget \* Ask for twice as many.
               /\ stopped' = stopped
     ELSE /\ budget' = budget \* The refused ask returns no candidates.
          /\ stopped' = TRUE \* Mark exhaustion without expanding the last successful width.
  /\ UNCHANGED <<phase, pulled, pending, ready, emitted, delivered, yields, fbunread, readable>>

\* The index has nothing more and the page is short: read the collection. The
\* page target is dropped here, so `MayPull` no longer caps the check window.
Fallback ==
  /\ phase = "route" \* The routed phase is over.
  /\ pulled = Available(budget) \* Its index stream is drained.
  /\ Exhausted \* The index cannot offer more.
  /\ HasRoom \* The filter pulled, and one more row could still fill the page: so it is not there.
  /\ PageShort \* The reader's page is still short.
  /\ phase' = "fallback"
  /\ fbunread' = Rows \* Start the collection read with every document unread.
  /\ UNCHANGED <<budget, stopped, pulled, pending, ready, emitted, delivered, yields, readable>>

\* One step of the collection read, in storage order: it hands over any document
\* it has not read yet, in any order. A document the routed phase already
\* produced (it was one of the candidates the index returned and the scan handed
\* over, Rust's `vector_returned`) is skipped, so it cannot be yielded twice;
\* the "noDedup" fault plants the version that hands it over again. A document
\* outside the index, or one the index never returned within the budget, is a
\* row the routed phase never produced, so the fallback genuinely supplies it.
PullFallback ==
  /\ phase = "fallback"
  /\ \E next \in fbunread : \* Some document is still unread.
       /\ fbunread' = fbunread \ {next} \* It is read now.
       /\ IF next \in Produced /\ Fault # "noDedup" \* The routed phase already produced this rank.
          THEN pending' = pending \* The correct scan skips it, so nothing can repeat.
          ELSE /\ HasRoom \* A row the page may need can be handed over.
               /\ pending' = Append(pending, next)
  /\ UNCHANGED <<phase, budget, stopped, pulled, ready, emitted, delivered, yields, readable>>

\* The routed page is full, so the scan stops without reading the collection or
\* the rest of the current batch: the rows it needs are all candidates already
\* handed over, and every later candidate is farther than the page's rows.
\* `ScanNode::next` ends the stream as soon as the accepted count reaches `k`.
FinishRoute ==
  /\ phase = "route"
  /\ ~PageShort \* The page is full.
  /\ pending = <<>> \* Nothing was handed over and left undecided.
  /\ phase' = "done"
  /\ UNCHANGED <<budget, stopped, pulled, pending, ready, emitted, delivered, yields, fbunread, readable>>

\* The collection read reached its last document and every handed-over row has
\* been decided: a row still in flight could be one page row the reader is owed,
\* and a document still unread could still be one. So the read goes to the end;
\* it does not stop early because the page already looks full.
FinishFallback ==
  /\ phase = "fallback"
  /\ (Fault = "finishEarly" \/ fbunread = {}) \* Every document has been read, unless the finishEarly fault stops short.
  /\ (Fault = "finishEarly" \/ pending = <<>>) \* Nothing was handed over and left undecided.
  /\ phase' = "done"
  /\ UNCHANGED <<budget, stopped, pulled, pending, ready, emitted, delivered, yields, fbunread, readable>>

Next ==
  \/ PullRoute \/ Decide \/ Consume \/ Widen \/ Fallback \/ PullFallback
  \/ FinishRoute \/ FinishFallback

\* The reader starts with nothing read, asking for its page size, and the
\* documents it may read are whatever they turn out to be: every subset is an
\* initial state, so the model covers a reader who sees everything, nothing, or
\* anything between.
Init ==
  /\ phase = "route"
  /\ budget = (IF Page > MaxBudget THEN 0 ELSE Page) \* The first search asks for exactly the page (`route.k`) unless it passes the budget, which refuses the search.
  /\ stopped = (Page > MaxBudget) \* A first ask past the candidate budget performs no search.
  /\ pulled = 0
  /\ pending = <<>> \* Nothing in flight.
  /\ ready = {} \* No answer yet.
  /\ emitted = {} \* Nothing consumed yet.
  /\ delivered = {} \* Nothing delivered yet.
  /\ yields = 0
  /\ fbunread = {} \* No collection read yet.
  /\ readable \in SUBSET Rows \* Which documents this reader may read, chosen freely.

\* The page the reader's rows of `S` make: the readable ranks of `S` in rank
\* order, after the offset, `Limit` of them.
PageOf(S) ==
  { r \in S :
      LET seen == Cardinality({ s \in S : s <= r })
      IN seen > Offset /\ seen <= Page }

\* PROMISE: once the scan is done, the page it returned is exactly the page the
\* exhaustive path returns — the top `Limit` readable documents after the offset.
\* A page counted in emitted rows stops early and returns fewer.
PageMatchesExhaustive ==
  phase = "done" => PageOf(Accepted) = PageOf(readable)

\* PROMISE: no document reaches the reader twice. The count of yielded rows
\* equals the number of distinct readable rows emitted; a fallback that does not
\* skip an already-produced document breaks this.
NoRowTwice ==
  yields = Cardinality(Accepted)

\* PROMISE: a yield is a readable row. Nothing the filter handed over was
\* unreadable.
AcceptedIsReadable ==
  Accepted \subseteq readable

\* PROMISE: a finished scan handed over every row of the reader's page. The
\* top `Offset + Limit` readable documents all reached the reader, so none was
\* dropped anywhere in the scan.
PageRowsEmitted ==
  phase = "done" => PageOf(readable) \subseteq delivered

\* PROMISE: the fallback opens only when the readable documents the index could
\* return — at the widest search the candidate budget allows — are fewer than the
\* page, so the index truly could not fill it. A filter that pulls past the page
\* plants the bug this names: it exhausted the index while the page's readable
\* rows were all still in flight. A scan that never widens plants it too: it
\* gives up on the index at the first width though a wider one would have filled
\* the page.
NoNeedlessFallback ==
  phase = "fallback" => Cardinality(readable \cap Returnable) < Page

\* PROMISE: once the readable rows fill the page the routed scan pulls no more
\* candidates. A later candidate is farther than the page's rows, so its read
\* check would be work (and a trace in explain) for nothing. The "noPageStop"
\* fault drains the batch's tail anyway.
NoPullPastFullPage ==
  [][(phase = "route" /\ ~PageShort) => pulled' = pulled]_vars

\* PROMISE: the scan always finishes. With every check eventually answering and
\* the index and collection finite, the page is reached rather than waited on.
EventuallyDone == <>(phase = "done")

\* Fair scheduling: the filter keeps pulling and the checks keep answering, the
\* index keeps widening or the fallback starts, the collection read keeps going,
\* and a completed phase is closed. Under these, the scan always finishes.
Spec ==
  Init /\ [][Next]_vars
  /\ SF_vars(PullRoute \/ Decide \/ Consume)
  /\ SF_vars(Widen \/ Fallback)
  /\ SF_vars(PullFallback)
  /\ SF_vars(FinishRoute \/ FinishFallback)
=============================================================================
