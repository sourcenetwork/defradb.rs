--------------------------- MODULE CacheSizing ---------------------------
\* An input provider can panic while sizing an already fetched answer.
\* The service must never strand either joined caller or a sibling key, cache
\* an unsized value, or discard an independent cacheable result.
\* Rust: crates/building-blocks/inputs/src/service.rs Inner::cache_answer, Inner::settle_all
EXTENDS Naturals                                                     \* Count provider trips for the affected key.
CONSTANT Fault                                                       \* Spoil a single delivery rule.
VARIABLES phase, sizing, released, cached, trips                       \* Two waiters for A and one for B.
vars == <<phase, sizing, released, cached, trips>>                     \* Track keys separately from waiting callers.
Init == /\ phase = "fetched" /\ sizing \in {"panic", "skip", "keep"}  \* A may fail, decline or supply a size.
        /\ released = {} /\ cached = {} /\ trips = 1                  \* Both keys shared one fetch.
Deliver == /\ phase = "fetched" /\ phase' = "settled"                 \* Sizing runs before recording the answer.
           /\ released' = IF sizing = "panic" /\ Fault = "stuck" THEN {} \* A lost batch cannot notify anyone.
                           ELSE IF Fault = "join" THEN {1,3} ELSE {1,2,3} \* Include the joined waiter.
           /\ cached' = (IF sizing = "keep" \/ Fault = "unsized" THEN {"A"} ELSE {}) \* Only known weights are usable.
                     \cup (IF Fault = "sibling" THEN {} ELSE {"B"})   \* B always has a usable weight.
           /\ UNCHANGED <<sizing, trips>>                              \* No second fetch during delivery.
Again == /\ phase = "settled" /\ phase' = "done"                     \* A fresh caller asks for A.
         /\ trips' = IF "A" \in cached \/ Fault = "reuse" THEN trips ELSE trips + 1 \* A released flight cannot catch new callers.
         /\ UNCHANGED <<sizing, released, cached>>                      \* Observe the original batch before refilling.
Next == Deliver \/ Again                                               \* Settle first, request again second.
\* Every fetched answer must arrive; only measured keys may satisfy the next request.
INV_Delivery == /\ (phase # "fetched" => released = {1,2,3})           \* Nobody waits for a deadline.
                /\ (phase # "fetched" => cached = (IF sizing = "keep" THEN {"A","B"} ELSE {"B"})) \* Isolate cache decisions.
                /\ (phase = "done" => trips = (IF sizing = "keep" THEN 1 ELSE 2)) \* A missing cache entry costs a new trip.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
