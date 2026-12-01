------------------------ MODULE AuthoritativeAbsence ------------------------
\* A peer may have written a row that has yet to arrive. Each observation
\* uses the local transaction's snapshot, after choosing the query's authority
\* scope and checking the actor's right to see existence. An observer must
\* never certify absence on a replica or expose existence without permission.
\* Models QueryRunner::observe_access in crates/engine/query/src/runner/owners.rs.
CONSTANT Fault
\* Authority and disclosure belong to the request; live is its snapshot's row.
VARIABLES authority, disclose, peer, live, readable, answer
\* This tuple represents the complete state.
vars == <<authority, disclose, peer, live, readable, answer>>
\* A local row may already exist; a peer row is initially still in flight.
Init == /\ authority \in BOOLEAN
        /\ disclose \in BOOLEAN
        /\ peer \in BOOLEAN
        /\ ~(authority /\ peer)
        /\ live \in BOOLEAN
        /\ (peer => ~live)
        /\ readable \in BOOLEAN
        /\ answer = "pending"
\* A row written by a peer can become live after replication.
Sync == /\ peer /\ ~live /\ answer = "pending"
        /\ live' = TRUE
        /\ UNCHANGED <<authority, disclose, peer, readable, answer>>
\* The observer projects the snapshot once. Each fault removes one guard.
Observe == /\ answer = "pending"
           /\ answer' = IF live
                        THEN IF readable THEN "visible"
                             ELSE IF disclose \/ Fault = "disclose" THEN "denied"
                                  ELSE "unknown"
                        ELSE IF (authority \/ Fault = "authority") /\
                                (disclose \/ Fault = "disclose")
                             THEN "notFound" ELSE "unknown"
           /\ UNCHANGED <<authority, disclose, peer, live, readable>>
\* Replication and observation can run in either order.
Spec == Init /\ [][Sync \/ Observe]_vars
\* Only the write authority can certify a miss.
AuthorityOnly == answer = "notFound" => authority /\ ~live
\* Both negative answers that disclose existence require permission.
DisclosureOnly == answer \in {"notFound", "denied"} => disclose
=============================================================================
