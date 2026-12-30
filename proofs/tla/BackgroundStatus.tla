------------------------- MODULE BackgroundStatus -----------------------------
\* Rust: crates/foundation/workers/src/pool/background.rs, spawn_background,
\* Background::is_finished, abort and poll. No poll between launch and exit.
CONSTANT Fault                                              \* One status or result bug.
VARIABLES phase, cause, owned, visible, result                \* Task ownership and observable result.
vars == <<phase, cause, owned, visible, result>>             \* Complete state.
Init == /\ cause \in {"return", "abort", "shutdown", "refused"} \* All end paths.
        /\ phase = "launch" /\ owned = TRUE                 \* The factory retains the signal.
        /\ visible = FALSE /\ result = "pending"            \* No polling has happened.
Start == /\ phase = "launch" /\ phase' = "running"          \* Launch itself is done.
         /\ owned' = (cause # "refused")                    \* The daemon keeps its signal.
         /\ visible' = (~owned' \/ Fault = "launch")        \* Launch alone is not completion.
         /\ UNCHANGED <<cause, result>>                      \* No result consumed.
End == /\ phase = "running" /\ phase' = "ended"             \* Finish without a handle poll.
       /\ owned' = FALSE /\ UNCHANGED cause                  \* All terminal paths release the signal.
       /\ visible' = (~owned' /\ Fault # "stale")            \* Status must already be observable.
       /\ result' = IF cause \in {"return", "abort"} THEN "ok" ELSE "stopped" \* Keep the cause.
Await == /\ phase = "ended" /\ phase' = "done"            \* First explicit poll after observing status.
         /\ result' = IF Fault = "consume" THEN "taken" ELSE result \* Status is not an await.
         /\ UNCHANGED <<owned, visible, cause>>              \* The task stays finished.
Next == Start \/ End \/ Await                                \* No hidden handle progress.
\* A live daemon stays pending; every terminal path is visible without losing the original result.
INV_Status == /\ visible = (~owned)                         \* Do not confuse launch with exit.
              /\ (phase = "done" => result = IF cause \in {"shutdown", "refused"} THEN "stopped" ELSE "ok") \* Await preserves outcomes.
Spec == Init /\ [][Next]_vars                                \* Repeated checks are harmless.
=============================================================================
