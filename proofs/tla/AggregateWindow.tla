---- MODULE AggregateWindow ----
\* A client asks for a number over some readable books. The runner chooses a
\* direct scan or a planned select. It must not count or sum the wrong books
\* by forgetting a page, or by taking a page before the filter and order.
\* An invalid order through a list must fail rather than silently sum all the rows.
\* Rust: crates/engine/query/src/runner/query/select.rs QueryRunner::execute_select_attempt
\* Rust: crates/engine/query/src/runner/query/aggregate.rs QueryRunner::execute_top_level_aggregate_with_planner
\* Rust: crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info
\* Rust: crates/engine/query/src/planner/builder/scan_setup.rs Planner::build_scan_setup
\* Rust: crates/engine/query/src/planner/joins/mod.rs Planner::apply_joins
\* Rust: crates/engine/query/src/planner/joins/filter_only.rs Planner::apply_filter_only_joins
\* Rust: crates/engine/query/src/planner/joins/sub_joins.rs Planner::apply_relation_sub_joins
\* Rust: crates/engine/query/src/planner/builder/groupby.rs Planner::apply_groupby_ordering_limit
EXTENDS Naturals, Sequences, FiniteSets  \* Count positions in short lists of books.
CONSTANT Bug  \* Each red run breaks one part of the route or the input select.
VARIABLES joined, indexed, exclude, direction, skip, cap, phase, rows  \* Request and current input.
request == <<joined, indexed, exclude, direction, skip, cap>>  \* The selector never changes.
vars == <<request, phase, rows>>  \* The whole run for one selector.
Scan == <<5, 9, 2>>  \* Three readable books in neither ascending nor descending order.
Absent == 4  \* A tag outside the tested limits represents an omitted limit.
Keep(b) == ~exclude \/ b # 9  \* A local field or a joined author can exclude the dearest book.
Init ==  \* Explore plain and joined targets, with and without each window argument.
    /\ joined \in BOOLEAN  \* A join already requires the planner.
    /\ indexed \in BOOLEAN  \* Compare the same input with and without secondary indexes.
    /\ exclude \in BOOLEAN  \* The filter keeps all three books or only two.
    /\ direction \in {"scan", "asc", "desc", "list"}  \* Ordering by a list of children is invalid.
    /\ skip \in 0..3  \* Include an offset beyond the last match.
    /\ cap \in {Absent, 0, 1, 2}  \* Zero means uncapped, not empty.
    /\ phase = "read"  \* Start before filtering.
    /\ rows = Scan  \* Nothing has been skipped yet.
Planned ==  \* A plain target also needs the planner if it specifies a window.
    \/ joined  \* A relation must be joined even without a window.
    \/ (direction # "scan" /\ Bug # "RouteOrder")  \* Do not lose an order-only selector.
    \/ ((skip > 0 \/ cap # Absent) /\ Bug # "RoutePage")  \* Offset alone also counts.
Sorted ==  \* The collection sorter supplies the requested permutation of the scan.
    CASE direction = "asc" -> <<2, 5, 9>>  \* Cheapest first.
      [] direction = "desc" -> <<9, 5, 2>>  \* Dearest first.
      [] OTHER -> Scan  \* No sort requested.
PriceIndex == indexed /\ direction # "scan"  \* The price scan could supply the order.
Inverted == PriceIndex /\ joined  \* An indexed author lookup replaces the price scan here.
Source == IF Inverted THEN <<2, 5, 9>> ELSE IF PriceIndex THEN Sorted ELSE Scan  \* Author age drives an inversion.
Ordered ==  \* Sorting can be skipped only if the actual source still supplies the order.
    IF ~Planned \/ Bug = "Order" THEN Scan  \* A discarded order leaves scan order.
    ELSE IF PriceIndex /\ (~Inverted \/ Bug = "TrustParent")  \* Never trust a displaced scan.
         THEN Source ELSE Sorted  \* Otherwise restore the requested order after joining.
Page(s) ==  \* Apply the target's offset and then its cap, as a collection select does.
    LET start == IF Planned /\ Bug # "Offset" THEN skip ELSE 0  \* Rows to pass over.
        bounded == Planned /\ Bug # "Limit" /\ cap # Absent  \* Was a cap forwarded?
        stop == IF bounded /\ (cap # 0 \/ Bug = "Zero")  \* Ignore zero as advertised.
                THEN start + cap ELSE Len(s)  \* An absent cap keeps the rest.
    IN SubSeq(s, start + 1, IF stop < Len(s) THEN stop ELSE Len(s))  \* Stay inside the stream.
Select ==  \* The planner joins and filters before dropping any matches for pagination.
    /\ phase = "read"  \* Select once.
    /\ rows' = SelectSeq(IF Bug = "Early" THEN Page(Ordered) ELSE Ordered, Keep)  \* Keep matches in order.
    /\ phase' = IF Planned /\ direction = "list" /\ Bug # "Order"  \* Only a forwarded order reaches validation.
                THEN "refused" ELSE "page"  \* A list has no single child key to order on.
    /\ UNCHANGED request  \* Each query uses its own arguments.
Reduce ==  \* Hand the page to COUNT or a numeric reducer exactly once.
    /\ phase = "page"  \* Do not reduce the scan directly.
    /\ rows' = IF Bug = "Early" THEN rows ELSE Page(rows)  \* Only the early mutant has already paged.
    /\ phase' = "done"  \* Only a valid input can produce an aggregate.
    /\ UNCHANGED request  \* The requested page stays available to the checker.
Spec == Init /\ [][Select \/ Reduce]_vars  \* Check every reachable step.
Before(i, j) ==  \* Independent oracle: compare two books by price or scan position.
    CASE direction = "asc" -> Scan[i] < Scan[j]  \* Smaller prices rank first.
      [] direction = "desc" -> Scan[i] > Scan[j]  \* Larger prices rank first.
      [] OTHER -> i < j  \* No requested order preserves scan positions.
Rank(j) == Cardinality({i \in DOMAIN Scan : Keep(Scan[i]) /\ Before(i, j)})  \* Earlier matches only.
Wanted == {j \in DOMAIN Scan :  \* Select each book by its zero-based rank among matches.
    /\ Keep(Scan[j]) /\ Rank(j) >= skip  \* Reject filtered and skipped books.
    /\ IF cap \in {0, Absent} THEN TRUE ELSE Rank(j) < skip + cap}  \* Stop at the first excluded rank.
\* Only an invalid order through a list ends with an error instead of a number.
INV_Selector == phase # "read" => ((phase = "refused") = (direction = "list"))  \* Check both outcomes.
RECURSIVE Total(_)  \* Add the book prices one at a time.
Total(s) == IF Len(s) = 0 THEN 0 ELSE Head(s) + Total(Tail(s))  \* An empty SUM gives zero.
\* The returned SUM equals the prices at the requested ranks, not an equally long but different page.
INV_Sum == phase = "done" =>  \* Compare the sum of the actual rows with an independent selection.
    Total(rows) = Total(SelectSeq(Scan, LAMBDA price:  \* Choose by rank in the original scan.
        \E i \in Wanted : Scan[i] = price))  \* Each distinct price names exactly one book.
\* The reducer gets exactly the requested books in their requested positions.
INV_Window == phase = "done" =>  \* All three prices are distinct, so each identifies a book.
    /\ Len(rows) = Cardinality(Wanted)  \* No extra or missing books.
    /\ \A j \in Wanted : rows[Rank(j) - skip + 1] = Scan[j]  \* Check the order as well as membership.
====
