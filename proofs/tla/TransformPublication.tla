--------------------------- MODULE TransformPublication ---------------------------
\* A writer registers a Wasm transform while another caller removes it.
\* Once they finish, a reader must never find a listed transform without its pipeline,
\* or execute a pipeline different from the listed modules. An in-flight call keeps its original pipeline.
\* Rust: crates/foundation/lens/src/wasm.rs
\* `add`, `add_with_id`, `register`, `pipeline`, `list`, `has_transform`, `remove`
EXTENDS Naturals                                                \* Zero means absent; one and two distinguish module lists.
CONSTANT Fault                                                  \* Break one part of the registration contract.
VARIABLES phase, api, removed, pipeline, listed, held            \* Observe publication, listing and a running call separately.
vars == <<phase, api, removed, pipeline, listed, held>>         \* Keep one ID throughout the interleaving.
Init == /\ phase = "ready" /\ removed = FALSE                   \* Both callers can start.
        /\ api \in {"explicit", "derived"}                      \* Both registration APIs publish modules.
        /\ pipeline = 0 /\ listed = 0 /\ held = 0               \* The transform does not exist yet.
Publish == /\ phase = "ready" /\ phase' = "published"         \* Make the compiled pipeline available.
           /\ pipeline' = 1 /\ held' = 1                       \* A third caller immediately starts a call.
           /\ listed' = IF Fault = api THEN 0 ELSE 1            \* A split publisher postpones the listing.
           /\ UNCHANGED removed                                 \* The competing removal may run before or after this step.
Return == /\ phase = "published" /\ phase' = "returned"        \* The registering caller returns.
          /\ listed' = IF Fault = api THEN 1 ELSE listed        \* A late listing can resurrect an already removed entry.
          /\ UNCHANGED <<removed, pipeline, held>>               \* A return cannot create a new running call.
Remove == /\ ~removed /\ phase # "done"                        \* Remove at any point before the final read.
          /\ removed' = TRUE /\ UNCHANGED phase                 \* Mark this competing operation complete.
          /\ pipeline' = IF Fault = "orphan" THEN pipeline ELSE 0 \* Always retire executable work with its metadata.
          /\ listed' = IF Fault = "ghost" THEN listed ELSE 0    \* Never retain a listing alone.
          /\ held' = IF Fault = "cancel" THEN 0 ELSE held       \* The old call owns its pipeline independently.
Read == /\ removed /\ phase = "returned" /\ phase' = "done"   \* Read after both competing operations finish.
        /\ listed' = IF Fault = "mismatch" /\ listed = 1 THEN 2 ELSE listed \* Wrong source bytes must be detected as well.
        /\ UNCHANGED <<removed, pipeline, held>>                 \* The read cannot change an executable or running call.
Next == /\ UNCHANGED api /\ (Publish \/ Return \/ Remove \/ Read)   \* Enumerate every ordering for both entry points.
\* A completed removal must not split lookup and listing or invalidate an already held call.
INV_Entry == phase = "done" => listed = pipeline /\ held = 1   \* Compare concrete source identities, not just presence.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
