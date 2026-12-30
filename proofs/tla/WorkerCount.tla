---------------------------- MODULE WorkerCount ----------------------------
\* Rust: cli/src/config/workers.rs deserialize_count and pool_config.
\* Sentinel results: -5 pending, -4 default, -3 auto, -2 refusal.
\* Abstract the native upper bound as four; five is a positive overflow.
EXTENDS Integers                                         \* Include invalid signed inputs.
CONSTANT Fault                                           \* One input-policy change per control.
VARIABLES form, amount, result, phase                      \* Setting, numeric payload and resolved worker mode.
vars == <<form, amount, result, phase>>                    \* All mutable state.
Init == /\ form \in {"integer", "quoted", "auto", "missing", "fraction"} \* File spelling.
        /\ amount \in {-1, 0, 1, 2, 4, 5}                 \* Both sides of the valid domain.
        /\ result = -5 /\ phase = "load"          \* No pool has started.
Expected == CASE form = "missing" -> -4           \* Only omission falls back.
                 [] form = "auto" -> -3             \* Keep the automatic setting.
                 [] form = "fraction" -> -2        \* Do not discard a fractional part.
                 [] OTHER -> IF amount \in 1..4 THEN amount ELSE -2 \* One numeric policy.
Next == /\ phase = "load"                               \* Decode before startup validation.
        /\ result' = CASE Fault = "text" /\ form = "integer" -> -2 \* Require quoting.
                       [] Fault = "fallback" /\ Expected = -2 -> -4 \* Hide an error.
                       [] Fault = "truncate" /\ form = "fraction" -> 1 \* Invent a worker count.
                       [] Fault = "range" /\ form = "integer" -> amount \* Bypass pool validation.
                       [] OTHER -> Expected             \* Keep the selected mode or refusal.
        /\ phase' = "done"                              \* Return only validated settings.
        /\ UNCHANGED <<form, amount>>                    \* No file rewrite.
INV_Count == phase = "done" => result = Expected         \* Both spellings select the same pool size.
Spec == Init /\ [][Next]_vars                            \* Pausing cannot change the selected count.
=============================================================================
