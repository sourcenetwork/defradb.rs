--------------------------- MODULE BrowserSchemaGate ---------------------------
\* A browser recognizes GraphQL introspection fragment types during validation.
\* It still refuses schema data and can serve a separate root-typename query.
\* Rust: crates/engine/query/src/runner/introspection_disabled/document.rs built_in_types;
\* crates/engine/query/src/runner/introspection_disabled.rs execute_inner.
\* Each RED variant removes one part of this gate.
CONSTANTS KnowSchemaTypes, BlockSchemaData
\* The schema operation may use a fragment; the caller chooses which operation runs.
VARIABLES schemaSelected, schemaFragment, rootSpread, rootSkipped, result
\* Routing sees meta fields below root fragments; the gate ignores inclusion.
RouteRootSpread == TRUE
GateBeforeInclusion == TRUE
\* Each new red configuration disables one of those checks.
Off == FALSE
\* Keep the routing and inclusion inputs for the whole request.
vars == <<schemaSelected, schemaFragment, rootSpread, rootSkipped, result>>
\* Both an inline schema selection and a fragment-based one are valid syntax.
Init == /\ schemaSelected \in BOOLEAN
        /\ schemaFragment \in BOOLEAN
        /\ rootSpread \in BOOLEAN \* The meta field might not be a direct field.
        /\ rootSkipped \in BOOLEAN \* Execution might omit the occurrence.
        /\ (rootSkipped => rootSpread) \* A skipped root fragment can hide its fields.
        /\ result = "pending"
\* Validate type names before executing the chosen operation.
Answer == /\ result = "pending"
          /\ result' = IF schemaSelected /\ rootSpread /\ ~RouteRootSpread THEN "ordinaryRoute"
                        ELSE IF schemaFragment /\ ~KnowSchemaTypes THEN "unknownType"
                        ELSE IF ~schemaSelected THEN "typename"
                        ELSE IF rootSkipped /\ ~GateBeforeInclusion THEN "typename"
                        ELSE IF BlockSchemaData THEN "disabled" ELSE "schemaData"
          /\ UNCHANGED <<schemaSelected, schemaFragment, rootSpread, rootSkipped>>
\* The request can wait without changing its inputs.
Spec == Init /\ [][Answer]_vars
\* Valid schema requests always receive the disabled-feature response.
INV_ExactGate == schemaSelected => result \in {"pending", "disabled"}
\* Selecting root typename is not blocked by a valid unselected schema operation.
INV_TypenameAvailable == ~schemaSelected => result \in {"pending", "typename"}
=============================================================================
