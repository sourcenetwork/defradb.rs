---------------------------- MODULE CreateGate ----------------------------
\* The story, in plain words.
\*
\* A collection's policy says who may add a document to it (the `create` of
\* its resource's `collection` section, such as `author->publish`). A
\* document's ID comes from its content, so two people who write the same book
\* get the same ID, and only the first one to commit holds it. Two people act:
\* "a" and "b". Someone else grants and revokes their right to create at any
\* time.
\*
\* The engine registers the document inside the create's own transaction, so
\* it decides `create` there, on the rights as they are. A refused create
\* writes nothing.
\*
\* What must never happen:
\*   1. someone holds the document's ID who was not admitted by the rights
\*      when the create committed - INV_NoSquat;
\*   2. a create without an identity commits - INV_NoAnonymous.
\*
\* The code:
\*   crates/database/db/src/write/autocommit/helpers.rs   register_created_doc (the
\*       engine decides in the create's transaction)
\*   crates/engine/acp/src/create_decision.rs             authorize_create_through (the
\*       decision; Lean proves it equal to acp-rs's, proofs/lean/CreateDecision.lean)
\*   crates/database/db/src/write/create/gate.rs          create_gate (the anonymous
\*       refusal)
\*   crates/database/db/src/write/create.rs               record_create (on a node
\*       whose document ACP joins its transactions the policy's relationship
\*       log decides `create` in the same transaction, from the rights as they
\*       are, and a refused create still writes nothing)

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANTS Bug

\* rights:    who may create right now.
\* holder:    who holds the document's ID on this node, "none" before.
\* admitted:  whether the holder was admitted by the rights when the create
\*            committed; kept only to state promise 1.
VARIABLES rights, holder, admitted

\* Every variable, for stuttering steps.
vars == <<rights, holder, admitted>>

\* The two people who may try to create the same document.
People == {"a", "b"}

\* Any rights to start with; nothing exists yet.
Init == /\ rights \in SUBSET People
        /\ holder = "none"
        /\ admitted = TRUE

\* Someone grants or revokes create rights.
ChangeRights == /\ rights' \in SUBSET People
                /\ UNCHANGED <<holder, admitted>>

\* Person p creates the document. The guard: p is admitted by the rights,
\* decided inside the transaction. A refused create writes nothing. Bug
\* "LocalUngated" skips the decision.
Create(p) ==
    \* The ID is free; otherwise the create fails with "already exists".
    /\ holder = "none"
    \* The decision, or the planted bug on its path.
    /\ \/ p \in rights
       \/ Bug = "LocalUngated"
    \* The ID is taken, and we remember whether that was admitted.
    /\ holder' = p
    /\ admitted' = (p \in rights)
    /\ UNCHANGED rights

\* A create without an identity: nobody can be checked, so it is refused in
\* the transaction. Bug "AnonymousAdmitted" lets it commit.
CreateAnonymous ==
    /\ holder = "none"
    /\ Bug = "AnonymousAdmitted"
    /\ holder' = "anonymous"
    /\ admitted' = FALSE
    /\ UNCHANGED rights

\* Every step the system can take.
Next == \/ ChangeRights
        \/ \E p \in People : Create(p)
        \/ CreateAnonymous

\* The whole behaviour: start, then any steps.
Spec == Init /\ [][Next]_vars

\* Promise 1: a person who holds the ID was admitted by the rights when the
\* create committed. (A create without an identity is promise 2's.)
INV_NoSquat == holder \in People => admitted

\* Promise 2: no create without an identity commits.
INV_NoAnonymous == holder # "anonymous"
=============================================================================
