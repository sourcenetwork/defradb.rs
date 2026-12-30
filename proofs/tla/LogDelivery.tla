--------------------------- MODULE LogDelivery ---------------------------
\* An operator sends text or JSON logs to stdout or stderr while a command runs.
\* Losing any event must never go unnoticed when logging finishes, even after a successful retry.
\* Repeated failures must not flood the operator, change the command result, recurse through the
\* logger or append a diagnostic to machine-readable output. A healthy writer must not cause warnings.
\* Rust: crates/entry-points/cli/src/logging/mod.rs
\* `finish`, `log_layer`
\* Rust: crates/entry-points/cli/src/logging/writer.rs
\* `write`, `write_all`, `flush`
\* Rust: crates/entry-points/cli/src/main.rs
\* `run`
EXTENDS Naturals                                               \* Count lost events and shutdown reports.
CONSTANT Fault                                                 \* Break one reporting rule per run.
VARIABLES phase, format, stream, command, lost, noted, reports, exit, channel \* Observe the output and command status separately.
vars == <<phase, format, stream, command, lost, noted, reports, exit, channel>> \* Keep the original result for comparison.
Init == /\ phase = "first" /\ format \in {"json", "text"}      \* Both formatters use the selected writer.
        /\ stream \in {"stdout", "stderr"} /\ command \in {0, 1} \* Either command result must survive.
        /\ lost = 0 /\ noted = FALSE /\ reports = 0             \* A fresh logger has seen no losses.
        /\ exit = command /\ channel = "none"                  \* No diagnostic has been written.
Write(fail) == /\ phase \in {"first", "second"}                \* Each write may succeed or fail.
               /\ phase' = IF phase = "first" THEN "second" ELSE "finish" \* Give one later event a chance to hide the first.
               /\ lost' = IF fail THEN lost + 1 ELSE lost        \* Record what actually reached the sink.
               /\ noted' = IF Fault = format \/ Fault = stream THEN FALSE \* A broken output path forgets a failure.
                           ELSE IF Fault = "reset" THEN fail ELSE noted \/ fail \* A later success cannot clear the indication.
               /\ UNCHANGED <<format, stream, command, reports, exit, channel>> \* No logging from the error handler.
Finish == /\ phase = "finish" /\ phase' = "done"               \* Shutdown consumes the saved indication once.
          /\ reports' = IF Fault = "repeat" THEN lost ELSE IF noted \/ Fault = "spurious" THEN 1 ELSE 0 \* Coalesce all failed events.
          /\ exit' = IF noted /\ Fault = "status" THEN 1 ELSE command \* Do not turn success into a failed operation.
          /\ channel' = IF ~noted THEN "none" ELSE IF Fault = "recurse" THEN "logger" ELSE IF Fault = "payload" THEN "stdout" ELSE "diagnostic" \* Report outside the failed logger.
          /\ UNCHANGED <<format, stream, command, lost, noted>>   \* Retain the original command and sink history.
Next == (\E f \in BOOLEAN : Write(f)) \/ Finish                    \* Two writes followed by a single finish.
\* Only a real loss earns a single separate diagnostic, never a change to the command status.
INV_Log == phase = "done" =>                                   \* Observe all completed combinations.
    /\ exit = command                                           \* Logging cannot rewrite the outcome.
    /\ reports = IF lost > 0 THEN 1 ELSE 0                      \* Warn exactly once for one or more dropped events.
    /\ channel = IF lost > 0 THEN "diagnostic" ELSE "none"    \* No warning on the ordinary output stream.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
