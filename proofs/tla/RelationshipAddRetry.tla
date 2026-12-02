-------------------- MODULE RelationshipAddRetry --------------------
\* Two callers add the same missing relationship. They can both see it missing.
\* Only one can commit that decision. The other takes a fresh look and reports
\* that the relationship already exists.
\* Corresponds to relationship_autocommit in crates/entry-points/defra-node/src/acp_ops/transactional.rs
\* and RelationshipWrite::run in crates/entry-points/defra-node/src/acp_ops/transactional/write.rs.

EXTENDS FiniteSets                       \* Count the calls that created the relationship.
CONSTANT Rerun                           \* Whether the engine retries a losing commit.
VARIABLES present, calls                 \* The stored tuple and each caller's current step.

Callers == {"first", "second"}           \* The two calls have fixed names.
vars == <<present, calls>>               \* The complete state used to recognize an idle step.

Init ==                                  \* Start with an absent tuple and two requests ready.
    /\ present = FALSE                   \* Neither caller has written the tuple yet.
    /\ calls = [c \in Callers |-> "read"] \* Both callers must decide from a snapshot.

Read(c) ==                               \* Decide whether the current snapshot needs a write.
    /\ calls[c] = "read"                 \* A new or retried attempt starts here.
    /\ calls' = [calls EXCEPT ![c] = IF present THEN "exists" ELSE "write"]
                                         \* An existing tuple gives a write-free reply.
    /\ UNCHANGED present                 \* Reading does not affect storage.

Commit(c) ==                             \* Try to commit an add that saw the tuple missing.
    /\ calls[c] = "write"                \* This caller previously read an absent tuple.
    /\ IF ~present                       \* The missing-tuple read still holds.
          THEN /\ present' = TRUE        \* The winning commit installs the relationship.
               /\ calls' = [calls EXCEPT ![c] = "added"] \* It reports a new relationship.
          ELSE /\ UNCHANGED present      \* Validation rejected the stale write.
               /\ calls' = [calls EXCEPT ![c] = IF Rerun THEN "read" ELSE "conflict"]
                                         \* Retry with a fresh snapshot or expose the conflict.

Next == \E c \in Callers: Read(c) \/ Commit(c) \* Either caller can take its next step.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)   \* Pending work eventually takes a step.

\* Neither caller gets a conflict, and exactly one creates the tuple.
CorrectReplies ==
    /\ \A c \in Callers: calls[c] # "conflict"  \* The loser never receives a commit error.
    /\ Cardinality({c \in Callers: calls[c] = "added"}) = IF present THEN 1 ELSE 0
                                                \* The tuple has exactly one winning caller.

\* Both callers eventually finish, one with a new tuple and the other with an existing tuple.
BothFinish == <> (\A c \in Callers: calls[c] \in {"added", "exists"})
=====================================================================
