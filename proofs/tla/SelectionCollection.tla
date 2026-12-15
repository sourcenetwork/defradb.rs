----------------------- MODULE SelectionCollection -----------------------
\* Two aliased parents spread the same bodies repeatedly. Each parent must
\* collect each body once, without suppressing fields in the other parent.
\* A cycle must fail before a cache hit; width uses semantic fields, not visits.
\* Rust: query_parse/selection_collection.rs SelectionCollector::collect,
\* parse_selection_set; query_parse/parser.rs push_unique.
EXTENDS Naturals, Sequences
\* Each red run removes one collector guard.
CONSTANT Bypass
\* Inputs, cache entries, expansion counts, visible fields, and walk position.
VARIABLES cycle, badFirst, badLater, limit, seen, counts, visible, pos, phase
\* Keep the whole request and its progress together.
vars == <<cycle, badFirst, badLater, limit, seen, counts, visible, pos, phase>>
\* Both parents have a diamond that repeats each of two fragment bodies.
Visits == <<<<0, "A">>, <<0, "B">>, <<0, "B">>, <<0, "A">>,
            <<1, "A">>, <<1, "B">>, <<1, "B">>, <<1, "A">>>>
\* Each distinct body contributes one distinct semantic field to its parent.
Keys == {<<scope, body>> : scope \in 0..1, body \in {"A", "B"}}
\* Explore small independent inputs, including an unlimited width.
Init == /\ cycle \in BOOLEAN \* A recursive spread may already be cached.
        /\ badFirst \in BOOLEAN \* The earlier field may be malformed.
        /\ badLater \in BOOLEAN \* A later fragment may also be malformed.
        /\ limit \in 0..2 \* Zero is unlimited; two is exactly full.
        /\ seen = {} \* Each effective parent starts with no completed bodies.
        /\ counts = [key \in Keys |-> 0] \* No body has been constructed.
        /\ visible = {} \* No semantic fields have been collected.
        /\ pos = 1 \* Start at the first source occurrence.
        /\ phase = "received" \* Check cycles before consulting a cache.
\* A cycle is refused even if its name would already be marked visited.
Start == /\ phase = "received"
         /\ phase' = IF cycle THEN IF Bypass = "cycle" THEN "done" ELSE "cycle"
                     ELSE "walk"
         /\ UNCHANGED <<cycle, badFirst, badLater, limit, seen, counts, visible, pos>>
\* Repeated bodies do no work; cache keys include the effective parent.
Visit == /\ phase = "walk"
         /\ LET key == Visits[pos]
                cacheKey == IF Bypass = "scope" THEN <<0, key[2]>> ELSE key
                fresh == Bypass = "dedup" \/ cacheKey \notin seen
            IN /\ counts' = [counts EXCEPT ![key] = @ + IF fresh THEN 1 ELSE 0]
               /\ visible' = IF fresh THEN visible \cup {key} ELSE visible
               /\ seen' = seen \cup {cacheKey}
         /\ phase' = IF pos = Len(Visits) THEN "finish" ELSE "walk"
         /\ pos' = IF pos = Len(Visits) THEN pos ELSE pos + 1
         /\ UNCHANGED <<cycle, badFirst, badLater, limit>>
\* Diagnostics keep source order, then width checks the two semantic fields.
Finish == /\ phase = "finish"
          /\ LET width == IF Bypass = "semantic" THEN Len(Visits) ELSE 2
                 tooWide == (Bypass = "zero" \/ limit /= 0) /\ width > limit
             IN phase' = IF badFirst /\ ~(Bypass = "order" /\ badLater) THEN "first"
                         ELSE IF badLater THEN "later"
                         ELSE IF tooWide THEN "width" ELSE "done"
          /\ UNCHANGED <<cycle, badFirst, badLater, limit, seen, counts, visible, pos>>
\* The collector advances in source order, with pauses allowed.
Spec == Init /\ [][Start \/ Visit \/ Finish]_vars
\* No body is constructed twice under the same parent.
ExpandedOnce == \A key \in Keys : counts[key] <= 1
\* Every parent gets its own fields before final validation.
ParentFields == phase = "finish" => visible = Keys
\* A cycle cannot become a successful cached result.
CycleBeforeCache == cycle => phase /= "done"
\* Width is based on distinct fields after semantic deduplication.
SemanticWidth == ~cycle /\ ~badFirst /\ ~badLater /\ limit = 2 => phase /= "width"
\* Zero never refuses a selection for width.
ZeroUnlimited == limit = 0 => phase /= "width"
\* A later malformed fragment cannot displace an earlier malformed field.
FirstError == ~cycle /\ badFirst => phase /= "later"
=============================================================================
