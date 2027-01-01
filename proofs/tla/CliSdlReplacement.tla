--------------------------- MODULE CliSdlReplacement ---------------------------
\* An SDL author can allow an existing schema to be replaced.
\* A partial write must never reach the destination. Failed publication must never erase the old file or leave a temporary file.
\* A new schema uses ordinary creation permissions; replacing a private file must not widen access.
\* Rust: crates/entry-points/cli/src/commands/sdl.rs
\* `write_output`, `write_output_with`
\* Rust: crates/entry-points/cli/src/commands/wizard/replace_file.rs
\* `replace_output`, `keep_permissions`
CONSTANT Fault                                                       \* Each red run weakens one publication rule.
VARIABLES phase, failure, visible, temporary, initial, creation, mode, staged \* The output name and its staging file have separate modes.
vars == <<phase,failure,visible,temporary,initial,creation,mode,staged>> \* Follow one replacement and the caller's creation policy.
Before == IF initial = "absent" THEN "absent" ELSE "old"             \* Only a previously published file has old contents.
Init == /\ phase = "start"                                            \* The author permitted replacement.
        /\ failure \in {"write", "sync", "rename", "none"}            \* Choose a failure point or a complete attempt.
        /\ initial \in {"absent","owner","group"}                      \* A missing file or two existing access levels.
        /\ creation \in {"owner","group","public"}                     \* Permission after the system applies the caller's umask.
        /\ visible = Before /\ mode = initial /\ staged = "absent"     \* The output still has its original state.
        /\ temporary = FALSE                                          \* Nothing is staged yet.
Stage == /\ phase = "start"                                           \* Begin writing beside the destination.
         /\ phase' = "prefix"                                         \* A prefix has been written.
         /\ temporary' = TRUE                                         \* The writer owns private staging space.
         /\ visible' = IF Fault = "truncate" THEN "prefix" ELSE Before \* A direct write would expose the partial schema.
         /\ staged' = IF initial="absent" /\ Fault#"private" THEN creation ELSE "owner" \* Only new paths request the normal creation mode.
         /\ UNCHANGED <<failure,initial,creation,mode>>                 \* The public mode has not changed.
Finish == /\ phase = "prefix"                                         \* Finish writing and try to publish once.
          /\ phase' = "done"                                          \* Cleanup must be complete on return.
          /\ visible' = IF failure = "none" THEN "new"                 \* Complete data can replace the old name.
                        ELSE IF Fault = "early" THEN "prefix"         \* Publishing a failed write exposes incomplete data.
                        ELSE IF failure = "rename" /\ Fault = "unlink" THEN "absent" ELSE Before \* Never unlink before replacement.
          /\ mode' = IF failure # "none" THEN initial                 \* A failed attempt preserves the old permissions.
                     ELSE IF initial="absent" \/ Fault="forget" THEN staged ELSE initial \* Copy permissions only from an existing file.
          /\ staged' = "absent"                                      \* Discard the temporary mode after publication or cleanup.
          /\ temporary' = (failure # "none" /\ Fault = "leak")          \* Retaining a failed staging file is observable.
          /\ UNCHANGED <<failure,initial,creation>>                    \* Compare the result with the original request.
Next == Stage \/ Finish                                               \* Stage first; publish or discard second.
\* Readers must see only a complete schema, and a returned attempt must leave no temporary file.
INV_Visible == /\ visible = IF phase = "done" /\ failure = "none" THEN "new" ELSE Before \* Visibility changes only on success.
               /\ mode = IF visible="new" /\ initial="absent" THEN creation ELSE initial \* Only a fresh output takes its mode from the umask.
               /\ (phase = "done" => ~temporary)                       \* Neither outcome leaves a leftover file.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
