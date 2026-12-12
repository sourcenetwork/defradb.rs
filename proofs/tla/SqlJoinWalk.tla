---- MODULE SqlJoinWalk ----
\* A SQL join walks fetched primary and clause rows in their original order.
\* Each open clause remembers a chosen row and where to resume. A LEFT clause
\* with no match chooses a null row once. When a path ends, the walker resumes
\* its deepest remaining sibling; it must stop visiting paths at the LIMIT.
\* Rust: crates/database/pg-compat/src/handler/query_join.rs, JoinWalker::descend,
\* backtrack, advance and window. Matching is a fixed predicate of the chosen
\* prefix; SQL translation, fetching, name lookup, projection and grouping are
\* outside this model. The cursor walks raw fetched indices, not just matches.
EXTENDS Integers, Sequences
\* A RED config changes exactly one traversal guard or update.
CONSTANT Bug
\* path omits the primary index; next is a fixed array of clause cursors.
VARIABLES fixture, skip, take, primary, path, next, phase, visited, kept, ticks
\* Keep the whole statement (including its fixed inputs) in the state.
vars == <<fixture, skip, take, primary, path, next, phase, visited, kept, ticks>>

\* The bounded fixtures cover dense fanout, chained and sparse matches, misses,
\* empty inputs at either side, and a primary without clauses.
Fixtures == {"dense", "mixed", "miss", "empty-primary", "empty-children", "primary-only"}
\* A primary or joined row is represented by its zero-based fetch index.
Primaries(f) == IF f = "empty-primary" THEN <<>> ELSE <<0, 1>>
\* Most fixtures have two clauses, enough for multi-level backtracking.
Levels(f) == IF f = "primary-only" THEN 0 ELSE 2
\* The first LEFT clause of the empty-child fixture has no fetched rows.
Rows(f, level) == IF f = "empty-children" /\ level = 1 THEN <<>> ELSE <<0, 1, 2>>
\* The mixed fixture may null-extend its second clause, the empty one its first.
Left(f, level) == (f = "mixed" /\ level = 2) \/ (f = "empty-children" /\ level = 1)
\* The null row is distinguished from every raw fetch index.
Null == -1
\* Prefix includes the primary index. Later matches can depend on its choices.
Matches(f, prefix, row) ==
    CASE f = "dense" -> TRUE
      [] f = "miss" -> FALSE
      [] f = "empty-children" -> row = 0
      [] Len(prefix) = 1 -> IF prefix[1] = 0 THEN row > 0 ELSE row = 0
      [] prefix[1] = 1 -> FALSE
      [] prefix[2] = 1 -> row = 1
      [] OTHER -> row = 0
\* Filtering a sequence retains the raw rows' relative order.
Matching(f, prefix, start) ==
    SelectSeq(Rows(f, Len(prefix)), LAMBDA row: row >= start /\ Matches(f, prefix, row))

\* The reference eager product does not use cursors, depth changes or a LIMIT.
RECURSIVE Product(_, _), Expand(_, _, _)
\* Extend a prefix with every matching row, or with the single LEFT miss.
Product(f, prefix) ==
    IF Len(prefix) = Levels(f) + 1 THEN <<prefix>>
    ELSE LET matches == Matching(f, prefix, 0)
             choices == IF matches = <<>> /\ Left(f, Len(prefix)) THEN <<Null>> ELSE matches
         IN Expand(f, prefix, choices)
\* Finish the first sibling's entire product before starting the next one.
Expand(f, prefix, choices) ==
    IF choices = <<>> THEN <<>>
    ELSE Product(f, Append(prefix, Head(choices))) \o Expand(f, prefix, Tail(choices))
\* Outer siblings are the fetched primary rows.
Legacy(f) == Expand(f, <<>>, Primaries(f))

\* At first, every cursor starts at the first fetched row.
Fresh(f) == [i \in 1..Levels(f) |-> 0]
\* Choose a fixture and a finite window, including LIMIT 0 with nonzero OFFSET.
Init == /\ fixture \in Fixtures
        /\ skip \in 0..3
        /\ take \in 0..4
        /\ primary = 0
        /\ path = <<>>
        /\ next = Fresh(fixture)
        /\ phase = "search"
        /\ visited = <<>>
        /\ kept = <<>>
        /\ ticks = 0
