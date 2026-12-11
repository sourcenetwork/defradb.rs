--------------------------- MODULE BrowserSchemaGate ---------------------------
\* A browser recognizes GraphQL introspection fragment types during validation.
\* It still refuses schema data and can serve a separate root-typename query.
\* Rust: crates/engine/query/src/runner/introspection_disabled/document.rs built_in_types;
\* crates/engine/query/src/runner/introspection_disabled.rs execute_inner.
\* Each RED variant removes one part of this gate.
CONSTANTS KnowSchemaTypes, BlockSchemaData
\* The schema operation may use a fragment; the caller chooses which operation runs.
VARIABLES schemaSelected, schemaFragment, result
\* Both an inline schema selection and a fragment-based one are valid syntax.
Init == /\ schemaSelected \in BOOLEAN
        /\ schemaFragment \in BOOLEAN
        /\ result = "pending"
\* Validate type names before executing the chosen operation.
Answer == /\ result = "pending"
          /\ result' = IF schemaFragment /\ ~KnowSchemaTypes THEN "unknownType"
                        ELSE IF ~schemaSelected THEN "typename"
                        ELSE IF BlockSchemaData THEN "disabled" ELSE "schemaData"
          /\ UNCHANGED <<schemaSelected, schemaFragment>>
\* The request can wait without changing its inputs.
Spec == Init /\ [][Answer]_<<schemaSelected, schemaFragment, result>>
\* Valid schema requests always receive the disabled-feature response.
INV_ExactGate == schemaSelected => result \in {"pending", "disabled"}
\* Selecting root typename is not blocked by a valid unselected schema operation.
INV_TypenameAvailable == ~schemaSelected => result \in {"pending", "typename"}
=============================================================================
