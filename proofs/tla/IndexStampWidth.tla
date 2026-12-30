--------------------------- MODULE IndexStampWidth ---------------------------
\* A native reader or writer inspects the index format stamp before opening.
\* It must never expose or rewrite a store with a damaged stamp. Valid current
\* and legacy widths keep their routes; an absent stamp must still be probed.
\* Rust: crates/engine/storage/src/backends/regolith/rewrite/mod.rs inspect, check_read_only, settle
CONSTANT Fault                                                         \* Each red control breaks one decision.
VARIABLES phase, width, mode, route, visible, changed                    \* Observe the two open modes and whether either changes data.
vars == <<phase,width,mode,route,visible,changed>>                       \* Track the verdict through open.
Init == /\ phase = "inspect" /\ mode \in {"read","write"}               \* A reader or writer opens a native store.
        /\ width \in {"missing","0","3","4","5","10","31","32","33"}                     \* Sample both boundaries, absence and damage.
        /\ route = "none" /\ visible = FALSE /\ changed = FALSE          \* No records have been exposed or changed.
Inspect == /\ phase = "inspect" /\ phase' = "open"                     \* Select a route using the on-disk shape.
           /\ route' = CASE width = "missing" -> IF Fault = "probe" THEN "plain" ELSE "probe" \* Absent is not current.
                          [] width = "4" -> IF Fault = "plain" THEN "refuse" ELSE "plain" \* Keep native stores readable.
                          [] width = "32" -> IF Fault = "legacy" THEN "plain" ELSE "legacy" \* Keep legacy handling.
                          [] OTHER -> IF Fault = "width" THEN "plain" ELSE "refuse" \* Stop before using an unknown shape.
           /\ UNCHANGED <<width,mode,visible,changed>>                   \* The inspection does not mutate the data.
Open == /\ phase = "open" /\ phase' = "done"                           \* A legacy write may convert; a read must not.
        /\ changed' = (mode = "write" /\ (route = "legacy" \/ Fault = "rewrite")) \* The damaged case must not be rewritten.
        /\ visible' = (route \in {"plain","probe"} \/ changed' \/ (mode = "read" /\ Fault = "expose")) \* No unsupported snapshot.
        /\ UNCHANGED <<width,mode,route>>                                \* The original shape remains evidence.
Next == Inspect \/ Open                                                  \* Both callers inspect before opening.
\* Only recognized shapes may advance to their intended open or probe route.
INV_Format == phase = "done" =>                                         \* Judge both modes on the same stamp.
  CASE width = "missing" -> route = "probe"                             \* Absence still invokes the probe.
    [] width = "4" -> visible /\ ~changed                                   \* Plain records open untouched.
    [] width = "32" -> route = "legacy" /\ (changed = (mode = "write"))   \* Legacy handling remains distinct.
    [] OTHER -> ~visible /\ ~changed                                     \* Neither mode may use or rewrite damaged data.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
