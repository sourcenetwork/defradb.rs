--------------------------- MODULE TelemetryShutdown ---------------------------
\* A node operator stops telemetry and needs a diagnostic for each failed provider.
\* The handle must never skip the tracer because the meter failed, hide either failure or swap their names.
\* Already stopped must never look like a new failure. Success and absent providers must never warn.
\* Rust: crates/building-blocks/telemetry/src/handle.rs
\* `shutdown_providers`, `report_shutdown`
CONSTANT Fault                                                    \* A red run changes one shutdown decision.
VARIABLES phase, meter, tracer, first, second                      \* Keep the two results in provider order.
vars == <<phase, meter, tracer, first, second>>                     \* Track every part of one handle shutdown.
Outcomes == {"absent", "ok", "stopped", "failed"}                  \* The SDK answers only for installed providers.
Expected(o) == <<o # "absent", IF o \in {"absent", "ok"} THEN "quiet" ELSE o>> \* Observe the attempt and the reason for warning.
Stop(o, name) == <<o # "absent",                                   \* Attempt every installed provider.
    CASE o = "failed" -> IF Fault = name THEN "quiet" ELSE "failed" \* A failure names the provider that returned it.
      [] o = "stopped" -> IF Fault = "repeat" THEN "failed" ELSE "stopped" \* A repeat is not a new failure.
      [] OTHER -> IF Fault = "noise" THEN "failed" ELSE "quiet">>   \* Both success and absence stay quiet.
Init == /\ phase = "start"                                         \* No provider has been contacted.
        /\ meter \in Outcomes /\ tracer \in Outcomes                 \* Each provider can return any outcome independently.
        /\ first = "pending" /\ second = "pending"                   \* Neither diagnostic is known yet.
Next == /\ UNCHANGED <<meter, tracer>>                              \* This shutdown retains its original inputs.
        /\ \/ /\ phase = "start" /\ phase' = "meter"                 \* Stop the meter first.
              /\ first' = Stop(meter, "meter") /\ UNCHANGED second  \* Retain the meter's own result.
           \/ /\ phase = "meter" /\ phase' = "done"                  \* Try the tracer even after a meter error.
              /\ first' = IF Fault = "swap" THEN Stop(tracer, "tracer") ELSE first \* The meter keeps its own name.
              /\ second' = IF Fault = "skip" /\ meter = "failed"    \* Only the early-return fault skips a tracer attempt.
                           THEN <<FALSE, "quiet">> ELSE Stop(tracer, "tracer") \* Retain the second result separately.
\* Each provider was attempted exactly when present and has its own truthful diagnostic.
INV_ShutdownReports == phase = "done" =>                           \* Both observations are final after shutdown.
    <<first, second>> = <<Expected(meter), Expected(tracer)>>        \* Compare the two named outcomes independently.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
