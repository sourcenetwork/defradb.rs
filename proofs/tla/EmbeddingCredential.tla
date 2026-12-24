---------------------- MODULE EmbeddingCredential ----------------------
\* A create or update can choose a schema endpoint. Only the node's trusted
\* nonempty endpoint may receive its secret. Empty and foreign endpoints
\* are checked independently so each guard has a negative control.
\* Rust owner: crates/database/db/src/search/embedding.rs api_key_for_url.
EXTENDS Naturals
\* Each switch removes one credential guard for its negative control.
CONSTANTS CheckNonempty, CheckMatch
\* The request records its endpoint, operation, and credential decision.
VARIABLES trusted, actual, operation, phase, sent
\* All state variables form the temporal state vector.
vars == <<trusted, actual, operation, phase, sent>>
\* Start with every normalized endpoint pair and both mutation paths.
Init == /\ trusted \in {"", "node", "schema"}
        /\ actual \in {"", "node", "schema"}
        /\ operation \in {"create", "update"}
        /\ phase = "ready"
        /\ sent = FALSE
\* Dispatch uses both guards, unless the configuration plants a bug.
Dispatch == /\ phase = "ready"
            /\ sent' = ((~CheckNonempty \/ trusted # "")
                        /\ (~CheckMatch \/ actual = trusted))
            /\ phase' = "done"
            /\ UNCHANGED <<trusted, actual, operation>>
\* Completed requests may stutter and never change their authority.
Next == Dispatch \/ UNCHANGED vars
\* A sent credential always names a nonempty trusted matching endpoint.
ScopedCredential == sent => (trusted # "" /\ actual = trusted)
\* Both writes use the same decision and retain their operation identity.
TypeOK == operation \in {"create", "update"} /\ sent \in BOOLEAN
\* Explore every request and its one credential dispatch.
Spec == Init /\ [][Next]_vars
=============================================================================
