-------------------------- MODULE CommitGrouping --------------------------
\* QueryRunner::execute_commits_query in crates/engine/query/src/runner/commits.rs
\* receives filtered commits. It must put each into the right bucket before paging.
\* Omission and null leave rows alone. Empty keys match every row; height can split them.
EXTENDS Naturals, Sequences, FiniteSets \* Use ordered histories and count distinct keys.
CONSTANT Fault \* Each red run breaks one choice of grouping key.
VARIABLES mode, seen, buckets \* Request, rows consumed and ordered members per key.
History == <<1, 2, 3>> \* Three different commits, identified by their positions.
Height == <<1, 2, 1>> \* A repeat after a different height exercises bucket reuse.
Plain == {"absent", "null"} \* The parser leaves both requests ungrouped.
Init == /\ mode \in Plain \cup {"empty", "height"} \* Try each argument shape.
        /\ seen = 0 \* No commits have arrived yet.
        /\ buckets = [k \in 0..3 |-> <<>>] \* Only nonempty slots become rows.
Key(i) == CASE mode \in Plain -> IF Fault = "force" THEN 0 ELSE i \* Plain items stay separate.
            [] mode = "empty" -> IF Fault = "drop" THEN i ELSE 0 \* One key for no fields.
            [] OTHER -> IF Fault = "merge" THEN 0 ELSE Height[i] \* Otherwise use height.
Next == /\ seen < Len(History) \* Stop after the last matching commit.
        /\ seen' = seen + 1 \* Consume one more.
        /\ buckets' = [buckets EXCEPT ![Key(seen')] = Append(@, History[seen'])] \* Keep all members.
        /\ UNCHANGED mode \* The argument is fixed throughout the query.
Rows == {k \in DOMAIN buckets : Len(buckets[k]) > 0} \* Work items before ordering and paging.
\* Empty keys preserve the whole prefix and yield one COUNT total only for populated input.
WholeGroup == mode = "empty" => \* Check every prefix, including no matches.
    /\ buckets[0] = SubSeq(History, 1, seen) \* Exact members in scan order.
    /\ {Len(buckets[k]) : k \in Rows} = IF seen = 0 THEN {} ELSE {seen} \* Targetless count.
    /\ Cardinality(Rows) = IF seen = 0 THEN 0 ELSE 1 \* No extra output rows.
\* Null and omission must keep one ordinary row per commit.
PlainRows == mode \in Plain => Cardinality(Rows) = seen \* Singleton work items.
\* Each requested height keeps its own commits and never borrows another height's.
HeightRows == mode = "height" => \* Check membership independently of Key.
    \A i \in 1..seen : i \in {buckets[Height[i]][j] : j \in DOMAIN buckets[Height[i]]} \* Right bucket.
=============================================================================
