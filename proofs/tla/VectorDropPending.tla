---- MODULE VectorDropPending ----
\* A dropped vector build leaves two piles to clear: ordinary keys (nodes,
\* metadata and all auxiliary kinds) and pending updates in an append log.
\* A worker spends one page on the first pile and then the second. It keeps
\* its place between pages. It may delete log rows, but never the log head
\* or anything belonging to another index. A full clear takes the same pages
\* inside one transaction rather than saving a bookmark between transactions.
\*
\* Rust: crates/database/db/src/index/vector/store/kv.rs KvNodeStore::page,
\* KvNodeStore::remove_page and KvNodeStore::clear; public CollectionIndex
\* implementations in crates/database/db/src/index/vector/index.rs
\* VectorIndex::remove_page and VectorIndex::remove_all; the vector arm of
\* IndexType::remove_page and crates/database/db/src/index/drop.rs DropPage::run.
\* DropPage's ordinary deferred tail is empty for a vector build. Its
\* past_entries check (index/deferred/cleanup.rs) does not recognize the
\* separate /vplog/ cursor; on a short vector page the empty tail replaces
\* the result with (0, None).
\*
\* A step models a successful page, with its deletions and any saved cursor
\* together. It assumes stable keyspaces and ordered, transaction-visible
\* scans. It does not model byte encodings, appends/drains racing a drop,
\* storage failures, retry/lease mechanics, or an ordinary deferred drop.
EXTENDS Integers, FiniteSets  \* Count keys and describe inclusive log runs.

CONSTANT Bug  \* Each RED plants one mistake; GREEN uses "none".
VARIABLE s     \* The two piles, their neighbor, and the worker's progress.

EpochSlots == 1..3       \* Ranks in the ordinary epoch prefix's byte order.
LogSlots == {1, 2, 4, 7} \* Adjacent rows and holes in position order.
Head == 7                \* Last reserved position, independent of which rows remain.
Other == [epoch |-> EpochSlots, rows |-> LogSlots, head |-> Head]  \* Another index, with overlapping local ranks.
NoKey == <<"none", 0>>  \* No bookmark has been returned yet.

\* A fresh batch has no selected keys, deletions or reported work.
EmptyPage == [cap |-> 0, cost |-> 0, count |-> 0, gone |-> 0,
              picked |-> {}, positions |-> {}, last |-> NoKey, actualLast |-> NoKey]

\* Choose any stored subsets, including an empty pile or a log with holes.
Init ==
  \E epoch \in SUBSET EpochSlots, rows \in SUBSET LogSlots :  \* Existing stored keys.
    \E caller \in {"page", "drop", "clear"} :               \* The public page, DropPage driver, or remove_all loop.
      \E size \in (IF caller = "page" THEN 0..3 ELSE IF caller = "clear" THEN 1..3 ELSE {1}) :
        \* A public request may be zero; clear fixes a positive batch; drop chooses its size per turn.
        s = [epoch |-> epoch, rows |-> rows, head |-> Head, other |-> Other,
             original |-> [epoch |-> epoch, rows |-> rows],     \* Keep the starting piles to check order.
             caller |-> caller, size |-> size,                 \* Keep the chosen driver and fixed size.
             after |-> NoKey, done |-> FALSE, page |-> EmptyPage]  \* Start before the first key.

\* A public request for zero still removes a one-key page.
Positive(n) == IF n = 0 THEN 1 ELSE n

\* A page takes the first n keys in that pile's order, not n key positions.
First(keys, n) == {k \in keys : Cardinality({earlier \in keys : earlier < k}) < n}

\* Nonempty ordered sets have a first and last key, used for runs and cursors.
Lowest(keys) == CHOOSE k \in keys : \A other \in keys : k <= other
Highest(keys) == CHOOSE k \in keys : \A other \in keys : other <= k

\* Build maximal runs as in KvNodeStore: start after a gap and stop before the next gap.
Through(first, keys) ==
  CHOOSE last \in keys : last >= first /\ (first..last) \subseteq keys /\ last + 1 \notin keys

\* Count every position regolith is asked to truncate, even a missing row.
Truncated(keys) ==
  IF keys = {} THEN {}  \* An empty scan issues no truncations.
  ELSE IF Bug = "sparse span" THEN Lowest(keys)..Highest(keys)  \* The mutant uses one range across the holes.
  ELSE UNION {first..Through(first, keys) : first \in {p \in keys : p - 1 \notin keys}}

\* The bookmark names the last log key if one was picked, otherwise the last epoch key.
LastKey(epoch, rows) ==
  IF rows # {} THEN <<"log", Highest(rows)>>
  ELSE IF epoch # {} THEN <<"epoch", Highest(epoch)>>
  ELSE NoKey

