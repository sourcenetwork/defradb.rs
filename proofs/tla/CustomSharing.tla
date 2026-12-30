---------------------------- MODULE CustomSharing -----------------------------
\* Rust: crates/foundation/workers/src/placement/mod.rs, plan and custom.
\* Restrict two custom masks before deciding if the workers must share a CPU.
EXTENDS FiniteSets                                          \* Count the choices in each mask.
CONSTANT Fault                                               \* Select an incorrect decision.
VARIABLES phase, left, right, a, b, note                       \* Original and effective masks and reported CPU set.
vars == <<phase, left, right, a, b, note>>                    \* Complete state.
Allowed == {0, 1}                                            \* Only two CPUs are available.
Masks == SUBSET {0, 1, 8, 9}                                 \* Also allow out-of-topology CPU identifiers.
Init == /\ phase = "restrict" /\ left \in Masks /\ right \in Masks \* Every pair of masks.
        /\ a = {} /\ b = {} /\ note = {}                     \* No placement yet.
Restrict == /\ phase = "restrict" /\ phase' = "report"        \* Compute actual affinities.
            /\ a' = left \cap Allowed /\ b' = right \cap Allowed \* Disallowed CPUs cannot help.
            /\ UNCHANGED <<left, right, note>>                \* Preserve raw choices for the check.
Forced(x,y) == IF Cardinality(x) = 1 /\ x = y THEN x ELSE {}  \* Only equal singletons force a collision.
Report == /\ phase = "report" /\ phase' = "done"             \* Produce one note for a forced pair.
          /\ note' = CASE Fault = "raw" -> Forced(left,right) \* Wrongly inspect the original masks.
                       [] Fault = "overlap" -> a \cap b       \* Overlap may still permit separate placement.
                       [] Fault = "silent" -> {}              \* Old plan omitted the report.
                       [] OTHER -> Forced(a,b)                \* Use effective singletons.
          /\ UNCHANGED <<left, right, a, b>>                  \* Diagnostics never change the plan.
Next == Restrict \/ Report                                    \* Two stages.
\* A CPU is named exactly when it is the only allowed choice of both workers.
INV_Sharing == phase = "done" => note = {cpu \in Allowed : left \cap Allowed = {cpu} /\ right \cap Allowed = {cpu}} \* No false positives or omissions.
Spec == Init /\ [][Next]_vars                                 \* Completed plans may stutter.
=============================================================================
