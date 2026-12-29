\* Two teams share category x. Each counts it once, however many members
\* belong to it. Showing fewer teammates must not change the count, but a
\* window inside the count itself decides which teammates it can see.
\* A plain count beside it still reports the number of visible people.
\* A key might be stored by the other side of a link. An unread ID must
\* not turn that whole group into one collection of missing values.
\* Rust: crates/engine/query/src/mapper/types.rs secondary_member_keys, secondary_keys
\* Rust: crates/engine/query/src/planner/joins/secondary_id.rs apply_secondary_id_joins
\* Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
\* Rust: crates/engine/query/src/planner/aggregates.rs add_aggregate_nodes
\* Rust: crates/engine/query/src/planner/builder/groupby.rs apply_groupby_ordering_limit
\* Rust: crates/engine/query/src/plan/aggregate/count.rs resolve, count
\* Rust: crates/engine/query/src/plan/aggregate/node.rs next
\* Rust: crates/engine/query/src/plan/groupby/rendering.rs compute_inline_aggregate
---- MODULE GroupHostCount ---- \* Model a scan, two selectors and optional rendering.
EXTENDS Naturals, FiniteSets, Sequences \* Ordered member lists and sets of distinct keys.
CONSTANT Fault \* Disable one part of the implementation at a time.
VARIABLES host, depth, shown, page, pair, phase, keys, rows, result, plain \* Separate planning and execution.
vars == <<host, depth, shown, page, pair, phase, keys, rows, result, plain>> \* All state variables.
Source == IF host = 1 THEN <<"hidden", "y", "x", "x", "x", "x">> ELSE <<"x", "null", "missing">> \* Scan order.
Visible == IF host = 1 THEN <<2,3,4,5,6>> ELSE <<1,2,3>> \* Member positions after visibility checks.
Expected == CASE page = "bounded" -> IF host = 1 THEN <<4,5>> ELSE <<>> \* Keep x, skip one and take two.
              [] page \in {"offset", "zero"} -> Tail(Visible) \* Neither an omitted nor a zero cap cancels the offset.
              [] OTHER -> Visible \* With no window, retain every visible member.
Init == /\ host \in {1, 2} \* A shared key must count independently in both hosts.
        /\ depth \in {1, 2, 3} \* The plan node and both inline levels read distinct selectors.
        /\ shown \in BOOLEAN /\ pair \in BOOLEAN \* Optional output and optional second key.
        /\ page \in {"none", "bounded", "offset", "zero"} \* Try no window, a bounded page, an offset alone and zero with an offset.
        /\ phase = "plan" /\ keys = FALSE /\ rows = <<>> \* No slots are populated yet.
        /\ result = 0 /\ plain = 0 \* Neither count has run.
Plan == /\ phase = "plan" \* Resolve the selector on its actual host.
        /\ keys' = ~(CASE depth = 1 -> Fault = "planner" [] depth = 2 -> Fault = "inner" [] OTHER -> Fault = "third") \* Each level needs the keys.
        /\ rows' = IF host = 2 /\ Fault = "reverse" THEN <<"missing", "null", "missing">> \* Lose the only linked ID.
                   ELSE IF ~shown /\ Fault = "scan" THEN [i \in DOMAIN Source |-> "null"] \* Scan hidden columns too.
                   ELSE IF Fault = "slot" THEN [i \in DOMAIN Source |-> "alias"] ELSE Source \* Resolve the physical slot, not an alias.
        /\ phase' = "select" /\ UNCHANGED <<host, depth, shown, page, pair, result, plain>> \* Both counters now have members.
Select == /\ phase = "select" \* Select members without altering the sibling count.
          /\ plain' = Len(Visible) \* The plain count sees the entire visible host.
          /\ LET all == [i \in DOMAIN rows |-> i] \* Preserve the original member positions.
                 live == SelectSeq(all, LAMBDA i : rows[i] # "hidden" \/ Fault = "hidden") \* Never count hidden members.
                 input == IF shown /\ Fault = "render" THEN Tail(live) ELSE live \* A rendered page must not replace the source.
                 hits == SelectSeq(input, LAMBDA i : (rows[i] = "x" /\ Fault # "reject") \/ Fault = "accept") \* Match only x.
                 start == IF Fault = "window" THEN 1 ELSE 2 \* Skip the first match.
                 stop == IF Fault = "limit" THEN Len(hits) ELSE IF Len(hits) < 3 THEN Len(hits) ELSE 3 \* Take at most two matches.
             IN rows' = CASE page = "bounded" -> SubSeq(hits, start, stop) \* Retain repeats until after the window.
                          [] page = "offset" /\ Fault # "skip" -> Tail(input) \* Without a limit the offset still applies.
                          [] page = "zero" /\ Fault # "zero" -> Tail(input) \* A zero cap still skips the first member.
                          [] OTHER -> input \* No offset, or a fault that ignored it.
          /\ phase' = "count" /\ UNCHANGED <<host, depth, shown, page, pair, keys, result>> \* Count only selected members.
Key(i) == LET value == IF Source[i] = "missing" /\ Fault # "missing" THEN "null" ELSE Source[i] \* Missing and null compare equal.
              variant == IF host = 1 /\ i = 6 THEN 2 ELSE 1 \* Only the last x has a second variant.
          IN <<value, IF pair /\ Fault # "tuple" THEN variant ELSE 0>> \* Project exactly the requested coordinates.
Count == /\ phase = "count" \* Collapse repeated keys inside this host alone.
         /\ LET distinct == {Key(rows[i]) : i \in DOMAIN rows} \* One set element per tuple.
                retained == IF Fault = "null" THEN {k \in distinct : k[1] # "null"} \* Null contributes one group, not zero.
                            ELSE IF Fault = "leak" /\ host = 2 THEN {k \in distinct : k[1] # "x"} ELSE distinct \* Reset for each host.
                bypass == IF depth = 1 THEN Fault = "node" ELSE Fault = "inline" \* Either consumer can ignore the keys.
             IN /\ result' = IF keys /\ ~bypass THEN Cardinality(retained) ELSE Len(rows) \* Without keys count every member.
                /\ plain' = IF Fault = "plain" THEN Cardinality(distinct) ELSE plain \* Sibling selectors are independent.
         /\ phase' = "done" /\ UNCHANGED <<host, depth, shown, page, pair, keys, rows>> \* Return both answers.
Next == Plan \/ Select \/ Count \/ (phase = "done" /\ UNCHANGED vars) \* Stop when the answers are ready.
Spec == Init /\ [][Next]_vars \* Check all host, projection and window combinations.
Retained == phase = "select" => rows = Source \* Hidden values must not be replaced by nulls.
Resolved == phase = "select" => keys \* The target must reach the consumer at every depth.
Window == phase = "count" => rows = Expected \* Check member identity before distinctness.
Answers == phase = "done" => result = (CASE page = "bounded" -> IF host = 1 THEN 1 ELSE 0 \* The surviving x or no matches.
                                        [] page \in {"offset", "zero"} -> IF pair /\ host = 1 THEN 2 ELSE 1 \* The first category disappeared.
                                        [] OTHER -> IF pair /\ host = 1 THEN 3 ELSE 2) \* An additional variant adds a group.
Plain == phase = "done" => plain = Len(Visible) \* Plain counts keep all visible duplicates.
==== \* End of the grouped count model.
