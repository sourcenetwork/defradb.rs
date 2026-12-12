------------------------ MODULE SubscriptionRootNesting ------------------------
\* This model chooses transport for a request with one expanded root.
\* Check cycles across the document but count named spreads only above the
\* root field. Inline wrappers do not count; work beneath the root is
\* validated by the ordinary query parser during SSE open.
\* Rust: crates/engine/query/src/subscription/operation_kind.rs
\* selected_operation_is_subscription_with_limits; subscription/root_fields.rs collect_root_fields.
EXTENDS Naturals
\* Each RED case changes one part of transport selection.
CONSTANTS CheckCycles, CheckDepth, CountInline
\* This request selects a subscription with one root; root depth and cycles vary.
VARIABLES acyclic, named, inline, phase
\* A budget of one is enough to distinguish valid and invalid walks.
Init == /\ acyclic \in BOOLEAN
        /\ named \in 0..2
        /\ inline \in 0..2
        /\ phase = "asked"
\* Use the ordinary parser's counting rule on the path to the root field.
Route == /\ phase = "asked"
         /\ phase' = IF (acyclic \/ ~CheckCycles)
                        /\ (~CheckDepth \/ named + (IF CountInline THEN inline ELSE 0) <= 1)
                     THEN "stream" ELSE "plain"
         /\ UNCHANGED <<acyclic, named, inline>>
\* The request can pause without changing the result.
Spec == Init /\ [][Route]_<<acyclic, named, inline, phase>>
\* Cycles and over-budget root expansion must not select SSE.
INV_ValidWalk == phase = "stream" => acyclic /\ named <= 1
\* Inline depth alone must never force a valid single root to plain transport.
INV_NoFalsePlain == phase = "plain" => ~acyclic \/ named > 1
=============================================================================
