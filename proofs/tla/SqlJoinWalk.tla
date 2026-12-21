---- MODULE SqlJoinWalk ----
\* A SQL join walks fetched primary and clause rows in their original order.
\* Each open clause remembers a chosen row and where to resume. A LEFT clause
\* with no match chooses a null row once. When a path ends, the walker resumes
\* its deepest remaining sibling; it must stop visiting paths at the LIMIT.
\* Rust: crates/database/pg-compat/src/handler/query_join.rs, JoinWalker::descend,
\* backtrack, advance and window. Matching is a fixed predicate of the chosen
\* prefix; SQL translation, fetching, name lookup, projection and grouping are
\* outside this model. The first cursor denotes a lookup in WalkOn::build's
\* index. Every later cursor follows a link to the next matching fetch index.
\* SqlJoinWalk.index_order shows these chains equal fetch-order filtering.
EXTENDS Integers, Sequences \* Use numbers for row positions and lists for paths.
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
    CASE f = "dense" -> TRUE \* Every row matches every prefix.
      [] f = "miss" -> FALSE \* No row ever matches.
      [] f = "empty-children" -> row = 0 \* Only row zero can follow the empty clause.
      [] Len(prefix) = 1 -> IF prefix[1] = 0 THEN row > 0 ELSE row = 0 \* Split first choices by primary.
      [] prefix[1] = 1 -> FALSE \* The second primary needs a null at the second clause.
      [] prefix[2] = 1 -> row = 1 \* First choice one leads to row one.
      [] OTHER -> row = 0 \* The remaining choice leads to row zero.
\* Filtering a sequence retains the raw rows' relative order.
Matching(f, prefix, start) ==
    \* Ignore rows before the cursor and test each remaining row against the prefix.
    SelectSeq(Rows(f, Len(prefix)), LAMBDA row: row >= start /\ Matches(f, prefix, row))

\* The reference eager product does not use cursors, depth changes or a LIMIT.
RECURSIVE Product(_, _), Expand(_, _, _)
\* Extend a prefix with every matching row, or with the single LEFT miss.
Product(f, prefix) ==
    IF Len(prefix) = Levels(f) + 1 THEN <<prefix>> \* The primary and all clauses make one path.
    ELSE LET matches == Matching(f, prefix, 0) \* Search the entire next clause.
             \* Only an unmatched LEFT clause supplies a null instead of no choices.
             choices == IF matches = <<>> /\ Left(f, Len(prefix)) THEN <<Null>> ELSE matches
         IN Expand(f, prefix, choices) \* Follow every choice in order.
\* Finish the first sibling's entire product before starting the next one.
Expand(f, prefix, choices) ==
    IF choices = <<>> THEN <<>> \* No choices means no paths from here.
    \* Append the paths from later siblings after all paths from the first.
    ELSE Product(f, Append(prefix, Head(choices))) \o Expand(f, prefix, Tail(choices))
\* Outer siblings are the fetched primary rows.
Legacy(f) == Expand(f, <<>>, Primaries(f))

\* At first, every cursor starts at the first fetched row.
Fresh(f) == [i \in 1..Levels(f) |-> 0]
\* Choose a fixture and a finite window, including LIMIT 0 with nonzero OFFSET.
Init == /\ fixture \in Fixtures \* Pick the input rows and join rules.
        /\ skip \in 0..3 \* Skip up to three paths for OFFSET.
        /\ take \in 0..4 \* Keep at most four paths for LIMIT.
        /\ primary = 0 \* Begin at the first primary position.
        /\ path = <<>> \* No clause has chosen a row yet.
        /\ next = Fresh(fixture) \* Start each clause at row zero.
        /\ phase = "search" \* Look for the first complete path.
        /\ visited = <<>> \* No path has counted toward OFFSET or LIMIT.
        /\ kept = <<>> \* Nothing is ready to project.
        /\ ticks = 0 \* The walker has made no moves.
