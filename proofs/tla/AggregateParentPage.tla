---- MODULE AggregateParentPage ----
\* Authors A, B and C have one, two and three books. A planner may page an
\* already final list. When the runner still has to filter authors by count,
\* it must get every candidate and page the matches once, in the final order.
\* Rust: crates/engine/query/src/runner/query/nested.rs execute_nested_select_with_planner, apply_parent_page, order_parents
\* Rust: crates/engine/query/src/runner/query/relation_aggregate.rs aggregate_alias_filter, compute_relation_aggregates
EXTENDS Naturals, Sequences                         \* Use row positions and ordered lists.
CONSTANT Bug                                       \* Each red run changes one decision.
VARIABLES kind, bound, desc, mixed, skip, cap, step, rows  \* Query arguments, execution stage and current rows.
vars == <<kind, bound, desc, mixed, skip, cap, step, rows>> \* A finished read may stand still.
args == <<kind, bound, desc, mixed, skip, cap>>             \* No stage changes the request.
Authors == <<1, 2, 3>>                             \* Each author's count identifies it uniquely.
Matches(rs) == SelectSeq(rs, LAMBDA n : n > bound) \* Keep just the counts above the requested threshold.
\* Authors 1 and 2 share publisher A. Author 3 has publisher B.
Ordered(rs) == LET ranked == IF desc THEN [i \in 1..Len(rs) |-> rs[Len(rs) + 1 - i]] ELSE rs  \* Highest count first if requested.
               IN IF mixed /\ Bug # "DropPublisher"  \* When publisher is primary, keep counts in descending order within each publisher.
                  THEN SelectSeq(ranked, LAMBDA n : n < 3) \o SelectSeq(ranked, LAMBDA n : n = 3)  \* A then B.
                  ELSE ranked  \* A faulty sort can accidentally compare counts alone.
Late == kind = "alias"                             \* Only this case has a predicate after the plan.
HasFilter == kind # "plain" \/ Bug = "WrongOwner"   \* A selected count by itself does not delay paging.
NamesCount == kind # "otherAlias" \/ Bug = "AnyAlias" \* A filter on another output is not the count predicate.
PerRow == /\ kind # "simple" \/ Bug = "EmptyHost"  \* A target without a host is not evaluated per author.
          /\ kind # "groupTarget" \/ Bug = "GroupTarget" \* GROUP values also belong to the plan.
PageRequested == \/ skip > 0 /\ Bug # "IgnoreOffsetOnly" \* An offset alone needs the matches too.
                 \/ cap > 0 /\ Bug # "IgnoreLimitOnly" \* A positive limit alone can hide later matches.
Defer == /\ HasFilter /\ NamesCount /\ PerRow      \* Only the predicate on the computed count waits.
         /\ kind # "group" \/ Bug = "TakeGroup"    \* Group plans already apply their filter.
         /\ kind # "cursor" \/ Bug = "TakeCursor"  \* The cursor owns its page and page information.
         /\ PageRequested /\ Bug # "EarlyPage"     \* Never slice before the predicate.
Final == IF Late THEN Matches(IF mixed THEN <<2,1,3>> ELSE IF desc THEN <<3,2,1>> ELSE Authors)  \* List the expected priority independently.
         ELSE Authors \* Other plans start with their own final input.
Ranks == SelectSeq([i \in 1..Len(Final) |-> i],    \* Count positions in the unpaged answer, not in the scan.
    LAMBDA i : i > skip /\ (cap = 0 \/ i <= skip + cap)) \* Zero leaves every remaining position eligible.
Expected == [i \in 1..Len(Ranks) |-> Final[Ranks[i]]] \* Look up just the requested ranks.
Start(rs) == IF skip < Len(rs) \/ Bug = "Unclamped" THEN skip ELSE Len(rs) \* Drain at most the whole list.
Page(rs) ==                                        \* Truncate the tail and then drain the prefix.
    LET start == Start(rs)                         \* A short result may end before the requested offset.
        stop == IF cap = 0 /\ Bug # "ZeroEmpty" THEN Len(rs) \* A zero cap means no limit.
                ELSE IF start + cap < Len(rs) /\ Bug # "NoLimit" THEN start + cap ELSE Len(rs) \* A positive cap bounds the page.
    IN SubSeq(rs, IF Bug = "NoOffset" THEN 1 ELSE start + 1, stop) \* The first survivor follows the offset.
Init == /\ kind \in {"alias", "plain", "otherAlias", "simple", "groupTarget", "group", "cursor"} \* Vary one reason to leave paging in the plan.
        /\ bound \in 0..3                          \* All, some, or no authors qualify.
        /\ desc \in BOOLEAN                        \* The count can also determine the final order.
        /\ mixed \in (IF Late /\ desc THEN BOOLEAN ELSE {FALSE})  \* Try publisher first, then use count to break ties.
        /\ skip \in 0..4                           \* Include offsets past the end.
        /\ cap \in 0..3                            \* Zero also models an omitted cap.
        /\ step = "plan"                          \* Begin before the planner chooses a page.
        /\ rows = Authors                         \* Give it all the candidates.
Plan == /\ step = "plan"                          \* The planner runs first.
        /\ rows' = IF Defer THEN rows ELSE Page(rows) \* Without deferral a discarded author cannot come back.
        /\ step' = "filter"                       \* Next evaluate any aggregate predicate.
        /\ UNCHANGED args                         \* Keep the query intact.
Filter == /\ step = "filter"                      \* Counts are available now.
          /\ rows' = IF Late /\ Bug # "NoFilter" THEN Matches(rows) ELSE rows \* Reject nonmatches before paging.
          /\ step' = "finish"                     \* The runner can now sort and page.
          /\ UNCHANGED args                       \* Keep the query intact.
Finish == /\ step = "finish"                      \* Deliver the final result once.
          /\ rows' = IF ~Defer THEN IF Late THEN Ordered(rows) ELSE rows \* Unpaged matches still need the final sort.
                     ELSE IF Bug = "NoPage" THEN Ordered(rows) \* Forget to restore the requested page.
                     ELSE IF Bug = "BeforeOrder" THEN Ordered(Page(rows)) \* Plant the wrong sort position.
                     ELSE Page(Ordered(rows))     \* Slice only after all ordering is final.
          /\ step' = "done"                       \* No more processing changes parent membership.
          /\ UNCHANGED args                       \* Keep the query intact.
Next == Plan \/ Filter \/ Finish                    \* Move through those stages in order.
Spec == Init /\ [][Next]_vars                     \* Explore every request and its steps.
\* Ordinary, grouped and cursor plans never lose their own page to post-processing.
PlanOwnsPage == step = "filter" /\ ~Late => rows = Expected \* Check immediately after the plan.
\* A deferred predicate always receives every candidate, including later matches.
AllCandidates == step = "filter" /\ Late => rows = Authors \* No early offset or cap.
\* The prefix to drain must always fit, even if no author qualified.
DrainFits == step = "finish" /\ Defer => Start(rows) <= Len(rows) \* An out-of-range drain would panic.
\* A rejected author cannot use the first page's only slot.
FirstMatch == step = "done" /\ Late /\ bound = 1 /\ ~desc /\ skip = 0 /\ cap = 1 => rows = <<2>> \* B wins when A fails.
\* Every delivered row has the right rank among the final matches, with none missing.
ExactPage == step = "done" => rows = Expected     \* Compare ordered lists, not only lengths.
====
