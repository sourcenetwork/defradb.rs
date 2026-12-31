--------------------------- MODULE CheckedDocumentId ---------------------------
\* A Rust caller constructs an ID directly, parses it or reads JSON.
\* Different accepted spellings of one version and UUID must never split set membership or
\* produce different output. Distinct UUIDs must not collapse. Invalid IDs must not be
\* accepted, and unchecked input must not be rewritten.
\* Rust: crates/foundation/defra-core/src/types.rs
\* `new`, `from_str`, `deserialize`
CONSTANT Fault                                                  \* Pick one incorrect conversion at a time.
VARIABLES phase, entry, spelling, stored, output                     \* Track the source, the set key and the returned text.
vars == <<phase, entry, spelling, stored, output>>                   \* A single ID flows through one public entry point.
Canonical == CASE spelling = "bad" -> "rejected"                    \* Refuse malformed text.
               [] spelling = "other" -> "other"                   \* A different UUID has its own canonical spelling.
               [] OTHER -> "canonical"                            \* Both accepted forms denote the same UUID.
Init == /\ phase = "start" /\ entry \in {"new", "parse", "json", "unchecked"} \* Checked routes share the same contract.
        /\ spelling \in {"compact", "canonical", "other", "bad"} \* Include malformed input and an unrelated identity.
        /\ stored = "" /\ output = ""                             \* No result exists yet.
Construct == /\ phase = "start" /\ phase' = "stored"               \* Produce the key used by equality and hashing.
             /\ stored' = CASE entry = "unchecked" -> IF Fault = "unchecked" THEN Canonical ELSE spelling \* Raw construction is deliberately different.
                            [] spelling = "bad" -> IF Fault = "invalid" THEN spelling ELSE "rejected" \* A malformed ID cannot be stored.
                            [] Fault = entry -> spelling           \* A checked path could retain the input text by mistake.
                            [] Fault = "collapse" -> "canonical"  \* A broken renderer ignores the UUID.
                            [] OTHER -> Canonical                  \* Normally store just the canonical result.
             /\ UNCHANGED <<entry, spelling, output>>               \* Do not change the original input.
Render == /\ phase = "stored" /\ phase' = "done"                   \* Observe display and JSON after construction.
          /\ output' = IF Fault = "output" THEN spelling ELSE stored \* Emit the stored value, not its original spelling.
          /\ UNCHANGED <<entry, spelling, stored>>                  \* Display cannot mutate a set key.
Next == Construct \/ Render                                         \* Observe construction and then rendering.
\* All checked paths must agree on the identity and its output; raw text is exempt.
INV_Identity == phase = "done" =>                                 \* Compare only completed operations.
    /\ stored = IF entry = "unchecked" THEN spelling ELSE Canonical \* A different key splits or merges identities.
    /\ output = stored                                             \* JSON and display expose that same representation.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
