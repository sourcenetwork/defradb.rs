---- MODULE ChunkPassages ----
\* The story: a reader asks for the k passages nearest to a query vector. A
\* passage is a chunk document. The read check decides, chunk by chunk, whether
\* the reader may see it: its article is live and readable, the article's text
\* still lists the chunk, the app lets the reader see it, and of several copies
\* of one chunk only one is shown. `ChunkRead.tla` says what that check must
\* decide. This model takes its verdict as given and asks how a page of k is
\* filled.
\*
\* The slow way checks every chunk, scores the ones that pass and sorts them.
\* The fast way asks the vector index for the k nearest chunks, puts each
\* through the same check, and asks for twice as many while fewer than k pass.
\* An approximate index may find a nearer chunk only once it is asked for more,
\* so every chunk of a wider search competes with those found before, and the
\* best k stay.
\* It gives up when asking again would pass the budget, when the index returns
\* nothing new, or when it returns fewer chunks than asked for. Then it drops
\* what it found and takes the slow way.
\*
\* The index holds no chunk without a vector. Such a chunk scores null, which
\* sorts after every score, so it is only ever shown on a page the other chunks
\* can't fill, and the slow way fills that page.
\*
\* A query reads one snapshot, so the library below never changes while a query
\* runs. What a revoke or an edit between two queries may do is ChunkRead's job.
\*
\* What must never happen:
\*   - a page shows a chunk the check refuses (INV_OnlyAdmitted);
\*   - a page shows a chunk twice (INV_NoRowTwice);
\*   - a page shows a chunk with another chunk's score (INV_OwnScore);
\*   - a page is short while the reader may see more chunks (INV_FullPage);
\*   - with an exact index, a page differs from the slow way's, the order of
\*     equal scores included (INV_AnswerIsExhaustive);
\*   - a page the index filled leaves out a chunk it returned that is nearer
\*     than one on the page (INV_BestOfReturned);
\*   - the search asks the index for more chunks than the budget (INV_WidthInBudget);
\*   - where read rules apply, the explain counts tell more than the rows
\*     the reader was shown (INV_ReportsOnlyShown).
\*
\* Code it models:
\*   crates/engine/query/src/plan/chunk_similarity/widen.rs Widening::run (the widths, the budget, the three ways to give up)
\*   crates/engine/query/src/plan/chunk_similarity/passages.rs Passages::take (the check per candidate, in the
\*                                          index's order, the best k kept), Passages::every_chunk (the slow way),
\*                                          ChunkPassageScanNode::init, ChunkPassageScanNode::report (the counts)
\*   crates/engine/query/src/plan/chunk_similarity/nearest.rs Nearest (the best k kept)
\*   crates/engine/query/src/plan/chunk_read.rs ChunkReadCheck::allows (the verdict), ChunkReadCheck::has_rules
\*   crates/engine/query/src/planner/chunk_passage.rs Planner::passage_route_scan (the scan and its check)
\*   crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info (which queries take the fast way)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  N,                 \* how many chunks are stored; a chunk's number is its short ID
  Budget,            \* the most chunks one search may ask for
  Exact,             \* TRUE: the index returns the true nearest chunks; FALSE: it may miss any of them
  Late,              \* TRUE: an approximate index may find a chunk only once it is asked for more than k
  GateCandidates,    \* TRUE: each chunk the index returns is checked (the guard)
  GateFallback,      \* TRUE: each chunk the slow way reads is checked (the guard)
  CountsAdmitted,    \* TRUE: the search stops at k chunks that passed, not k it read (the guard)
  NearestFirst,      \* TRUE: the search takes a batch in the index's order (the guard)
  UsesBudget,        \* TRUE: a search wider than the budget never runs (the guard)
  FallsBack,         \* TRUE: a search that gave up takes the slow way (the guard)
  StartsOver,        \* TRUE: the slow way drops what the search found (the guard)
  KeepsBest,         \* TRUE: the slow way keeps the best k, not the first k (the guard)
  MergesRounds,      \* TRUE: a wider search's chunks compete with those found before (the guard)
  OwnScore,          \* TRUE: a refused copy is dropped, never swapped for the shown one (the guard)
  HidesCounts        \* TRUE: under read rules the counts come from the shown rows (the guard)

\* There are chunks, and at least one may be asked for.
ASSUME N \in Nat \ {0} /\ Budget \in Nat \ {0}
\* Every switch is yes-or-no.
ASSUME {Exact, Late, MergesRounds, GateCandidates, GateFallback, CountsAdmitted, NearestFirst,
        UsesBudget, FallsBack, StartsOver, KeepsBest, OwnScore, HidesCounts} \subseteq BOOLEAN

\* An exact index finds every chunk at once.
ASSUME Exact => ~Late

\* The stored chunks, by short ID.
Chunks == 1..N

VARIABLES
  scores,    \* each chunk's score: larger is nearer, 0 when it has no vector
  passes,    \* the chunks that pass every check but the copy one
  copied,    \* whether chunk 2 is a copy of chunk 1, which is the one shown
  missed,    \* the chunks an approximate index never returns
  late,      \* the chunks an approximate index returns only when asked for more than k
  k,         \* how many rows the page needs
  ruled,     \* whether read rules apply to the article or its chunks
  phase,     \* "search", "fallback" or "done"
  width,     \* how many chunks the next search asks for
  widest,    \* the most chunks any search asked for
  searches,  \* how many searches ran
  read,      \* how many chunks were read
  seen,      \* the chunks the index returned so far
  rows,      \* the rows the scan holds, in the order it hands them up
  gaveUp     \* why the search gave up, or "no"

\* All the variables, for stuttering steps.
vars == <<scores, passes, copied, missed, late, k, ruled, phase, width, widest, searches, read, seen, rows, gaveUp>>

\* The library and the question, which no step changes.
fixed == <<scores, passes, copied, missed, late, k, ruled>>

\* The copy of chunk c a reader is shown.
Shown(c) == IF copied /\ c = 2 THEN 1 ELSE c

\* The read check: the chunk passes, and it is the copy that is shown.
Admitted(c) == c \in passes /\ Shown(c) = c

\* Whether chunk a comes before chunk b: nearer, or as near with the smaller short ID.
Before(a, b) == scores[a] > scores[b] \/ (scores[a] = scores[b] /\ a < b)

\* The chunks of S as a list, in that order.
Ranked(S) ==
  [i \in 1..Cardinality(S) |->
     CHOOSE c \in S : Cardinality({d \in S : Before(d, c)}) = i - 1]

\* The chunks of S as a list by short ID, the order a full scan reads them in.
InScanOrder(S) ==
  [i \in 1..Cardinality(S) |-> CHOOSE c \in S : Cardinality({d \in S : d < c}) = i - 1]

\* The first n items of list s, or all of it when it is shorter.
Take(s, n) == SubSeq(s, 1, IF Len(s) < n THEN Len(s) ELSE n)

\* The set of the items of a list.
Items(s) == {s[i] : i \in 1..Len(s)}

\* The chunks the index can return when asked for `w`: those with a vector it
\* does not miss, the late ones only when that is more than k.
Indexed(w) == {c \in Chunks : scores[c] > 0 /\ c \notin missed /\ (c \in late => w > k)}

\* The `w` nearest chunks the index returns, nearest first.
Nearest(w) == Take(Ranked(Indexed(w)), w)

\* A row: a chunk with the score the page shows for it.
Row(c) == [id |-> c, score |-> scores[c]]

\* The rows of a list of chunks.
Rows(s) == [i \in 1..Len(s) |-> Row(s[i])]

\* Whether the search takes candidate c. Without the guard it takes any.
Takes(c) == GateCandidates => Admitted(c)

\* The row a candidate becomes. Without the guard, a copy that is not the one
\* shown becomes a row of the shown copy, still with the candidate's score.
RowOf(c) == IF OwnScore THEN Row(c) ELSE [id |-> Shown(c), score |-> scores[c]]

\* The candidates of a list the search keeps: those it takes, and without the
\* guard also refused copies whose shown copy passes.
Keeps(c) == Takes(c) \/ (~OwnScore /\ Shown(c) # c /\ Shown(c) \in passes)

\* The kept candidates of list s, in order.
Kept(s) == SelectSeq(s, Keeps)

\* The rows of a list of kept candidates.
KeptRows(s) == [i \in 1..Len(s) |-> RowOf(s[i])]

\* A list turned around, farthest first.
Reversed(s) == [i \in 1..Len(s) |-> s[Len(s) + 1 - i]]

\* The rows sorted as the order node sorts them: best score first, equal scores
\* keeping the order they came in.
Sorted(r) ==
  LET ahead(i, j) == r[i].score > r[j].score \/ (r[i].score = r[j].score /\ i < j)
      at(p) == CHOOSE i \in 1..Len(r) : Cardinality({j \in 1..Len(r) : ahead(j, i)}) = p - 1
  IN [p \in 1..Len(r) |-> r[at(p)]]

\* The page the query answers.
Page == Take(Sorted(rows), k)

\* The slow way's page: every admitted chunk, best first.
Exhaustive == Take(Rows(Ranked({c \in Chunks : Admitted(c)})), k)

\* What execute explain reports: rows read, searches run, and why it gave up.
\* With the guard, read rules leave only what the shown rows tell.
Report ==
  IF HidesCounts /\ ruled
  THEN [docs |-> Len(rows), searches |-> IF rows = <<>> THEN 0 ELSE 1, fallback |-> "no"]
  ELSE [docs |-> read, searches |-> searches, fallback |-> gaveUp]

\* The type of every variable.
TypeOK ==
  /\ scores \in [Chunks -> 0..2]                        \* a score or none
  /\ passes \subseteq Chunks                             \* chunks
  /\ copied \in BOOLEAN /\ ruled \in BOOLEAN              \* two flags
  /\ missed \subseteq Chunks /\ late \subseteq Chunks      \* chunks
  /\ k \in 1..2                                          \* a small page
  /\ phase \in {"search", "fallback", "done"}            \* where the query is
  /\ width \in Nat /\ widest \in Nat                     \* widths
  /\ searches \in Nat /\ read \in Nat                    \* two counts
  /\ seen \subseteq Chunks                               \* chunks
  /\ \A i \in 1..Len(rows) : rows[i].id \in Chunks       \* rows of chunks
  /\ gaveUp \in {"no", "budget", "nothingNew", "ranOut"}  \* a reason or none

\* A query starts on any library. Copies are of one text, so chunk 2 passes
\* only with chunk 1 when it is its copy.
Init ==
  /\ scores \in [Chunks -> 0..2]                        \* any scores
  /\ passes \in SUBSET Chunks                            \* any verdicts
  /\ copied \in BOOLEAN                                  \* a copy or not
  /\ copied => (1 \in passes <=> 2 \in passes)           \* copies share their article's verdict
  /\ missed \in (IF Exact \/ Late THEN {{}} ELSE SUBSET Chunks)  \* an exact index misses none
  /\ late \in (IF Late THEN SUBSET Chunks ELSE {{}})      \* and finds none late
  /\ k \in 1..2                                          \* a small page
  /\ ruled \in BOOLEAN                                   \* read rules or none
  /\ phase = "search"                                    \* the search comes first
  /\ width = k                                           \* asking for as many as the page needs
  /\ widest = 0 /\ searches = 0 /\ read = 0               \* nothing done yet
  /\ seen = {}                                           \* nothing returned
  /\ rows = <<>>                                         \* nothing found
  /\ gaveUp = "no"                                       \* still searching

\* The search gives up for reason `why`: with the guard the slow way comes
\* next, without it the query answers with what it has.
GiveUp(why) ==
  /\ gaveUp' = why                                       \* remember why
  /\ phase' = IF FallsBack THEN "fallback" ELSE "done"    \* the slow way, with the guard

\* Asking again would pass the budget, so the search gives up before it asks.
PastBudget ==
  /\ phase = "search" /\ UsesBudget /\ width > Budget     \* too wide
  /\ GiveUp("budget")                                    \* so stop here
  /\ UNCHANGED <<fixed, width, widest, searches, read, seen, rows>>

\* One search: the nearest `width` chunks, each new one checked, the best k of
\* them and the rows found before kept. Then it ends, gives up, or asks for
\* twice as many.
Search ==
  /\ phase = "search" /\ (UsesBudget => width <= Budget)  \* within the budget
  /\ LET got == Nearest(width)                             \* what the index returns
         fresh == SelectSeq(got, LAMBDA c : c \notin seen)  \* those not returned before
         kept == Kept(IF NearestFirst THEN fresh ELSE Reversed(fresh))  \* those that count, nearest first with the guard
         found == rows \o (IF MergesRounds THEN KeptRows(kept) ELSE KeptRows(Take(kept, k - Len(rows))))  \* without the guard, only as many as still fit
         best == IF MergesRounds THEN Take(Sorted(found), k) ELSE found  \* the best k of all rounds, with the guard
         count == IF CountsAdmitted THEN Len(best) ELSE Cardinality(seen \cup Items(got))  \* what is held against k
     IN /\ searches' = searches + 1                        \* one more search
        /\ widest' = IF width > widest THEN width ELSE widest  \* the widest so far
        /\ seen' = seen \cup Items(got)                     \* remembered
        /\ read' = read + Len(fresh)                        \* each new one is read once
        /\ rows' = best                                     \* the rows so far
        /\ \/ /\ fresh = <<>>                               \* nothing the search had not seen
              /\ GiveUp("nothingNew") /\ width' = width     \* so asking again is pointless
           \/ /\ fresh # <<>> /\ count >= k                 \* the page is full
              /\ phase' = "done" /\ UNCHANGED <<gaveUp, width>>  \* the index answered
           \/ /\ fresh # <<>> /\ count < k /\ Len(got) < width  \* short, and the index has no more
              /\ GiveUp("ranOut") /\ width' = width         \* so give up
           \/ /\ fresh # <<>> /\ count < k /\ Len(got) >= width  \* short, but there may be more
              /\ width' = width * 2 /\ UNCHANGED <<gaveUp, phase>>  \* ask for twice as many
  /\ UNCHANGED fixed

\* The slow way: every chunk, in scan order, checked and scored, the best k kept.
Fallback ==
  /\ phase = "fallback"                                   \* the search gave up
  /\ LET all == SelectSeq(InScanOrder(Chunks), LAMBDA c : GateFallback => Admitted(c))  \* those that pass
         best == IF KeepsBest THEN Take(Sorted(Rows(all)), k) ELSE Take(Rows(all), k)    \* the best k, with the guard
     IN rows' = IF StartsOver THEN best ELSE rows \o best   \* replacing what the search found, with the guard
  /\ read' = read + N                                      \* every chunk is read
  /\ phase' = "done"                                       \* answered
  /\ UNCHANGED <<fixed, width, widest, searches, seen, gaveUp>>

\* Every step the query can take.
Next == PastBudget \/ Search \/ Fallback

\* Start anywhere Init allows and take any steps.
Spec == Init /\ [][Next]_vars

\* Every row of the page passed the read check.
INV_OnlyAdmitted == phase = "done" => \A i \in 1..Len(Page) : Admitted(Page[i].id)

\* No chunk is on the page twice.
INV_NoRowTwice == phase = "done" => Cardinality({Page[i].id : i \in 1..Len(Page)}) = Len(Page)

\* Every row carries its own chunk's score.
INV_OwnScore == phase = "done" => \A i \in 1..Len(Page) : Page[i].score = scores[Page[i].id]

\* A page is short only when the reader may see no more chunks.
INV_FullPage == phase = "done" => Len(Page) >= Len(Exhaustive)

\* With an exact index the page is the slow way's, row by row.
INV_AnswerIsExhaustive == (phase = "done" /\ Exact) => Page = Exhaustive

\* The scores of a list of rows.
ScoresOf(r) == [i \in 1..Len(r) |-> r[i].score]

\* A page the index filled shows the best scores of all the chunks it returned.
INV_BestOfReturned ==
  (phase = "done" /\ gaveUp = "no") =>
    ScoresOf(Page) = ScoresOf(Take(Rows(Ranked({c \in seen : Admitted(c)})), k))

\* No search asked for more chunks than the budget.
INV_WidthInBudget == widest <= Budget

\* Under read rules the counts are what the shown rows alone would give.
INV_ReportsOnlyShown ==
  (phase = "done" /\ ruled) =>
    Report = [docs |-> Len(rows), searches |-> IF rows = <<>> THEN 0 ELSE 1, fallback |-> "no"]
====
