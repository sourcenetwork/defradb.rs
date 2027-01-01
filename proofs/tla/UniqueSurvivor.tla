------------------------- MODULE UniqueSurvivor -------------------------
\* Replicas merge documents that claim the same unique value. A lookup shows the first live public ID.
\* Removing a holder must never erase another one, let a local duplicate through, or choose by local arrival order.
\* Upgrade and replay must never lose a surviving claim, skip an older repair or rebuild unaffected indexes.
\* Rust: crates/database/db/src/index/manager/unique.rs
\* `save_resolving_unique_conflict`, `save_healing_stale_unique`
\* Rust: crates/engine/storage/src/index/unique.rs
\* `UniqueIndex::save_holders`, `UniqueIndex::delete`, `UniqueIndex::update`, `UniqueIndex::holders`
\* Rust: crates/database/db/src/definition/migration/format.rs
\* `rebuild_indexes_owed`
\* Two or three public IDs claim one value. The first received has the
\* smallest local ID. Rebuild and ordinary replay must both preserve losers.
EXTENDS Naturals, FiniteSets                                                       \* Public ranks and finite holder sets.
CONSTANT Mode                                                                      \* Each negative run changes one decision.
VARIABLES phase,format,arrivals,live,kept,owner,allowed,repair                       \* Separate live documents from the physical slot.
vars == <<phase,format,arrivals,live,kept,owner,allowed,repair>>                      \* All observations in a snapshot.
First(S) == IF S={} THEN 0 ELSE CHOOSE x \in S : \A y \in S : x <= y                \* Lowest public ID, never a local rank.
Init == /\ phase="start" /\ format \in {5,7,8,9,10}                                \* Previous encoding boundaries and fresh stores.
        /\ arrivals={} /\ live={} /\ kept={} /\ owner=0 /\ allowed=TRUE /\ repair={} \* No active claim yet.
Rebuild == /\ phase="start" /\ phase' \in {"merge","damaged"}                       \* Some slots contain zero bytes, unlike a missing key.
           /\ allowed'=(phase'="merge") /\ UNCHANGED <<format,arrivals,live,kept,owner>> \* A damaged key still blocks a claim.
           /\ repair'=(IF format < 10 /\ Mode # "Old" THEN {"unique"} ELSE {})      \* Rebuild old winner-only entries.
                \cup (IF format < 9 /\ Mode # "Id" THEN {"id"} ELSE {})             \* Keep the identity repair boundary.
                \cup (IF format < 8 /\ Mode # "Json" THEN {"json"} ELSE {})         \* Preserve JSON repairs too.
                \cup (IF Mode="All" THEN {"unrelated"} ELSE {})                    \* Do not rebuild other indexes.
Reject == /\ phase="damaged"                                                        \* A peer attempts to claim an empty slot.
          /\ phase'=(IF Mode="Decode" THEN "retry" ELSE "refused")                  \* No owner can be decoded; reject rather than retry.
          /\ UNCHANGED <<format,repair,arrivals,live,kept,owner,allowed>>            \* Refusal does not repair the key.
Clean == /\ phase="refused"                                                         \* Delete the damaged entry.
         /\ phase'=(IF Mode="Stuck" THEN "retry" ELSE "merge")                       \* No encoded holder list needs decoding.
         /\ allowed'=(phase'="merge") /\ UNCHANGED <<format,repair,arrivals,live,kept,owner>> \* Only now is the slot free.
Merge == /\ phase="merge" /\ UNCHANGED <<format,repair>>                             \* Replay live documents in any order.
         /\ \E d \in {1,2,3} \ live :                                               \* Merge one more document.
              /\ live'=live \cup {d} /\ arrivals'=arrivals \cup {d}                   \* Incoming documents remain live.
              /\ kept'=(IF Mode="Forget" THEN {First(live')} ELSE kept \cup {d})     \* Keep every competitor.
              /\ owner'=(IF Mode="Local" /\ owner # 0 THEN owner ELSE First(kept')) \* Do not rank by arrival.
              /\ allowed'=FALSE /\ phase' \in (IF Cardinality(live')=3 THEN {"replay"} ELSE {"merge","replay"}) \* Local duplicate is refused.
Replay == /\ phase="replay" /\ phase'="remove" /\ UNCHANGED <<format,repair,arrivals,live,owner,allowed>> \* Receive the winner again.
          /\ \E spelling \in {"text","bytes","optional"} :                           \* Re-read the same encoded text key.
               kept'=(CASE Mode="Replay" -> {owner}                                  \* Wrongly replace all holders with the winner.
                        [] Mode="Alias" /\ spelling#"text" -> kept \ {owner}          \* Wrongly delete before noticing the same destination.
                        [] OTHER -> kept)                                             \* Equal physical keys need no move.
Remove == /\ phase="remove" /\ UNCHANGED <<format,repair,arrivals>>                   \* Delete or move one document.
          /\ \E d \in live :                                                        \* Try the winner and all other holders.
               /\ live'=live \ {d}                                                  \* A moved value is absent from this slot.
               /\ kept'=(IF Mode="Clear" /\ d=owner THEN {} ELSE                     \* Do not clear a contested value.
                         IF Mode="Loser" /\ d # owner THEN kept ELSE kept \ {d})     \* Remove losers too.
               /\ owner'=(IF Mode="Vacant" /\ d=owner THEN 0 ELSE First(kept'))     \* Promote the next public ID.
               /\ allowed'=(kept'={} \/ Mode="Duplicate")                           \* Free the key only after the last removal.
               /\ phase'=(IF live'={} THEN "done" ELSE "remove")                     \* Continue through final release.
Next == Rebuild \/ Reject \/ Clean \/ Merge \/ Replay \/ Remove                       \* An empty entry can be cleared before normal operation.
\* Each step must preserve the live claimants, their public winner and exactly the repairs owed by this format.
INV_Holders == /\ kept=live /\ owner=First(live)                                    \* Scan and lookup agree on the public minimum.
               /\ phase#"retry"                                                      \* Empty values must not cause a retryable decode error.
               /\ allowed=(live={} /\ phase \notin {"damaged","refused"})             \* No claims and no damaged slot blocking the key.
               /\ (phase # "start" => repair=(CASE format<8 -> {"unique","id","json"} \* All three independent obligations.
                                                    [] format=8 -> {"unique","id"}  \* ID fields and unique values.
                                                    [] format=9 -> {"unique"}       \* Only unique values change in format ten.
                                                    [] OTHER -> {}))               \* No encoding work on current stores.
Spec == Init /\ [][Next]_vars                                 \* Every completed history frees the slot after all claimants leave. Compare the lookup and local refusal with the live set after each step.
================================================================================
