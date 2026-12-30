----------------------------- MODULE StartToggles -----------------------------
\* Rust: crates/entry-points/cli/src/commands/start/mod.rs, StartArgs, and
\* crates/entry-points/cli/src/cli.rs, bool_value_parser. Resolve each start
\* flag and the rebroadcast environment variable before starting a node.
CONSTANT Fault                                              \* One wrong parser choice.
VARIABLES phase, option, token, env, result                   \* Option, explicit text, environment and override.
vars == <<phase, option, token, env, result>>                 \* Complete state.
Yes == {"true", "1", "yes", "on"}                           \* Affirmative classes after case folding.
No == {"false", "0", "no", "off"}                           \* Negative classes.
Init == /\ phase = "parse" /\ option \in {"rest", "relay"}   \* The two start toggles.
        /\ token \in Yes \cup No \cup {"absent", "bare", "maybe", "separate"} \* Include bad syntax.
        /\ env \in IF option = "relay" THEN {"unset", "0"} ELSE {"unset"} \* Environment belongs to rebroadcast only.
        /\ result = "pending"                                \* Not parsed yet.
Source == IF token = "absent" THEN env ELSE token             \* CLI precedence.
Next == /\ phase = "parse" /\ phase' = "done"                \* Classify one token.
        /\ result' = IF Fault = option /\ Source \in {"1", "0", "yes", "no", "on", "off"} THEN "error" \* Strict parser drops shell values.
                     ELSE CASE Source \in Yes \cup {"bare"} -> "enabled" \* Bare implies true.
                            [] Source \in No -> "disabled"     \* Explicit false is an override.
                            [] Source = "unset" -> "unset"     \* Leave configuration untouched.
                            [] OTHER -> "error"               \* Refuse invalid syntax.
        /\ UNCHANGED <<option, token, env>>                   \* Keep original arguments visible.
\* The parser accepts all shell classes, preserves absence and refuses misplaced or unknown values.
INV_Toggle == phase = "done" => /\ (result = "enabled") = (token \in Yes \cup {"bare"}) \* All true spellings.
                                 /\ (result = "disabled") = (token \in No \/ (token = "absent" /\ env = "0")) \* Explicit or inherited false.
                                 /\ (result = "unset") = (token = "absent" /\ env = "unset") \* Nothing supplied.
                                 /\ (result = "error") = (token \in {"maybe", "separate"}) \* Only malformed tokens fail.
Spec == Init /\ [][Next]_vars                                \* Parsed overrides are stable.
=============================================================================
