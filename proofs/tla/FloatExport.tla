------------------------------- MODULE FloatExport ----------------------------
\* Rust: crates/engine/query/src/schema_gen/generator.rs, scalar_to_gql_type,
\* and crates/entry-points/cli/src/commands/sdl.rs, SdlGenerateArgs::execute.
\* A repeated field can occur in several collections. Emit its scalar only
\* once and distinguish object and mutation element nullability.
EXTENDS Naturals                                            \* Count declarations.
CONSTANT Fault                                              \* Selected generation bug.
VARIABLES spelling, output, shape, width, required, declarations, phase \* Source and rendered metadata.
vars == <<spelling, output, shape, width, required, declarations, phase>> \* Complete state.
Init == /\ spelling \in {"Float", "Float32", "Float64"}      \* All user spellings.
        /\ output \in {"object", "create", "update"}         \* Three use sites.
        /\ shape \in {"scalar", "list", "requiredList"}      \* Element constraints.
        /\ width = "" /\ required = FALSE /\ declarations = 0 /\ phase = "read" \* Before generation.
Name == IF spelling = "Float" THEN "Float64" ELSE spelling    \* Resolve the alias first.
Emit == /\ phase = "read" /\ phase' = "repeat"                \* Generate the first occurrence.
        /\ width' = IF Fault = "collapse" THEN "Float" ELSE Name \* Preserve precision.
        /\ required' = (shape = "requiredList" /\ (output = "object" \/ Fault = "wrap")) \* Mutation elements are optional.
        /\ declarations' = IF Fault = "missing" THEN 0 ELSE 1 \* Declare a referenced scalar.
        /\ UNCHANGED <<spelling, output, shape>>              \* Preserve the source.
Repeat == /\ phase = "repeat" /\ phase' = "done"             \* Another collection references this scalar.
          /\ declarations' = IF Fault = "twice" THEN declarations + 1 ELSE declarations \* Deduplicate.
          /\ UNCHANGED <<spelling, output, shape, width, required>> \* No mutation of the first type.
Next == Emit \/ Repeat                                       \* Finish after the repeated use.
\* Width is the runtime width, a required list stays required only on output, and precisely one declaration resolves it.
INV_Width == phase = "done" => /\ width = IF spelling = "Float32" THEN "Float32" ELSE "Float64" \* Runtime scalar.
                              /\ required = (shape = "requiredList" /\ output = "object") \* Correct wrapper.
                              /\ declarations = 1           \* No missing or duplicate declaration.
Spec == Init /\ [][Next]_vars                                \* Results may stutter.
=============================================================================
