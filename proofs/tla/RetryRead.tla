--------------------------- MODULE RetryRead --------------------------------
\* Rust: crates/engine/storage/src/stores/peerstore.rs, RegisterScopeMarkerAttempt::run,
\* load_scope_markers, push_retry_marker_stats and admit_push_scope.
\* Model one peer with a new registration or an existing marker to read.
\* A bad schedule must never become an initial clock, a missing marker or an ordinary wait.
CONSTANT Fault                                                  \* Select a silent fallback.
VARIABLES phase, op, row, request, result, marker, stored          \* Request, response and effects on durable work.
vars == <<phase, op, row, request, result, marker, stored>>        \* Complete state.
Init == /\ phase = "read" /\ op \in {"write", "page", "admit", "stats"} \* All consumers of structured state.
        /\ row \in {"missing", "bad", "ready", "future"}      \* Absent, invalid or valid peer schedule.
        /\ request \in (IF op = "write" THEN {"bad", "ready", "hint"} ELSE {"ready"}) \* Supplied bytes matter only on write.
        /\ result = "none" /\ marker = FALSE /\ stored = row     \* No new marker before registration.
NeedsStored == op # "write" \/ request = "hint"               \* A marker-only write does not consult the clock.
Bad == (row = "bad" /\ NeedsStored) \/ request = "bad"                           \* Independent error oracle.
Read == /\ phase = "read" /\ phase' = "finish"                  \* Parse the supplied and stored schedules.
        /\ result' = CASE request = "bad" /\ Fault # "input" -> "error" \* Do not replace bad input by a fresh schedule.
                       [] row = "bad" /\ NeedsStored /\ Fault # op -> "error"  \* Report a malformed durable row.
                       [] op = "admit" -> IF row = "ready" THEN "yes" ELSE "no" \* Missing and future are ordinary waits.
                       [] op = "page" /\ row = "missing" -> "initial" \* Absence alone permits the initial cursor.
                       [] OTHER -> "ok"                          \* Other valid requests succeed.
        /\ UNCHANGED <<op,row,request,marker,stored>>            \* No partial write while decoding.
Finish == /\ phase = "finish" /\ phase' = "done"                \* Commit only successful registration.
          /\ marker' = (op = "write" /\ (result = "ok" \/ Fault = "leak")) \* No marker on failure.
          /\ stored' = IF marker' /\ row = "missing" THEN request ELSE row \* No replacement clock on failure.
          /\ UNCHANGED <<op,row,request,result>>                \* Preserve the response.
Next == Read \/ Finish                                          \* Read, then publish.
\* Invalid schedules fail without changes; normal waits and initial pages retain their meaning.
INV_RetryRead == phase = "done" =>                             \* Compare all visible outcomes.
    /\ (result = "error") = Bad                                \* No silent fallback or false error.
    /\ marker = (op = "write" /\ ~Bad)                          \* Registration is atomic.
    /\ ((row = "bad" \/ Bad) => stored = row)                                    \* Preserve even corrupt bytes.
    /\ (result = "initial") = (op = "page" /\ row = "missing") \* Do not reset a stored cursor.
    /\ (result = "no") = (op = "admit" /\ row \in {"missing", "future"}) \* Ordinary waits only.
Spec == Init /\ [][Next]_vars                                   \* Stuttering is harmless.
=============================================================================
