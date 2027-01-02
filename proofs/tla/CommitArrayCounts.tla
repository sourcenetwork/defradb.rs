--------------------------- MODULE CommitArrayCounts ---------------------------
\* A page of three commits has link counts 0, 0 and 2. Asking for
\* only those counts must still return three rows, not the total 2.
\* An explicit group or a history summary follows its own rules.
EXTENDS Integers, Sequences \* Ordered pages and an initial sentinel.
\* Rust: crates/engine/query/src/runner/commits/aggregate.rs is_history_summary, count_commit_aggregate_values
\* Rust: crates/engine/query/src/runner/commits.rs execute_commits_query
CONSTANT Mode \* Inject one classification mistake per red run.
VARIABLES target, grouped, sibling, page, rows \* The caller selects a target and optionally a scalar or group.
vars == <<target, grouped, sibling, page, rows>> \* Preserve the full request across rendering.
Init == /\ target \in {"links", "heads", "summary"} \* Test both arrays and a true history summary.
        /\ grouped \in BOOLEAN /\ sibling \in BOOLEAN \* A group and a sibling affect the shape independently.
        /\ page \in {<<>>, <<0,0,2>>, <<1,1,0,0,0>>, <<0,0>>} \* Include empty pages, repeated counts and zero lengths.
        /\ rows = -1 \* The page is not yet rendered.
Collapse == IF grouped THEN Mode # "NoGroup" \* An explicit group requests one row per nonempty group.
            ELSE (~sibling \/ Mode = "Sibling") \* A scalar sibling normally keeps the page per commit.
                 /\ ((target = "summary" /\ Mode # "NoSummary") \/ target = Mode) \* Only a standalone summary collapses.
Next == /\ rows = -1 /\ UNCHANGED <<target, grouped, sibling, page>> \* Render once without changing the page.
        /\ rows' = IF Collapse THEN (IF grouped /\ Len(page) = 0 THEN 0 ELSE 1) \* An empty page has no explicit groups.
                   ELSE Len(page) \* A local count preserves the number of commits.
INV_Rows == rows = -1 \/ \* Before rendering the result is unknown.
            rows = (IF grouped THEN (IF Len(page) = 0 THEN 0 ELSE 1) \* An explicit group is independent of the target.
                    ELSE IF target = "summary" /\ ~sibling THEN 1 ELSE Len(page)) \* Otherwise only a pure summary collapses the page.
Spec == Init /\ [][Next]_vars \* Choose the request and render it.
================================================================================
