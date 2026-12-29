---- MODULE RegolithIteratorClose ----
\* A caller stages a write, then opens two scans. It may keep a closed
\* iterator or drop it. Only a still-open scan may block commit.
\* Model RegolithIterator::close and RegolithTxn::commit in
\* crates/engine/storage/src/backends/regolith/{iterator,transaction}.rs.
CONSTANT Bug  \* A negative control chooses which ownership rule to break.
\* Track the caller's open scans separately from actual handle ownership.
VARIABLES scans, owners, outcome
Ids == {1, 2}  \* Two scans let us close one while the other stays open.
\* Initially both scans are open and the write is not yet published.
Init == /\ scans = Ids  \* Both scans are usable.
        /\ owners = Ids  \* Each holds a transaction reference.
        /\ outcome = "pending"  \* The write is still private.
\* Close keeps the iterator object, whereas dropping destroys it.
\* A broken close keeps its own handle or wrongly releases a peer's.
Release(i, keep) ==  \* Keep the closed iterator object or drop it entirely.
    /\ i \in scans  \* Start with an open scan.
    /\ scans' = scans \ {i}  \* Only this scan stops being usable.
    /\ owners' = IF keep /\ Bug = "leak" THEN owners  \* A leaked scan still owns a reference.
                 ELSE IF keep /\ Bug = "peers" THEN {} ELSE owners \ {i}  \* Normally drop just this owner.
    /\ UNCHANGED outcome  \* Neither operation commits a write.
\* Commit consumes this transaction. It publishes only with sole ownership.
Commit == /\ outcome = "pending"  \* Decide once, while the write is private.
          /\ outcome' = IF owners = {} \/ Bug = "ignore" THEN "commit" ELSE "abort"  \* Any open scan must block commit.
          /\ UNCHANGED <<scans, owners>>  \* Commit does not close the caller's scans.
\* The caller may end the transaction at any point. Keep its final result.
Next == IF outcome = "pending"  \* Is the transaction still in progress?
        THEN Commit \/ (\E i \in Ids, keep \in BOOLEAN : Release(i, keep))  \* Try commit or release a scan.
        ELSE UNCHANGED <<scans, owners, outcome>>  \* Freeze the observation at commit or abort.
\* Before commit the handle must be shared exactly with the open scans.
INV_Owners == scans = owners
\* A finished write must have committed exactly when every scan was released.
INV_Commit == outcome # "pending" => ((outcome = "commit") = (scans = {}))
====
