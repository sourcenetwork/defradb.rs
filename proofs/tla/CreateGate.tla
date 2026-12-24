---------------------------- MODULE CreateGate ----------------------------
\* The story, in plain words.
\*
\* A collection's policy says who may add a document to it (the `create` of
\* its resource's `collection` section). Who holds that right is written in
\* the policy's relationship log, as grants and revocations. A document's ID
\* comes from its content, so two people who write the same book get the same
\* ID, and only the first one to commit holds it: the document is bound to
\* its creator, and a create of it by anyone else is refused.
\*
\* Three creators act: "a" and "b", who sign their own creates, and the node,
\* which owns every create made with no caller identity. Someone else grants
\* and revokes the right to create at any time.
\*
\* A create runs as a transaction. It reads the log's heads, writes the
\* create as an operation of the log on top of them, and judges the log in
\* the same transaction. The create commits only if the log counts it. The
\* judgement reads the policy's withdrawal key with validation, so a
\* revocation that commits while the create is open makes the create's commit
\* fail; the create then runs again, now on top of the revocation, and is
\* refused. A grant that commits meanwhile is not watched: the create is
\* judged without it and refused, which is safe.
\*
\* What must never happen:
\*   1. someone holds the document's ID whom the rights did not admit when
\*      the create committed - INV_NoSquat;
\*   2. the ID is held by nobody in particular: every create has a creator,
\*      the caller or, with no caller identity, the node - INV_EveryCreateHasACreator.
\*
\* The code:
\*   crates/database/db/src/write/create.rs  record_create (the create's
\*       transaction records the create in the policy's log, as the caller
\*       or the node, and is refused when the log does not count it)
\*   crates/database/db/src/access/relationships/create.rs  DB::record_create
\*       (binds the document to its creator and judges the log)
\*   crates/database/db/src/access/relationships/judge.rs  judge (reads the
\*       withdrawal key validated, through store::watch_withdrawals)
\*   crates/database/db/src/write/autocommit/helpers.rs  register_created_doc
\*       (a DocID already taken is refused with "already exists")
\*   crates/database/db/src/write/create/gate.rs  create_gate (the links a
\*       create carries; no refusal of its own)

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANTS Bug

\* rights:    who may create right now, as the log on this node says.
\* phase:     the create's transaction: "idle", "open" (it read the heads),
\*            or "done" (it committed or was refused).
\* who:       whose create the open transaction is.
\* seen:      the rights in the heads the open create read.
\* revoked:   a revocation committed while the create was open.
\* holder:    who holds the document's ID on this node, "none" before.
\* admitted:  whether the holder held the right when its create committed;
\*            kept only to state promise 1.
VARIABLES rights, phase, who, seen, revoked, holder, admitted

\* Every variable, for stuttering steps.
vars == <<rights, phase, who, seen, revoked, holder, admitted>>

\* The two callers who sign their own creates.
People == {"a", "b"}

\* Everyone who can be a document's creator: the callers and the node.
Creators == People \cup {"node"}

\* Any rights to start with; nothing is open and nothing exists yet.
Init == /\ rights \in SUBSET Creators
        /\ phase = "idle"
        /\ who = "none"
        /\ seen = {}
        /\ revoked = FALSE
        /\ holder = "none"
        /\ admitted = TRUE

\* Someone grants the right to create to c. A grant is never watched by an
\* open create.
Grant(c) == /\ rights' = rights \cup {c}
            /\ UNCHANGED <<phase, who, seen, revoked, holder, admitted>>

\* Someone revokes c's right to create. An open create notices it at commit,
\* because the revocation writes the withdrawal key the judgement validates.
Revoke(c) == /\ c \in rights
             /\ rights' = rights \ {c}
             /\ revoked' = (phase = "open")
             /\ UNCHANGED <<phase, who, seen, holder, admitted>>

\* The creator of a request: the caller who signed it, or the node when the
\* request carries no identity. Bug "AnonymousUnbound" gives an anonymous
\* create no creator at all.
CreatorOf(caller) == IF caller # "anonymous" THEN caller
                     ELSE IF Bug = "AnonymousUnbound" THEN "anonymous"
                     ELSE "node"

\* A create opens: it reads the log's heads, and with them the rights.
Open(caller) == /\ phase = "idle"
                /\ holder = "none"
                /\ phase' = "open"
                /\ who' = CreatorOf(caller)
                /\ seen' = rights
                /\ revoked' = FALSE
                /\ UNCHANGED <<rights, holder, admitted>>

\* The rights the judgement decides by. In the log they are the rights in
\* the create's causal past; a revocation committed meanwhile fails the
\* commit (Retry), so a commit that goes through decided on rights that
\* still stand. Bug "UnwatchedWithdrawal" skips the validated read, so the
\* create is judged on the heads it read even after a revocation.
Decides(c) == c \in seen

\* The create commits: the log counts it and the ID is free. Bug
\* "LocalUngated" skips the decision. Bug "AnonymousUnbound" commits a create
\* with no creator, unchecked, as if nobody's create needed a right.
Commit == /\ phase = "open"
          /\ ~revoked \/ Bug = "UnwatchedWithdrawal"
          /\ holder = "none"
          /\ \/ Decides(who)
             \/ Bug = "LocalUngated"
             \/ (Bug = "AnonymousUnbound" /\ who = "anonymous")
          /\ holder' = who
          /\ admitted' = (who \in rights)
          /\ phase' = "done"
          /\ UNCHANGED <<rights, who, seen, revoked>>

\* The log does not count the create: the transaction writes nothing.
Refuse == /\ phase = "open"
          /\ ~revoked
          /\ ~Decides(who)
          /\ phase' = "done"
          /\ UNCHANGED <<rights, who, seen, revoked, holder, admitted>>

\* A revocation committed while the create was open: the commit fails on
\* the withdrawal key and the attempt runs again, reading the heads anew.
Retry == /\ phase = "open"
         /\ revoked
         /\ Bug # "UnwatchedWithdrawal"
         /\ seen' = rights
         /\ revoked' = FALSE
         /\ UNCHANGED <<rights, phase, who, holder, admitted>>

\* A finished create leaves the node ready for the next one.
Finish == /\ phase = "done"
          /\ phase' = "idle"
          /\ who' = "none"
          /\ seen' = {}
          /\ UNCHANGED <<rights, revoked, holder, admitted>>

\* Every step the system can take.
Next == \/ \E c \in Creators : Grant(c) \/ Revoke(c)
        \/ \E caller \in People \cup {"anonymous"} : Open(caller)
        \/ Commit \/ Refuse \/ Retry \/ Finish

\* The whole behaviour: start, then any steps.
Spec == Init /\ [][Next]_vars

\* Promise 1: whoever holds the ID held the right to create when its create
\* committed, the node included.
INV_NoSquat == holder # "none" => admitted

\* Promise 2: the ID is never held by a create with no creator.
INV_EveryCreateHasACreator == holder \in Creators \cup {"none"}
=============================================================================
