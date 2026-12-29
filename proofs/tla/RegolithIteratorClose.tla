---- MODULE RegolithIteratorClose ----
\* A caller stages a write, then opens two scans. It may keep a closed
\* iterator or drop it. Only a still-open scan may block commit.
\* Model RegolithIterator::close and RegolithTxn::commit in
\* crates/engine/storage/src/backends/regolith/{iterator,transaction}.rs.
CONSTANT Bug
\* Track the caller's open scans separately from actual handle ownership.
VARIABLES scans, owners, outcome
Ids == {1, 2}
\* Initially both scans are open and the write is not yet published.
Init == /\ scans = Ids
        /\ owners = Ids
        /\ outcome = "pending"
\* Close keeps the iterator object, whereas dropping destroys it.
\* A broken close keeps its own handle or wrongly releases a peer's.
Release(i, keep) ==
    /\ i \in scans
    /\ scans' = scans \ {i}
    /\ owners' = IF keep /\ Bug = "leak" THEN owners
                 ELSE IF keep /\ Bug = "peers" THEN {} ELSE owners \ {i}
    /\ UNCHANGED outcome
\* Commit consumes this transaction. It publishes only with sole ownership.
Commit == /\ outcome = "pending"
          /\ outcome' = IF owners = {} \/ Bug = "ignore" THEN "commit" ELSE "abort"
          /\ UNCHANGED <<scans, owners>>
\* The caller may end the transaction at any point. Keep its final result.
Next == IF outcome = "pending"
        THEN Commit \/ (\E i \in Ids, keep \in BOOLEAN : Release(i, keep))
        ELSE UNCHANGED <<scans, owners, outcome>>
\* Before commit the handle must be shared exactly with the open scans.
INV_Owners == scans = owners
\* A finished write must have committed exactly when every scan was released.
INV_Commit == outcome # "pending" => ((outcome = "commit") = (scans = {}))
====
