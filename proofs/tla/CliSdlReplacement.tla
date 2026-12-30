--------------------------- MODULE CliSdlReplacement ---------------------------
\* An SDL author can allow an existing schema to be replaced.
\* A partial write must never reach the destination. Failed publication must never erase the old file or leave a temporary file.
\* Rust: crates/entry-points/cli/src/commands/sdl.rs write_output, write_output_with
CONSTANT Fault                                                       \* Each red run weakens one publication rule.
VARIABLES phase, failure, visible, temporary                          \* Track the public name and the private file separately.
vars == <<phase, failure, visible, temporary>>                        \* All four values describe one attempt.
Init == /\ phase = "start"                                            \* The author permitted replacement.
        /\ failure \in {"write", "sync", "rename", "none"}            \* Choose a failure point or a complete attempt.
        /\ visible = "old"                                            \* The previous schema is complete.
        /\ temporary = FALSE                                          \* Nothing is staged yet.
Stage == /\ phase = "start"                                           \* Begin writing beside the destination.
         /\ phase' = "prefix"                                         \* A prefix has been written.
         /\ temporary' = TRUE                                         \* The writer owns private staging space.
         /\ visible' = IF Fault = "truncate" THEN "prefix" ELSE "old" \* A direct write would damage the old file now.
         /\ UNCHANGED failure                                         \* The same failure point still applies.
Finish == /\ phase = "prefix"                                         \* Finish writing and try to publish once.
          /\ phase' = "done"                                          \* Cleanup must be complete on return.
          /\ visible' = IF failure = "none" THEN "new"                 \* Complete data can replace the old name.
                        ELSE IF Fault = "early" THEN "prefix"         \* Publishing a failed write exposes incomplete data.
                        ELSE IF failure = "rename" /\ Fault = "unlink" THEN "absent" ELSE "old"  \* Never unlink before replacement.
          /\ temporary' = (failure # "none" /\ Fault = "leak")          \* Retaining a failed staging file is observable.
          /\ UNCHANGED failure                                        \* The outcome belongs to this attempt.
Next == Stage \/ Finish                                               \* Stage first; publish or discard second.
\* Readers must see only a complete schema, and a returned attempt must leave no temporary file.
INV_Visible == /\ visible = IF phase = "done" /\ failure = "none" THEN "new" ELSE "old"  \* Visibility changes only on success.
               /\ (phase = "done" => ~temporary)                       \* Neither outcome leaves a leftover file.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
