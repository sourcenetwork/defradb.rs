---- MODULE ActionListingGate ----
\* A test arms a gate, starts a collection action, reads the action list,
\* and opens the gate. The database writes the record before announcing
\* entry. If the hold expires, the action can finish and the test must fail,
\* even if its read already saw a running action.
\* This models register_action_with_subject in crates/database/db/src/database/action.rs
\* and TestActionGate::enter and TestActionGate::list in tools/integration-test/src/action_gate.rs.
\* Each switch plants one bug when it is false.
CONSTANTS WaitForCommit, WaitForEntry, WaitForListing, RejectExpiry
\* These track the record, entry, read, end of the hold, and test result.
VARIABLES record, entered, observed, hold, result
\* Nothing has started and the test has no result.
Init == /\ record = FALSE
        /\ entered = FALSE
        /\ observed = "unread"
        /\ hold = "waiting"
        /\ result = "pending"
\* The operation commits the in-progress record.
Commit == /\ ~record /\ hold = "waiting"
          /\ record' = TRUE
          /\ UNCHANGED <<entered, observed, hold, result>>
\* The gate announces that the operation reached the pause.
Enter == /\ ~entered
         /\ (record \/ ~WaitForCommit)
         /\ entered' = TRUE
         /\ UNCHANGED <<record, observed, hold, result>>
\* The test captures the action list after entry.
Read == /\ (entered \/ ~WaitForEntry) /\ observed = "unread"
        /\ observed' = IF record THEN "in progress" ELSE "missing"
        /\ UNCHANGED <<record, entered, hold, result>>
\* Opening the gate lets the operation finish and remove the record.
Release == /\ entered /\ hold = "waiting"
           /\ (observed # "unread" \/ ~WaitForListing)
           /\ hold' = "released" /\ record' = FALSE
           /\ UNCHANGED <<entered, observed, result>>
\* A timeout also lets the operation finish and remove the record.
Expire == /\ entered /\ hold = "waiting"
          /\ hold' = "expired" /\ record' = FALSE
          /\ UNCHANGED <<entered, observed, result>>
\* Once the hold ends, the test reports the read or reports expiry.
Report == /\ observed # "unread" /\ hold # "waiting" /\ result = "pending"
          /\ result' = IF hold = "expired" /\ RejectExpiry
                       THEN "expiry error" ELSE observed
          /\ UNCHANGED <<record, entered, observed, hold>>
\* A step performs any one of these moves.
Next == Commit \/ Enter \/ Read \/ Release \/ Expire \/ Report
\* A read without expiry must see the committed record.
ListsRunning == observed # "missing" \/ hold = "expired"
\* An expired hold must never report a successful listing.
RejectsExpiredListing == hold = "expired" => result # "in progress"
====
