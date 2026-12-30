--------------------------- MODULE RelationMembers ----------------------------
\* Rust: crates/foundation/schema/src/field_kind.rs, FieldKind::deserialize.
\* Validate every recognized member before choosing a relation kind.
CONSTANT Fault                                               \* One missing type check.
VARIABLES phase, c, r, n, a, kind, many                       \* Four input members and decoded shape.
vars == <<phase, c, r, n, a, kind, many>>                     \* Complete state.
Id == {"missing", "wrong", "string"}                          \* Presence and type classes.
Init == /\ phase = "parse" /\ c \in Id \cup {"empty"}        \* Empty CollectionID means self.
        /\ r \in Id /\ n \in Id                               \* RelativeID and Name are string identifiers.
        /\ a \in {"missing", "wrong", "true", "false"}        \* Only two boolean values are valid.
        /\ kind = "new" /\ many = FALSE                      \* No decision yet.
Good == /\ c # "wrong" \/ Fault = "collection"                \* An ill-typed collection ID is not empty.
        /\ r # "wrong" \/ Fault = "relative"                  \* Check RelativeID even behind CollectionID.
        /\ n # "wrong" \/ Fault = "name"                      \* Check Name even behind another key.
        /\ a # "wrong" \/ Fault = "array"                     \* Never default an invalid Array.
Next == /\ phase = "parse" /\ phase' = "done"                \* Parse once.
        /\ kind' = CASE ~Good -> "error"                     \* Refuse before choosing a variant.
                     [] Good /\ c = "string" -> "relation"    \* Nonempty collection takes precedence.
                     [] Good /\ c # "string" /\ (c # "missing" \/ r # "missing") -> "self" \* Empty or relative ID.
                     [] Good /\ c = "missing" /\ r = "missing" /\ n # "missing" -> "named" \* Name alone.
                     [] OTHER -> "error"                     \* No recognized identifier.
        /\ many' = (a = "true")                              \* Array defaults to false.
        /\ UNCHANGED <<c, r, n, a>>                           \* Remember the input for comparison.
\* Exactly the typed objects with an identifier succeed and retain their requested cardinality.
INV_Members == phase = "done" => /\ (kind = "error") = ("wrong" \in {c,r,n,a} \/ {c,r,n} = {"missing"}) \* No coercion.
                                 /\ (kind # "error" => many = (a = "true")) \* True alone denotes a list.
                                 /\ (kind = "relation" => c = "string") \* Empty collection IDs are self references.
Spec == Init /\ [][Next]_vars                                 \* A result may stutter.
=============================================================================
