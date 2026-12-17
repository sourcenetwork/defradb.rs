------------------------ MODULE IndexedFilterHiddenMatch ------------------------
\* One transaction sees a raw match that ACP removes, so it adds its own row.
\* Another writer changes a different candidate before commit. The add does
\* not turn the candidate scan into a decision over that unrelated row.
\* Rust: crates/engine/query/src/runner/mutation_inputs.rs resolve_filter_to_doc_ids,
\* and crates/engine/query/src/runner/mutation.rs authorize_mutation ACP filtering.
\* The RED variant moves the no-match decision after visibility filtering.
CONSTANT DecideAfterVisibility
\* Raw match and access are fixed while a second writer advances.
VARIABLES rawMatch, readable, changed, validated, phase
\* A visible match needs no add; an unreadable match never becomes an update.
VisibleMatch == rawMatch /\ readable
\* The indexed no-match read depends on the raw filter result.
Init == /\ rawMatch \in BOOLEAN
        /\ readable \in BOOLEAN
        /\ changed = FALSE
        /\ validated = FALSE
        /\ phase = "start"
\* Capture whether adding requires a compared-field read of this other candidate.
Decide == /\ phase = "start"
          /\ validated' = IF DecideAfterVisibility THEN ~VisibleMatch ELSE ~rawMatch
          /\ phase' = IF VisibleMatch THEN "update" ELSE "add"
          /\ UNCHANGED <<rawMatch, readable, changed>>
\* The other candidate starts matching after this transaction decided.
OtherWrite == /\ phase = "add"
              /\ ~changed
              /\ changed' = TRUE
              /\ UNCHANGED <<rawMatch, readable, validated, phase>>
\* Regolith rejects an add only when a validated field changed.
Commit == /\ phase = "add"
          /\ changed
          /\ phase' = IF validated THEN "conflict" ELSE "committed"
          /\ UNCHANGED <<rawMatch, readable, validated, changed>>
\* The transaction and the other writer advance independently.
Next == Decide \/ OtherWrite \/ Commit
\* Stuttering keeps the whole transaction in place.
Spec == Init /\ [][Next]_<<rawMatch, readable, changed, validated, phase>>
\* A hidden match does not force validation of the other candidate.
INV_HiddenAddNotConflicted == rawMatch /\ ~readable => phase # "conflict"
\* A genuine no-match add still conflicts when another candidate starts matching.
INV_EmptyAddConflicted == ~rawMatch => phase # "committed"
=============================================================================
