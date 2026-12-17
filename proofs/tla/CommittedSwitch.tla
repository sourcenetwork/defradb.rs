---- MODULE CommittedSwitch ----
\* A new node has started after a successful switch. Publishing its terms
\* can still fail. The caller must keep the receipt and the host must know
\* where the new node listens, even when its RPC link stays closed.
\* Rust: crates/engine/vera-embedded/src/host/switch.rs
\* HostedNode::switch returns the receipt. Settling::settle records the address.
CONSTANTS KeepReceipt, BindFirst       \* Each switch enables one safeguard.
VARIABLES phase, address, result      \* Track what the caller can observe.
vars == <<phase, address, result>>    \* State carried between steps.
Init == /\ phase = "committed"        \* The replacement already runs.
        /\ address = "old"            \* The host still remembers its predecessor.
        /\ result = "pending"         \* The caller awaits settlement.
Settle == /\ phase = "committed"      \* Only one settlement per switch.
          /\ phase' \in {"published", "unreadable"} \* Either terms read is possible.
          /\ address' = IF BindFirst \/ phase' = "published"
                        THEN "new" ELSE "old" \* A late bind misses failed reads.
          /\ result' = IF KeepReceipt \/ phase' = "published"
                       THEN "receipt" ELSE "error" \* A propagated error hides success.
Spec == Init /\ [][Settle]_vars       \* Settle once or wait.
\* A completed settlement must return the original success.
INV_Receipt == phase = "committed" \/ result = "receipt"
\* The recorded address must follow the running replacement.
INV_Bound == phase = "committed" \/ address = "new"
====
