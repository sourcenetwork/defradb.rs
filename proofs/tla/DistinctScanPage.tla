------------------------- MODULE DistinctScanPage -------------------------
\* Rust: crates/database/db/src/read/index_order.rs collect_with_limit
\* Rust: crates/database/db/src/read/doc/index_scan.rs get_by_index_scan_with_budget
\* Rust: crates/database/db/src/read/lensed/autocommit/scan.rs get_by_index_scan_inner
\* Rust: crates/database/db/src/read/lensed/fetcher/scan.rs get_by_index_scan_inner
\* A's first key may fail the value filter; both remaining keys match.
\* A page asks for distinct documents while stats count physical reads.
EXTENDS Naturals, Sequences, FiniteSets \* Count keys, distinct IDs and ordered rows.
CONSTANT Mode                                  \* one bad decision per red run
VARIABLES skip, size, reject, keys, pos, seen, rows, reads, phase \* Request, input keys, scan progress and result.
vars == <<skip,size,reject,keys,pos,seen,rows,reads,phase>> \* All state carried between fetches.
Init == /\ skip \in 0..1 /\ size \in 0..2 /\ reject \in BOOLEAN \* page and filter
        /\ keys \in {<<1,1,2,3>>, <<3,3,2,1>>} \* either direction
        /\ pos=1 /\ seen={} /\ rows = <<>> /\ reads=0 /\ phase="scan" \* Nothing has been consumed.
Enough == IF Mode="Physical" THEN pos>skip+size ELSE Len(rows)>=size \* logical page size
Read == /\ phase="scan" /\ ~Enough /\ pos<=4 \* Read another key only while a row is still needed.
        /\ LET id == keys[pos]                  \* next physical index entry
               ok == ~(pos=1 /\ reject)         \* filter before admitting its ID
               new == id \notin seen \/ Mode="Again" \* one slot per document
               admit == ok /\ new /\ (Cardinality(seen)>=skip \/ Mode="Offset") \* Apply offset to distinct matches.
           IN /\ seen' = IF ok \/ Mode="Early" THEN seen \cup {id} ELSE seen \* Remember only IDs that passed the filter.
              /\ rows' = IF admit THEN Append(rows,id) ELSE rows \* keep encounter order
              /\ reads' = IF Mode="Stats" /\ ~new THEN reads ELSE reads+1 \* Count every actual key read.
        /\ pos'=pos+1 /\ UNCHANGED <<skip,size,reject,keys,phase>> \* Advance the physical scan one position.
Done == /\ phase="scan" /\ (Enough \/ pos>4) /\ phase'="done" \* stop at page boundary
        /\ UNCHANGED <<skip,size,reject,keys,pos,seen,rows,reads>> \* Finishing does not fetch an extra key.
Next == Read \/ Done \* Either fetch or finish the page.
Docs == <<keys[1],2,keys[4]>>                   \* expected IDs, independent of filtering key 1
Expected == IF size=0 THEN 0 ELSE IF skip+size=1 /\ ~reject THEN 1 ELSE skip+size+1 \* An empty page reads nothing; otherwise include the extra first key when needed.
INV_Page == phase="done" => /\ rows=SubSeq(Docs,skip+1,skip+size) \* same as slicing distinct IDs
                            /\ reads=Expected   \* including rejected and repeated entries
Spec == Init /\ [][Next]_vars \* A finished page may remain unchanged.
================================================================================