\* A full window must stop before any further backtracking or search.
Full == Len(kept) = take
\* Stop even at LIMIT zero; running out of primary rows also ends the walk.
Finished == primary = Len(Primaries(fixture)) \/ (Full /\ Bug # "ignore-limit")
Stop == /\ Finished
        /\ phase' = "done"
        /\ UNCHANGED <<primary, path, next, visited, kept>>

\* Search the current raw suffix; a LEFT miss is legal only on its first look.
Descend ==
    LET level == Len(path) + 1
        prefix == <<primary>> \o path
        start == next[level]
        matches == Matching(fixture, prefix, start)
        found == matches # <<>>
        leftMiss == (start = 0 \/ Bug = "null-on-retry") /\ Left(fixture, level)
    IN /\ phase = "search"
       /\ Len(path) < Levels(fixture)
       /\ path' = IF found THEN Append(path, Head(matches))
                  ELSE IF leftMiss THEN Append(path, Null) ELSE path
       /\ phase' = IF found \/ leftMiss THEN "search" ELSE "back"
       /\ UNCHANGED <<primary, next, visited, kept>>

\* Count a complete path before applying OFFSET or projecting the retained row.
Visit == /\ phase = "search"
         /\ Len(path) = Levels(fixture)
         /\ visited' = Append(visited, <<primary>> \o path)
         /\ kept' = IF Len(visited) >= skip /\ ~Full THEN Append(kept, <<primary>> \o path) ELSE kept
         /\ phase' = "back"
         /\ UNCHANGED <<primary, path, next>>

\* Undo one chosen frame. A real row resumes at its successor if one exists.
\* Null has no successor. Deeper cursors belong to the abandoned prefix.
Back ==
    LET level == Len(path)
        row == path[level]
        resume == IF row = Null THEN next[level] ELSE IF Bug = "repeat-row" THEN row ELSE row + 1
    IN /\ phase = "back"
       /\ level > 0
       /\ path' = SubSeq(path, 1, level - 1)
       /\ next' = [i \in 1..Levels(fixture) |->
                   IF i = level THEN resume
                   ELSE IF i > level /\ Bug # "dirty-child" THEN 0 ELSE next[i]]
       /\ phase' = IF (row = Null /\ Bug = "retry-null") \/
                          (row # Null /\ resume < Len(Rows(fixture, level)))
                   THEN "search" ELSE "back"
       /\ UNCHANGED <<primary, visited, kept>>
\* Backed out of all clauses; start fresh at the next primary row.
NextPrimary == /\ phase = "back"
               /\ path = <<>>
               /\ primary' = IF Bug = "stay-primary" THEN primary ELSE primary + 1
               /\ next' = Fresh(fixture)
               /\ phase' = "search"
               /\ UNCHANGED <<path, visited, kept>>
\* Count actual control-flow moves so internal cycling cannot look like idling.
Next == /\ phase # "done"
        /\ IF Finished THEN Stop ELSE Descend \/ Visit \/ Back \/ NextPrimary
        /\ ticks' = ticks + 1
        /\ UNCHANGED <<fixture, skip, take>>
\* No infinite idling while a move is available.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Cursors are in-bounds (including their end sentinel), and every chosen row
\* is an eligible raw row or the unique null extension of an unmatched LEFT.
INV_Frames == /\ primary \in 0..Len(Primaries(fixture))
              /\ Len(path) <= Levels(fixture)
              /\ \A i \in 1..Levels(fixture):
                   /\ next[i] \in 0..Len(Rows(fixture, i))
                   /\ i > Len(path) + 1 => next[i] = 0
                   /\ i <= Len(path) =>
                        LET prefix == <<primary>> \o SubSeq(path, 1, i - 1)
                        IN IF path[i] = Null
                           THEN next[i] = 0 /\ Left(fixture, i) /\ Matching(fixture, prefix, 0) = <<>>
                           ELSE next[i] <= path[i] /\ path[i] \in 0..(Len(Rows(fixture, i)) - 1)
                                /\ Matches(fixture, prefix, path[i])
\* The largest useful number of visits includes OFFSET only for a nonzero LIMIT.
Budget == IF take = 0 THEN 0 ELSE skip + take
\* Even discarded paths count toward the budget, not just projected rows.
INV_Budget == Len(visited) <= Budget
\* The completed path list is the exact eager prefix, with no omissions at stop.
INV_FetchOrder ==
    LET eager == Legacy(fixture)
        needed == IF Len(eager) < Budget THEN Len(eager) ELSE Budget
    IN /\ Len(visited) <= Len(eager)
       /\ visited = SubSeq(eager, 1, Len(visited))
       /\ phase = "done" => Len(visited) = needed
\* The rows retained for projection follow visit order with OFFSET applied once.
INV_Window == kept = SubSeq(visited, skip + 1, Len(visited))
\* Each potential prefix in a full 2-by-3-by-3 tree uses at most four moves
\* (enter, visit or fail, back out, and change primary), plus the final stop.
INV_Progress == ticks <= 4 * (1 + 2 * (1 + 3 + 9))
\* Under the progress assumption the walk eventually exhausts or fills its window.
LIVE_Done == <>(phase = "done")
====
