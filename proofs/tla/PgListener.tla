---------------------------- MODULE PgListener -----------------------------
\* Rust: crates/entry-points/cli/src/config/mod.rs, Config::load_from_file;
\* crates/entry-points/cli/src/main.rs, run. Diagnose a dropped listener once.
EXTENDS Naturals                                               \* Count printed warnings.
CONSTANT Fault                                                  \* Choose a broken configuration path.
VARIABLES phase, enabled, address, saved, warn, printed           \* YAML field, feature, loader output and messages.
vars == <<phase, enabled, address, saved, warn, printed>>         \* Complete state.
Init == /\ phase = "load" /\ enabled \in BOOLEAN                \* Either CLI build.
        /\ address \in {"missing", "", "127.0.0.1:55432"}      \* Absent, disabled or requested.
        /\ saved = "" /\ warn = FALSE /\ printed = 0            \* No listener or messages yet.
Requested == address # "missing" /\ address # ""               \* Only a nonempty setting asks for a listener.
Load == /\ phase = "load" /\ phase' = "log"                    \* Normalize then deserialize the section.
        /\ saved' = IF enabled /\ Requested /\ Fault # "drop" THEN address ELSE "" \* Preserve supported addresses.
        /\ warn' = CASE Fault = "silent" -> FALSE               \* Drop the request without warning.
                      [] Fault = "empty" -> ~enabled           \* Warn even at defaults.
                      [] Fault = "supported" -> Requested       \* Ignore the feature gate.
                      [] OTHER -> ~enabled /\ Requested         \* Report exactly unsupported requests.
        /\ UNCHANGED <<enabled, address, printed>>                \* No output until logging starts.
Log == /\ phase = "log" /\ phase' = "done"                     \* Run after logging initialization.
       /\ printed' = IF warn THEN (IF Fault = "duplicate" THEN 2 ELSE 1) ELSE 0 \* Emit each warning once.
       /\ UNCHANGED <<enabled, address, saved, warn>>             \* The logger does not rewrite the address.
Next == Load \/ Log                                             \* Two stages.
\* An unsupported request produces exactly one warning, otherwise the CLI stays quiet.
INV_Listener == phase = "done" =>                              \* Compare observable outcomes.
    /\ printed = (IF ~enabled /\ Requested THEN 1 ELSE 0)        \* No silent loss or false alarm.
    /\ saved = (IF enabled /\ Requested THEN address ELSE "")    \* Supported settings survive.
Spec == Init /\ [][Next]_vars                                   \* No other transitions.
=============================================================================
