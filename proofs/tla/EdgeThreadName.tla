--------------------------- MODULE EdgeThreadName ---------------------------
\* A native runtime owner can receive a thread name containing a zero byte.
\* It must never spawn with that name, misidentify the setting, or reject a
\* valid name. Enabling the compatibility runtime must not bypass the check.
\* Rust: crates/foundation/edge/src/platform/native.rs Owner::start
CONSTANT Fault                                                        \* Break one startup check.
VARIABLES phase, zero, compat, spawned, field                          \* The requested name and the observed startup outcome.
vars == <<phase, zero, compat, spawned, field>>                        \* Observe the owner and any compatibility bridge.
Init == /\ phase = "start" /\ zero \in {"none", "first", "middle", "last"} \* Include ordinary names and both boundary bytes.
        /\ compat \in BOOLEAN /\ spawned = FALSE /\ field = ""        \* No owner exists before validation.
Bad == zero # "none" /\ Fault # "skip" /\ ~(compat /\ Fault = "compat") \* The same native validation applies in both builds.
Next == /\ phase = "start" /\ phase' = "done"                         \* Either reject the name or start the owner.
        /\ spawned' = (~Bad /\ Fault # "reject")                      \* Never construct a native thread from an invalid name.
        /\ field' = IF Bad THEN IF Fault = "field" THEN "stack" ELSE "thread_name" ELSE "" \* Name the actionable setting.
        /\ UNCHANGED <<zero, compat>>                                  \* The caller keeps its supplied configuration.
\* A valid name starts and a bad name stops before spawning, with a specific diagnosis.
INV_Start == phase = "done" =>                                        \* Compatibility must not affect validation.
    /\ spawned = (zero = "none")                                      \* No false rejection and no bad spawn.
    /\ field = (IF zero = "none" THEN "" ELSE "thread_name")           \* Only the rejected setting needs a message.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
