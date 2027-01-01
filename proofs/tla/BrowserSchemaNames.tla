------------------------- MODULE BrowserSchemaNames -------------------------
\* A browser resolves schema names before classifying a fragment or variable.
\* Enums must stay known, nested conditions must load the schema, and relation
\* naming must not invent input fields. Rust: query_parse/schema_names.rs
\* input_names, runner/introspection_disabled.rs needs_collections, and
\* query_parse/variable_positions_disabled.rs Positions::filter_field.
\* Positions::has_input_type lazily retains the resolved names for its own walk;
\* repeated lookups reuse the resolved metadata without another resolution.
EXTENDS Naturals
\* Each RED run removes exactly one metadata guard.
CONSTANT Bypass
\* A request records its metadata witness and whether it was resolved.
VARIABLES kind, phase, known, position
\* The finite witnesses cover each guard and a declared relation boundary.
Init == /\ kind \in {"enum", "nested", "phantom", "backed"}
        /\ phase = "pending" \* No classification precedes metadata resolution.
        /\ known = FALSE \* Unknown until the schema is inspected.
        /\ position = FALSE \* No input position is guessed initially.
\* Resolve all metadata before the document validator consumes it.
Resolve == /\ phase = "pending"
           /\ known' = ((kind = "enum" /\ Bypass /= "enum")
                        \/ (kind = "nested" /\ Bypass /= "nested"))
           /\ position' = ((kind = "backed") \/ (kind = "phantom" /\ Bypass = "phantom"))
           /\ phase' = "resolved" \* Consumers may now classify the metadata.
           /\ UNCHANGED kind \* Resolution cannot change the request.
\* Resolution may wait, but classification never sees unfinished metadata.
Spec == Init /\ [][Resolve]_<<kind, phase, known, position>>
\* Registered enum and nested conditions cannot become unknown types.
KnownTypes == phase = "resolved" /\ kind \in {"enum", "nested"} => known
\* Only a declared backing field can contribute a relation-ID position.
DeclaredPositions == phase = "resolved" => (position <=> kind = "backed")
=============================================================================