\* Run one page, then let its caller consume the count and bookmark.
Turn(request) ==
  /\ ~s.done  \* The caller stops after the first short page.
  /\ LET cap == IF Bug = "zero cap" THEN request ELSE Positive(request)
         inLog == s.after[1] = "log"  \* A bookmark in /vplog/ resumes only that log.
         past == s.caller = "drop" /\ Bug = "route log to tail" /\ inLog
           \* Only the mutant sends a vector log bookmark to the ordinary deferred tail.
         epoch == IF past \/ inLog \/ (Bug = "log first" /\ s.rows # {}) THEN {}
                  ELSE First({k \in s.epoch : k > s.after[2]}, cap)
           \* Start strictly after the epoch bookmark; the fresh bookmark is below all ranks.
         room == cap - Cardinality(epoch)  \* Only unspent room belongs to the log.
         wrongPrefix == Bug = "pass epoch bookmark" /\ s.after[1] = "epoch"
           \* The epoch's integer tag sorts after /vplog/: that foreign scan start hides every log row.
         rows == IF past \/ room = 0 \/ Bug = "skip log" \/ wrongPrefix THEN {}
                 ELSE First({p \in s.rows : ~inLog \/ p > s.after[2]},
                            IF Bug = "double spend" THEN cap ELSE room)
           \* The fixed scan resets the bound when switching from epoch keys to log rows.
         positions == Truncated(rows)  \* Issue inclusive truncations only for the selected runs.
         gone == s.rows \cap positions  \* The actual rows removed; holes are not stored rows.
         count == Cardinality(rows) + (IF Bug = "log only count" /\ rows # {} THEN 0 ELSE Cardinality(epoch))
           \* Report the number of keys yielded by both scans, not the width of a log span.
         last == IF Bug = "cursor too far" /\ rows # {} THEN <<"log", Highest(rows) + 1>> ELSE LastKey(epoch, rows)
           \* Return the last key actually removed, not a guessed next position.
         useTail == s.caller = "drop" /\ count < request
           \* DropPage calls the ordinary deferred tail on a short vector page, and that tail is empty.
         outputCount == IF useTail THEN 0 ELSE count
         outputLast == IF useTail THEN NoKey ELSE last
         stop == CASE s.caller = "clear" /\ Bug = "clear stops on full" -> outputCount <= request
                   [] s.caller = "clear" /\ Bug = "clear retries empty" -> 0 < outputCount /\ outputCount < request
                   [] OTHER -> outputCount < Positive(request)
           \* Clear and drop use a positive size; the public page driver uses the normalized size.
           \* The empty-batch mutant omits the stop after an exactly full final batch.
     IN s' = [s EXCEPT
        !.epoch = @ \ epoch,                  \* Delete ordinary keys through the epoch prefix.
        !.rows = @ \ positions,               \* Truncate the selected pending runs through their log.
        !.head = IF Bug = "rewind head" /\ rows # {} THEN 0 ELSE @,  \* Only the mutant rewinds the head.
        !.other.rows = IF Bug = "wrong index" THEN @ \ positions ELSE @,  \* Only the mutant hits the neighbor's log.
        !.after = IF outputLast = NoKey \/ (stop /\ s.caller # "drop") THEN @ ELSE outputLast,
          \* Clear and the test page driver stop before advancing; drop saves any returned key.
        !.done = stop,                        \* No further pages are taken after a short result.
        !.page = [cap |-> Positive(request), cost |-> Cardinality(epoch) + Cardinality(positions),
                  count |-> count, gone |-> Cardinality(epoch) + Cardinality(gone),
                  picked |-> rows, positions |-> positions, last |-> last, actualLast |-> LastKey(epoch, gone)]]
        \* Keep evidence of this page to check the cost, actual deletions and result.

\* A drop may change size between pages; a clear keeps the same batch size.
Next == \E request \in (IF s.caller = "drop" THEN 1..3 ELSE {s.size}) : Turn(request)

\* Start at the beginning and keep taking enabled pages until the caller stops.
Spec == Init /\ [][Next]_s /\ WF_s(Next)

\* One page's ordinary deletes and log truncation positions fit one shared cap.
INV_OneCap == s.page.cost <= s.page.cap

\* The public page reports exactly how many stored keys it removed.
INV_ExactCount == s.page.count = s.page.gone

\* Removed keys are an ordered prefix of each pile; no log key goes while an epoch key is left.
INV_OrderedPrefix ==
  LET epoch == s.original.epoch \ s.epoch  \* Ordinary keys removed so far.
      rows == s.original.rows \ s.rows     \* Pending keys removed so far.
  IN /\ epoch = First(s.original.epoch, Cardinality(epoch))
     /\ rows = First(s.original.rows, Cardinality(rows))
     /\ rows # {} => s.epoch = {}

\* The returned bookmark names the last key removed and never skips a live key on resume.
INV_CursorResumes ==
  /\ s.page.last = s.page.actualLast  \* Check the vector page result even if DropPage replaces it.
  /\ s.after[1] = "epoch" => \A k \in s.epoch : k > s.after[2]
  /\ s.after[1] = "log" => s.epoch = {} /\ \A p \in s.rows : p > s.after[2]

\* The truncation runs include exactly the picked rows, without any hole positions.
INV_SparseRuns == s.page.positions = s.page.picked

\* Clearing rows never rewinds or removes the append head, or touches the neighbor's build.
INV_KeepHead == s.head = Head
INV_KeepOtherIndex == s.other = Other

\* The last page leaves no ordinary keys or pending rows in the target build.
INV_DoneClean == s.done => s.epoch = {} /\ s.rows = {}

\* Every page that asks for another page removed at least one key.
INV_ContinuesWithWork == s.page.cap # 0 /\ ~s.done => s.page.gone > 0

\* A worker that keeps taking page turns eventually stops.
PROP_Finishes == <>s.done
====
