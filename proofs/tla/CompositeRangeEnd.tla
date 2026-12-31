---- MODULE CompositeRangeEnd ----
\* Scan ages 6 through 8. At age 7 one row has a descending null and one does not.
\* The page must not lose a row just because its trailing field starts with 255.
\* Rust: crates/engine/storage/src/index/range_iterator.rs prefix_successor, RangeIterator::new_range
\* Use ordinary numbers for bytes.
EXTENDS Naturals
\* A red run changes just one stopping rule.
CONSTANT Bug
\* Track the bound type, rows left to visit and rows collected so far.
VARIABLES inclusive, pending, found
\* Each key has an age byte, a trailing field and a nonempty document suffix.
Rows == {<<6, 0, 1>>, <<7, 2, 2>>, <<7, 255, 3>>, <<8, 0, 4>>}
\* Byte 8 is the first excluded prefix for <= 7; byte 7 itself stops < 7.
End == IF inclusive \/ Bug = "widen" THEN 8 ELSE 7
\* The old appended 255 excluded every key continuing after that byte.
Read(k) == /\ k[1] < End
           \* Only the sentinel bug rejects this otherwise eligible row.
           /\ ~(Bug = "sentinel" /\ k[1] = 7 /\ k[2] = 255)
\* Choose an open or closed upper bound and start with an empty result.
Init == /\ inclusive \in BOOLEAN /\ pending = Rows /\ found = {}
\* Visit an entry in any order, covering both directions. Keep it only before the stop.
Next ==
    \* Pick any row we have not yet seen.
    \/ \E k \in pending :
        \* Mark that row visited.
        /\ pending' = pending \ {k}
        \* Return the row only if the byte comparison allows it.
        /\ found' = (IF Read(k) THEN found \cup {k} ELSE found)
        \* One scan never changes the requested comparison.
        /\ UNCHANGED inclusive
    \* Nothing remains to visit.
    \/ /\ pending = {}
       \* The completed result stays the same.
       /\ UNCHANGED <<inclusive, pending, found>>
\* At every step the visited rows agree with filtering on age alone.
INV_Matches == found = {k \in (Rows \ pending) : k[1] < 7 \/ (inclusive /\ k[1] = 7)}
====
