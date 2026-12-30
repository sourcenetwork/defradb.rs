------------------------- MODULE SnapshotReadFailure -------------------------
\* A reader asks for the documents in an earlier collection snapshot.
\* An unreadable head, linked member or replay must never silently shrink the answer or publish partial rows.
\* Filtering must not reload an excluded row, and genuine absence must stay distinct from a read failure.
\* Rust: crates/database/db/src/read/versioned.rs
\* `get_documents_at_collection_cid`, `find_block`
\* A snapshot includes a known row and another member to discover. Failure is not a membership filter.
EXTENDS Naturals \* A snapshot should contain both members unless one is excluded or absent.
CONSTANT Mode \* Change a single read or publication decision per red run.
VARIABLES phase, site, fault, restricted, rows, error \* Record a fault site, the selector and what the caller sees.
vars == <<phase,site,fault,restricted,rows,error>> \* Track discovery and replay as one snapshot read.
Sites == {"head","discover","reload"} \* An earlier head, a linked member or replay can fail.
Init == /\ phase="head" /\ site \in Sites /\ fault \in {"ok","io","decode","absent"} \* Inject an absent block, a failure or no fault at one site.
        /\ restricted \in BOOLEAN /\ rows={2} /\ error="none" \* The second member is known and a selector may exclude the first.
Read == /\ phase \in Sites \* Process the next required read.
        /\ LET skip == restricted /\ phase="reload" /\ Mode#"Overread" \* A filtered member need not be reloaded.
               hit == phase=site /\ fault#"ok" /\ ~skip \* Only a read actually performed can observe its fault.
               swallow == Mode=phase \/ (Mode="Decode" /\ fault="decode") \* Model a swallowed failure at this stage or during decoding.
               refuse == hit /\ ((fault#"absent" /\ ~swallow) \/ Mode="Absent") \* Preserve actual failures without inventing errors for absence.
           IN /\ phase'=IF hit \/ phase="reload" THEN "done" ELSE IF phase="head" THEN "discover" ELSE "reload" \* Advance through discovery and replay or stop on the affected read.
              /\ error'=IF refuse THEN fault ELSE "none" \* Report the failure that was encountered.
              /\ rows'=CASE refuse /\ Mode#"Partial" -> {} \* Never expose the partial set alongside an error.
                          [] phase="reload" /\ ~hit /\ (~restricted \/ Mode="Filter") -> {1,2} \* A complete unfiltered replay has both members.
                          [] OTHER -> rows \* Keep the selected or surviving member otherwise.
        /\ UNCHANGED <<site,fault,restricted>> \* Do not change which read was supposed to fail.
Next == Read \* Run one read at a time.
\* Only explicit filtering or genuine absence may remove a member without reporting an error.
INV_Snapshot == phase="done" => \* Check the completed snapshot as one answer.
    IF fault \in {"io","decode"} /\ ~(restricted /\ site="reload") \* Ignore only faults on replays the selector excludes.
    THEN error=fault /\ rows={} \* A required failed read refuses the full result.
    ELSE error="none" /\ rows=(IF restricted \/ fault="absent" THEN {2} ELSE {1,2}) \* Absence or an explicit selector may produce a shorter set.
Spec == Init /\ [][Next]_vars \* Keep the observed answer stable.
================================================================================
