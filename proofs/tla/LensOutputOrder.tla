--------------------------- MODULE LensOutputOrder ---------------------------
\* A caller reads the first document while a later lens step fails.
\* A ready error must not overtake a completed document. The stream must
\* release stopped work and deliver the original failure only once.
\* Rust: crates/foundation/lens/src/engine/call/stream.rs
\* `start`, `finish`, `poll_next`
EXTENDS Naturals, Sequences                                     \* Put the terminal error after every completed row.
CONSTANT Fault                                                  \* Select one broken delivery rule for each check.
VARIABLES phase, queued, late, seen, held, failed                 \* Observe notifications and the lifetime of stopped work.
vars == <<phase, queued, late, seen, held, failed>>               \* Include the chosen completion schedule.
Rows == IF queued THEN <<"row">> ELSE <<>>                       \* The guest may fail before its first row.
Init == /\ queued \in BOOLEAN /\ late \in BOOLEAN                \* Fail in this poll or during the next one.
        /\ phase = "poll" /\ held = TRUE /\ failed = FALSE       \* Work starts with its permit.
        /\ seen = <<>>                                           \* The client has not read a result.
Poll == /\ phase = "poll" /\ phase' = "stop"                   \* Deliver a ready row if work has not ended yet.
        /\ seen' = IF late THEN Rows ELSE <<>>                   \* A delayed failure cannot steal an earlier output.
        /\ UNCHANGED <<queued, late, held, failed>>              \* No terminal notification yet.
Stop == /\ phase = "stop" /\ phase' = "drain"                   \* The last stage reports an error.
        /\ held' = (Fault = "hold") /\ failed' = TRUE           \* Release work immediately, saving just the error.
        /\ seen' = IF ~late /\ Fault = "early" THEN <<"error">> ELSE seen \* Do not jump ahead of a queued row.
        /\ UNCHANGED <<queued, late>>                            \* Neither the schedule nor the original output changes.
Drain == /\ phase = "drain" /\ phase' = "done"                 \* Ask for every remaining item and then for exhaustion.
         /\ seen' = seen \o (IF late \/ Fault = "drop" THEN <<>> ELSE Rows) \* Read each previously unread row.
                         \o (IF Fault = "omit" THEN <<>> ELSE <<"error">>) \* The batch still fails.
                         \o (IF Fault = "repeat" THEN <<"error">> ELSE <<>>) \* There must be no second failure.
         /\ failed' = FALSE /\ UNCHANGED <<queued, late, held>>  \* No more events after the saved failure.
Next == Poll \/ Stop \/ Drain                                     \* Complete one call under the chosen schedule.
\* Stopped work cannot retain a permit, and consuming every item reveals the failure exactly once.
INV_Order == /\ (phase = "drain" => ~held /\ failed)            \* Cleanup precedes the final read.
             /\ (phase = "done" => seen = Rows \o <<"error">> /\ ~failed) \* The first result does not depend on poll timing.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
