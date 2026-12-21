-------------------------- MODULE FulltextPatch --------------------------
\* A writer proposes a new list of search indexes. The database can publish it
\* only if each index still follows its field and uses the old search settings.
\* Model crates/foundation/schema/src/definition_validation/update_validators.rs
\* validate_indexes_not_modified, after the patch carries field renames.
EXTENDS Sequences, Naturals                         \* Use ordered lists and their lengths.
CONSTANT Bug                                        \* A red run breaks one check.
VARIABLES expected, proposed, accepted               \* Compare the correct list with what the writer sent.
Body == [field |-> "body", settings |-> 1]          \* One number represents all three BM25 settings.
Renamed == [Body EXCEPT !.field = "text"]           \* The field keeps its ID under a new name.
Other == [Body EXCEPT !.field = "title"]            \* A different field is not a rename.
Tuned == [Body EXCEPT !.settings = 2]               \* The writer changes the analyzer or scoring.
Init == /\ expected \in {<<>>, <<Body>>, <<Renamed>>} \* Start empty, unchanged, or with a carried rename.
        /\ proposed \in {<<>>, <<Body>>, <<Other>>, <<Tuned>>, <<Renamed>>, <<Body, Other>>} \* Try each edit.
        /\ accepted = {}                            \* Nothing has been published yet.
Check == /\ accepted = {}                           \* Decide the patch once.
         /\ accepted' = {                            \* Record the single decision.
             /\ (Bug = "size" \/ Len(expected) = Len(proposed)) \* No extra or missing entries.
             /\ \A i \in DOMAIN expected \cap DOMAIN proposed : \* Compare corresponding entries.
                 /\ (Bug = "field" \/ proposed[i].field = expected[i].field) \* Follow the field ID.
                 /\ (Bug = "settings" \/ proposed[i].settings = expected[i].settings) \* Keep every setting.
           }                                         \* End of the decision.
         /\ UNCHANGED <<expected, proposed>>         \* Checking does not edit the two lists.
Spec == Init /\ [][Check]_<<expected, proposed, accepted>> \* A decision may be followed by rest.
\* Publishing never changes the indexes behind existing postings.
Preserved == TRUE \in accepted => proposed = expected \* Compare the whole list independently.
\* A patch that only carries a rename is allowed.
CarryAllowed == proposed = expected => FALSE \notin accepted \* No false refusal, including an empty list.
=============================================================================