\* A full window must stop before any further backtracking or search.
Full == Len(kept) = take
\* Stop even at LIMIT zero; running out of primary rows also ends the walk.
Finished == primary = Len(Primaries(fixture)) \/ (Full /\ Bug # "ignore-limit")
Stop == /\ Finished \* Stop only when the input or window is exhausted.
        /\ phase' = "done" \* Disable further moves.
        /\ UNCHANGED <<primary, path, next, visited, kept>> \* Leave all positions and results intact.

\* Choose the head of the remaining chain; only an empty first lookup can supply a null.
Descend ==
    LET level == Len(path) + 1 \* Try the first clause without a chosen row.
        prefix == <<primary>> \o path \* Include the primary when testing matches.
        start == next[level] \* Resume where this clause left off.
        matches == Matching(fixture, prefix, start) \* Find the remaining matches.
        found == matches # <<>> \* Is there a real row to choose?
        \* The faulty walker also allows a null after earlier matches ran out.
        leftMiss == (start = 0 \/ Bug = "null-on-retry") /\ Left(fixture, level)
    IN /\ phase = "search" \* Descend only while looking for a path.
       /\ Len(path) < Levels(fixture) \* A clause still needs a choice.
       /\ path' = IF found THEN Append(path, Head(matches)) \* Choose the earliest match.
                  ELSE IF leftMiss THEN Append(path, Null) ELSE path \* Add a legal null or nothing.
       /\ phase' = IF found \/ leftMiss THEN "search" ELSE "back" \* Back out only if stuck.
       /\ UNCHANGED <<primary, next, visited, kept>> \* Choosing alone advances no cursors or results.

\* Count a complete path before applying OFFSET or projecting the retained row.
Visit == /\ phase = "search" \* Count a path on arrival, not on the way back.
         /\ Len(path) = Levels(fixture) \* Every clause has a choice.
         /\ visited' = Append(visited, <<primary>> \o path) \* Record even paths skipped by OFFSET.
         \* Keep this path only after the skipped prefix and while LIMIT leaves room.
         /\ kept' = IF Len(visited) >= skip /\ ~Full THEN Append(kept, <<primary>> \o path) ELSE kept
         /\ phase' = "back" \* Look for a sibling next unless the walk stops.
         /\ UNCHANGED <<primary, path, next>> \* Leave the choices in place for backtracking.

\* Undo one chosen frame. A real row resumes at its successor if one exists.
\* Null has no successor. Deeper cursors belong to the abandoned prefix.
Back ==
    LET level == Len(path) \* Undo the deepest choice first.
        row == path[level] \* Remember which row we are leaving.
        prefix == <<primary>> \o SubSeq(path, 1, level - 1) \* Recover the key's input prefix.
        later == Matching(fixture, prefix, row + 1) \* Abstract the matching row's successor link.
        resume == IF row = Null THEN next[level] ELSE IF Bug = "repeat-row" THEN row \* Never repeat a real match.
                  ELSE IF later # <<>> THEN Head(later) ELSE Len(Rows(fixture, level)) \* End of chain or next row.
    IN /\ phase = "back" \* Only unwind after a visit or failed search.
       /\ level > 0 \* There must be a choice to remove.
       /\ path' = SubSeq(path, 1, level - 1) \* Keep just the earlier choices.
       /\ next' = [i \in 1..Levels(fixture) |-> \* Update each clause's starting position.
                   IF i = level THEN resume \* Save the position for the clause we left.
                   \* Reset deeper clauses for a new prefix but keep outer positions.
                   ELSE IF i > level /\ Bug # "dirty-child" THEN 0 ELSE next[i]]
       /\ phase' = IF (row = Null /\ Bug = "retry-null") \/ \* Only the faulty walker retries a null.
                          (row # Null /\ (resume < Len(Rows(fixture, level)) \/ Bug = "null-on-retry")) \* A real successor is required.
                   THEN "search" ELSE "back" \* Try a sibling or unwind another level.
       /\ UNCHANGED <<primary, visited, kept>> \* Stay on this primary without counting a visit.
\* Backed out of all clauses; start fresh at the next primary row.
NextPrimary == /\ phase = "back" \* Finish unwinding the current primary.
               /\ path = <<>> \* No chosen clause remains.
               /\ primary' = IF Bug = "stay-primary" THEN primary ELSE primary + 1 \* Normally advance once.
               /\ next' = Fresh(fixture) \* Reconsider all rows for the new primary.
               /\ phase' = "search" \* Begin looking for its first path.
               /\ UNCHANGED <<path, visited, kept>> \* Keep earlier results and the empty path.
\* Count actual control-flow moves so internal cycling cannot look like idling.
Next == /\ phase # "done" \* A stopped walk cannot move.
        \* Stopping takes priority over every search or backtracking move.
        /\ IF Finished THEN Stop ELSE Descend \/ Visit \/ Back \/ NextPrimary
        /\ ticks' = ticks + 1 \* Count this move even if it produced no result.
        /\ UNCHANGED <<fixture, skip, take>> \* The input and window stay fixed.
\* No infinite idling while a move is available.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Cursors are in-bounds (including their end sentinel), and every chosen row
\* is an eligible raw row or the unique null extension of an unmatched LEFT.
INV_Frames == /\ primary \in 0..Len(Primaries(fixture)) \* Allow a primary row or the end position.
              /\ Len(path) <= Levels(fixture) \* Choose at most one row per clause.
              /\ \A i \in 1..Levels(fixture): \* Check every clause, even unopened ones.
                   /\ next[i] \in 0..Len(Rows(fixture, i)) \* Its cursor may reach but not pass the end.
                   /\ i > Len(path) + 1 => next[i] = 0 \* Deeper clauses must start fresh.
                   /\ i <= Len(path) => \* Check each choice still on the path.
                        LET prefix == <<primary>> \o SubSeq(path, 1, i - 1) \* Rebuild its earlier choices.
                        IN IF path[i] = Null \* Did we supply a missing row?
                           \* A null requires a first search of a LEFT clause with no matches at all.
                           THEN next[i] = 0 /\ Left(fixture, i) /\ Matching(fixture, prefix, 0) = <<>>
                           \* A real choice must be a fetched row at or beyond the cursor.
                           ELSE next[i] <= path[i] /\ path[i] \in 0..(Len(Rows(fixture, i)) - 1)
                                /\ Matches(fixture, prefix, path[i]) \* It must fit this prefix.
\* The largest useful number of visits includes OFFSET only for a nonzero LIMIT.
Budget == IF take = 0 THEN 0 ELSE skip + take
\* Even discarded paths count toward the budget, not just projected rows.
INV_Budget == Len(visited) <= Budget
\* The completed path list is the exact eager prefix, with no omissions at stop.
INV_FetchOrder ==
    LET eager == Legacy(fixture) \* Build the full reference list.
        needed == IF Len(eager) < Budget THEN Len(eager) ELSE Budget \* Stop at the earlier bound.
    IN /\ Len(visited) <= Len(eager) \* Never visit more paths than exist.
       /\ visited = SubSeq(eager, 1, Len(visited)) \* Match the reference from the first path onward.
       /\ phase = "done" => Len(visited) = needed \* Stop neither early nor late.
\* The rows retained for projection follow visit order with OFFSET applied once.
INV_Window == kept = SubSeq(visited, skip + 1, Len(visited))
\* Each potential prefix in a full 2-by-3-by-3 tree uses at most four moves
\* (enter, visit or fail, back out, and change primary), plus the final stop.
INV_Progress == ticks <= 4 * (1 + 2 * (1 + 3 + 9))
\* Under the progress assumption the walk eventually exhausts or fills its window.
LIVE_Done == <>(phase = "done")
====
