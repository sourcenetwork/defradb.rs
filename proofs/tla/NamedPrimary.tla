--------------------------- MODULE NamedPrimary ---------------------------
\* A schema author links A and B twice. We read the fields in either order.
\* Seeing the first link must not hide either a missing or a second primary.
\* Models SdlParser::validate_types in crates/engine/query/src/sdl_parse/validation.rs.
\* The red run remembers only the types and skips the next relation.
CONSTANT SkipSecond
\* Read one relation at a time, keeping the names, marks and verdict.
VARIABLES first, marks, seen, accepted
\* Each different name stands for one pair of singular fields.
Names == {"x", "y"}
\* Start before either field, with either name first.
Init ==
    \* Either of the two relation names can come first.
    /\ first \in Names
    \* Each name can have a primary at either, both or neither endpoint.
    /\ marks \in [Names -> [{"A", "B"} -> BOOLEAN]]
    \* No name has been checked and none has failed.
    /\ seen = {} /\ accepted = TRUE
\* Read the first name, then the other name, then stop changing state.
Next ==
    \* Continue only while some relation remains unchecked.
    \/ /\ seen # Names
       \* Choose the next name according to the input order.
       /\ \E name \in (IF seen = {} THEN {first} ELSE Names \ seen) :
          \* Remember this name, not just the two types it joins.
          /\ seen' = seen \cup {name}
          \* Keep the earlier result and require one primary on the new link.
          /\ accepted' = (accepted /\ ((SkipSecond /\ seen # {}) \/
                             \* The two ends must disagree about being primary.
                             marks[name]["A"] # marks[name]["B"]))
       \* Validation never edits the schema.
       /\ UNCHANGED <<first, marks>>
    \* Once done, the answer stays put.
    \/ /\ seen = Names /\ UNCHANGED <<first, marks, seen, accepted>>
\* Every checked relation, independently, must have one of the two allowed markings.
INV_PerName == accepted = (\A name \in seen :
    \* Either A alone or B alone holds the primary.
    {side \in {"A", "B"} : marks[name][side]} \in {{"A"}, {"B"}})
=============================================================================
