------------------------- MODULE PgRegclass -------------------------
\* A client sends a quoted table name and a cast. A comment or a string
\* can contain the same spelling as the cast, but not a cast token pair.
\* The bound comparison must preserve the original name despite decoys.
\* Rust: crates/database/pg-compat/src/bridge/catalog/predicates.rs regclass_of.
\* Parsing and binding the index relation are outside this model.
CONSTANT Mode                                  \* Each red run plants a lookup error.
VARIABLES name, decoy, result                   \* Track the input and the returned table name.
vars == <<name, decoy, result>>                 \* All state in this lookup.
Init == /\ name \in {"A", "Kelvin", "DottedI"} \* Stand-ins for three distinct spellings.
        /\ decoy \in {"none", "comment", "string"} \* A false marker may come first.
        /\ result = "pending"                   \* The lookup has not run.
Next == /\ result = "pending"                   \* Resolve the literal once.
        /\ result' = CASE Mode = "Fold" -> "lowercase" \* Wrong: change the name.
                       [] Mode = "Decoy" /\ decoy # "none" -> "miss" \* Wrong: stop inside a token.
                       [] OTHER -> name         \* Keep the original literal before the real cast.
        /\ UNCHANGED <<name, decoy>>            \* Reading SQL cannot change it.
\* A completed lookup returns the original name regardless of false markers.
INV_Original == result = "pending" \/ result = name \* No false misses or renamed tables.
Spec == Init /\ [][Next]_vars                   \* Run the lookup or stay still.
=====================================================================
