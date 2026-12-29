------------------------- MODULE VectorReindexMetric -------------------------
\* A rebuild pauses index searches but must never change the reader's scores.
\* Rust: crates/database/db/src/collection/mod.rs query_schema_of
\* Rust: crates/engine/query/src/planner/vector_routing.rs scoring_metric
\* Each red run breaks one of the reader's rules.
CONSTANT Fault
\* The reader sees whether a rebuild is owed, the index metric and the request.
VARIABLES owed, built, named
\* A field may have no vector index, or one with either of two different rankings.
Choices == {"none", "dot", "cosine"}
\* Start with a settled collection and every pairing of index and request.
Init == /\ owed = FALSE
        \* Choose a field with or without a vector index.
        /\ built \in Choices
        \* A named request need not match the index.
        /\ named \in Choices
\* Starting or finishing the rebuild switches which list the reader can see.
Next == /\ owed' = ~owed
        \* Neither the declaration nor the request changed.
        /\ UNCHANGED <<built, named>>
\* Only a settled index can supply candidates, unless the bug lets it through.
Live == IF owed /\ Fault # "route" THEN "none" ELSE built
\* A field loses its separate rule only if the copy was forgotten.
Hidden == IF owed /\ Fault # "forget" THEN built ELSE "none"
\* A field without a metric uses cosine, not a rule from another field.
Default(m) == IF m = "none" THEN "cosine" ELSE m
\* Look up the same field in the searchable set, then in the hidden list.
Implicit == Default(IF Live = "none" THEN Hidden ELSE Live)
\* A named metric overrides the field's own unless that check was lost.
Actual == IF named # "none" /\ Fault # "override" THEN named ELSE Implicit
\* The search path never sees the rebuilding index.
INV_Route == Live = (IF owed THEN "none" ELSE built)
\* The score is independent of which list supplied its rule.
INV_Score == Actual = (IF named = "none" THEN Default(built) ELSE named)
=============================================================================
