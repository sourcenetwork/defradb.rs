---- MODULE CommittedSwitch ----
\* A switch finishes. The host checks whether a node survived, records its
\* address and reads its terms. A read error closes RPC but must not replace
\* the outcome of the switch or leave the previous address on a live node.
\* Rust: crates/engine/vera-embedded/src/host/switch.rs
\* HostedNode::switch returns the outcome. Settling::settle publishes the node.
CONSTANTS KeepReceipt, BindFirst  \* The old paths propagated errors or bound late.
VARIABLES phase, outcome, running, address, result  \* Host and caller observations.
vars == <<phase, outcome, running, address, result>>  \* State at each step.
Init == /\ phase = "settle"  \* The operation has ended but the caller still waits.
        /\ outcome \in {"receipt", "refused", "elapsed", "stopped", "runtime"}
        /\ running \in BOOLEAN  \* Cancellation can leave a live or stopped node.
        /\ outcome = "receipt" => running  \* The replacement started successfully.
        /\ address = "old"  \* The previous listener is still recorded.
        /\ result = "pending"  \* No outcome has been reported.
Settle == /\ phase = "settle"  \* Inspect the slot after the switch.
          /\ phase' = IF running THEN (IF BindFirst THEN "bind" ELSE "read")
                      ELSE "return"  \* A stopped node has nothing to publish.
          /\ UNCHANGED <<outcome, running, address, result>>  \* Only choose the next step.
Bind == /\ phase = "bind"  \* Record the listener of the live node.
        /\ address' = "new"  \* Its address replaces the previous one.
        /\ phase' = IF BindFirst THEN "read" ELSE "return"  \* Late binding follows a successful read.
        /\ UNCHANGED <<outcome, running, result>>  \* Binding cannot change the operation.
ReadTerms == /\ phase = "read"  \* Terms can become unreadable even after startup.
             /\ phase' \in {"unreadable", IF BindFirst THEN "return" ELSE "bind"}
             /\ UNCHANGED <<outcome, running, address, result>>  \* Reading leaves the binding alone.
ReadFailed == /\ phase = "unreadable"  \* Publication stops before any remaining bind.
              /\ phase' = IF KeepReceipt THEN "return" ELSE "done"  \* Early propagation bypasses dispatch.
              /\ result' = IF KeepReceipt THEN result ELSE "trust error"  \* A propagated error hides the outcome.
              /\ UNCHANGED <<outcome, running, address>>  \* The node survives a read error.
Return == /\ phase = "return"  \* Dispatch the original completion.
          /\ result' = outcome  \* Preserve the receipt or the original failure.
          /\ phase' = "done"  \* The caller has its answer.
          /\ UNCHANGED <<outcome, running, address>>  \* No further publication.
Next == Settle \/ Bind \/ ReadTerms \/ ReadFailed \/ Return  \* One host action.
Spec == Init /\ [][Next]_vars  \* Follow the host or wait.
\* Every caller gets its own switch outcome, including refusals and stops.
INV_Outcome == phase = "done" => result = outcome
\* A live replacement always has its listener recorded before returning.
INV_Bound == phase = "done" /\ running => address = "new"
====
