---------------------------- MODULE CreateGate ----------------------------
\* The story, in plain words.
\*
\* A collection's policy says who may add a document to it (the `create` of
\* its resource's `collection` section, such as `author->publish`). A
\* document's ID comes from its content, so two people who write the same book
\* get the same ID, and only the first one to commit holds it. Two people act:
\* "a" and "b". Someone else grants and revokes their right to create at any
\* time, on the provider that holds the policy.
\*
\* Two providers:
\*   * the local engine registers the document inside the create's own
\*     transaction, so it decides `create` there, on the rights as they are;
\*   * Vera (remote) cannot join the transaction. Before the transaction the
\*     node reads Vera's certified state, which may lag behind the rights, and
\*     decides `create` on it; inside the transaction a refused create writes
\*     nothing. After the commit the node owes Vera the registration, and Vera
\*     decides `create` again on the rights as they are then, which is final.
\*
\* While Vera does not hold the registration of a document in such a
\* collection, only the creator the node admitted reads it, so a program can
\* read back what it just wrote. A refusal at registration is final and never
\* sent again, and hides the document from its creator too. A refusal for
\* another reason may be sent again, and hides it until Vera holds it. A takeover can
\* void a registration Vera held; it is owed again, and hidden from everyone.
\*
\* A document that arrives from a peer (a replica) is owed as this node's own
\* registration with no relationships, which Vera refuses as a create; it
\* clears once the creator's own registration lands, and is sent a bounded
\* number of times before it is parked.
\*
\* What must never happen:
\*   1. someone holds the document's ID who was not admitted by the rights the
\*      node decided on when it committed (the certified state for Vera, the
\*      rights themselves for the local engine) - INV_NoSquat;
\*   2. a create without an identity commits - INV_NoAnonymous;
\*   3. before Vera holds its registration, anyone but a creator the node
\*      admitted reads the document, or anyone at all after a refusal or a
\*      void - INV_HiddenUntilRegistered;
\*   4. a registration Vera refused as a create is sent again
\*      - INV_RefusalFinal;
\*   5. a replica's registration is sent more than MaxReplicaSends times
\*      - INV_ReplicaBounded;
\*   6. the local engine lets someone link a document it holds to an object
\*      under which they could not have created it - INV_NoForeignLink.
\*
\* A document the local engine holds can later be linked to a further object
\* through the relationship API. That link files the document there exactly as
\* a create would have, so it needs the same right, read in the transaction
\* that stores the link: otherwise whoever may create under their own object
\* creates there and moves the document under someone else's. Vera answers the
\* relationship changes sent to it by its own rules, which are not modelled.
\*
\* What the model leaves open on purpose: someone admitted when the node
\* decided, whose right was revoked before Vera checked, holds the ID of a
\* document that its creator reads until Vera refuses it, and nobody after.
\*
\* The code: the decision before the transaction is the CreateDecision input
\* resolved by resolve_create_decision in crates/database/db/src/write/
\* prepare_create.rs through authorize_create_through in crates/engine/acp/
\* src/create_decision.rs, and the create refuses on it in create_gate,
\* crates/database/db/src/write/create/gate.rs. The local engine decides in
\* the create's transaction in register_created_doc, crates/database/db/src/
\* write/autocommit/helpers.rs. Who reads while owed: PendingRegistration::hidden
\* in crates/engine/acp/src/pending.rs; hidden on a void: owe_again in
\* crates/engine/acp/src/external/voided.rs; the final refusal:
\* PendingRegistration::create_refused and note_failure in crates/engine/acp/
\* src/external/registration.rs; the replica bound and its clearing:
\* MAX_REPLICA_CREATE_SENDS and parked_create there. The anonymous refusal:
\* create_gate in gate.rs. The link: check_link in crates/engine/acp/src/
\* zanzibar/acp/create_gate.rs. Lean proves the decision equal to acp-rs's,
\* and what a link is decided on (proofs/lean/CreateDecision.lean).

EXTENDS Naturals

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
\* Remote is TRUE for Vera and FALSE for the local engine.
\* MaxReplicaSends bounds how often a replica's registration is sent.
CONSTANTS Bug, Remote, MaxReplicaSends

\* rights:    who may create right now, on the provider.
\* certified: who may create in the certified state the node last read.
\* holder:    who holds the document's ID on this node, "none" before.
\* admitted:  whether the holder was admitted by the rights the node decided
\*            on when it committed; kept only to state promise 1.
\* reg:       the registration: "none", "owed", "refused" (as a create, final),
\*            "rejected" (for another reason, may be sent again) or "held".
\* hidden:    whether the owed record hides the document from its creator.
\* voided:    whether a takeover voided the registration.
\* rejected:  whether Vera ever refused the registration for another reason.
\* resent:    turns TRUE when a refused registration is sent again.
\* replica:   a replica's record: "none", "owed", "parked" or "cleared".
\* replicaSends: how often the replica's registration was sent.
\* origin:    the creator's own registration of the replica on its node:
\*            "pending", "held" or "refused".
\* foreign:   turns TRUE when a link is stored for someone who had no right
\*            to create under the object it names; kept to state promise 6.
VARIABLES rights, certified, holder, admitted, reg, hidden, voided, rejected, resent,
          replica, replicaSends, origin, foreign

\* A credential check has read the record and can overlap settlement.
VARIABLE checking

recordVars == <<rights, certified, holder, admitted, reg, hidden, voided, rejected, resent,
          replica, replicaSends, origin, foreign>>

vars == <<recordVars, checking>>

\* The two people who may try to create the same document.
People == {"a", "b"}

\* Any rights to start with; the node has read them; nothing exists yet.
Init == /\ checking = FALSE
        /\ rights \in SUBSET People
        /\ certified = rights
        /\ holder = "none"
        /\ admitted = TRUE
        /\ reg = "none"
        /\ hidden = FALSE
        /\ voided = FALSE
        /\ rejected = FALSE
        /\ resent = FALSE
        /\ replica = "none"
        /\ replicaSends = 0
        /\ origin = "pending"
        /\ foreign = FALSE

\* The local engine's state never lags: it decides on the rights themselves.
\* So only Vera's certified state can differ from them.
Rights(view) == IF Remote THEN view ELSE rights

\* Someone grants or revokes create rights on the provider.
ChangeRights == /\ rights' \in SUBSET People
                \* The local engine reads the rights themselves.
                /\ certified' = IF Remote THEN certified ELSE rights'
                /\ UNCHANGED <<holder, admitted, reg, hidden, voided, rejected, resent,
                               replica, replicaSends, origin, foreign>>

\* The node reads a newer certified state from Vera.
Certify == /\ Remote
           /\ certified' = rights
           /\ UNCHANGED <<rights, holder, admitted, reg, hidden, voided, rejected, resent,
                          replica, replicaSends, origin, foreign>>

\* Person p creates the document. The guard: p is admitted by the rights the
\* node decides on (the certified state for Vera, decided before the
\* transaction; the rights for the local engine, decided inside it). A refused
\* create writes nothing. Bug "NoPreCheck" skips Vera's decision before the
\* transaction, and "LocalUngated" the local engine's.
Create(p) ==
    \* The ID is free; otherwise the create fails with "already exists".
    /\ holder = "none"
    \* The decision, or the planted bug on its path.
    /\ \/ p \in Rights(certified)
       \/ Remote /\ Bug = "NoPreCheck"
       \/ ~Remote /\ Bug = "LocalUngated"
    \* The ID is taken, and we remember whether that was admitted.
    /\ holder' = p
    /\ admitted' = (p \in Rights(certified))
    \* Vera is owed the registration; the local engine registers at once.
    /\ reg' = IF Remote THEN "owed" ELSE "held"
    \* The owed record is of this node's own create: its creator reads it.
    /\ hidden' = FALSE
    /\ UNCHANGED <<rights, certified, voided, rejected, resent, replica, replicaSends, origin, foreign>>

\* The document's holder p links it to a further object under the local
\* engine. The rights here are those on that object, as they are now: they may
\* have changed since the create. The guard: p holds them, in the transaction
\* that stores the link. Bug "LinkUngated" asks only that p owns the document.
Link(p) ==
    \* Only a document the local engine holds.
    /\ ~Remote
    /\ holder = p
    /\ reg = "held"
    \* The decision, or the planted bug.
    /\ p \in rights \/ Bug = "LinkUngated"
    \* Remember whether a link was stored without the right.
    /\ foreign' = (foreign \/ p \notin rights)
    /\ UNCHANGED <<rights, certified, holder, admitted, reg, hidden, voided, rejected, resent,
                   replica, replicaSends, origin>>

\* A create without an identity: nobody can be checked, so it is refused in
\* the transaction. Bug "AnonymousAdmitted" lets it commit.
CreateAnonymous ==
    /\ holder = "none"
    /\ Bug = "AnonymousAdmitted"
    /\ holder' = "anonymous"
    /\ admitted' = FALSE
    /\ reg' = IF Remote THEN "owed" ELSE "held"
    /\ hidden' = FALSE
    /\ UNCHANGED <<rights, certified, voided, rejected, resent, replica, replicaSends, origin, foreign>>

\* The node sends the owed registration; Vera decides `create` on the rights
\* as they are now. Admitted: Vera holds it. Refused: the refusal is final.
Settle == /\ reg = "owed"
          /\ reg' = IF holder \in rights THEN "held" ELSE "refused"
          /\ UNCHANGED <<rights, certified, holder, admitted, hidden, voided, rejected, resent,
                         replica, replicaSends, origin, foreign>>

\* Vera refuses the registration for a reason that is not the create rule.
Reject == /\ Remote
          /\ reg = "owed"
          /\ reg' = "rejected"
          /\ rejected' = TRUE
          /\ UNCHANGED <<rights, certified, holder, admitted, hidden, voided, resent,
                         replica, replicaSends, origin, foreign>>

\* Such a registration is staged to be sent again, by its creator with a new
\* authority or after a failed lookup. The record goes on hiding the document;
\* Bug "RestageForgetsRefusal" loses that.
Restage == /\ reg = "rejected"
           /\ reg' = "owed"
           /\ hidden' = (hidden \/ Bug # "RestageForgetsRefusal")
           /\ UNCHANGED <<rights, certified, holder, admitted, voided, rejected, resent,
                          replica, replicaSends, origin, foreign>>

\* A refused registration is sent again. Only Bug "ResendRefused" does it.
Resend == /\ reg = "refused"
          /\ Bug = "ResendRefused"
          /\ resent' = TRUE
          /\ reg' = IF holder \in rights THEN "held" ELSE "refused"
          /\ UNCHANGED <<rights, certified, holder, admitted, hidden,
                         voided, rejected, replica, replicaSends, origin, foreign>>

\* A takeover voids a registration Vera held: it is owed again. The record
\* hides the document; Bug "VoidDropsGated" loses that.
Void == /\ Remote
        /\ reg = "held"
        /\ reg' = "owed"
        /\ hidden' = (Bug # "VoidDropsGated")
        /\ voided' = TRUE
        /\ UNCHANGED <<rights, certified, holder, admitted, rejected, resent,
                       replica, replicaSends, origin, foreign>>

\* Who reads the document. Vera holding the registration lets the policy
\* decide (anyone here, the policy's readers being beside the point). Owed,
\* a record that is not hidden lets its creator read. Refused, nobody reads.
Reads(x) == \/ reg = "held"
            \/ reg = "owed" /\ ~hidden /\ x = holder
            \* Bug "OthersReadOwed": someone else reads while it is owed.
            \/ Bug = "OthersReadOwed" /\ reg = "owed" /\ x # holder
            \* Bug "CreatorReadsRefused": the creator reads what Vera refused.
            \/ Bug = "CreatorReadsRefused" /\ reg = "refused" /\ x = holder

\* A replica arrives from a peer and is owed as this node's registration.
ReceiveReplica == /\ replica = "none"
                  /\ replica' = "owed"
                  /\ UNCHANGED <<rights, certified, holder, admitted, reg,
                                 hidden, voided, rejected, resent, replicaSends, origin, foreign>>

\* The creator's own registration of the replica, on its node, settles.
OriginSettles == /\ origin = "pending"
                 /\ origin' \in {"held", "refused"}
                 /\ UNCHANGED <<rights, certified, holder, admitted, reg,
                                hidden, voided, rejected, resent, replica, replicaSends, foreign>>

\* The node settles the replica's record. Held by its creator: cleared,
\* nothing sent. Otherwise it is sent and refused as a create; once it was
\* sent MaxReplicaSends times it is parked. Bug "ReplicaUnbounded" never
\* parks it.
SettleReplica ==
    /\ replica = "owed"
    /\ IF origin = "held"
       THEN /\ replica' = "cleared"
            /\ UNCHANGED replicaSends
       ELSE /\ replicaSends' = replicaSends + 1
            /\ replica' = IF replicaSends + 1 >= MaxReplicaSends
                             /\ Bug # "ReplicaUnbounded"
                          THEN "parked" ELSE "owed"
    /\ UNCHANGED <<rights, certified, holder, admitted, reg, hidden, voided, rejected, resent,
                   origin, foreign>>

\* A parked replica is cleared, unsent, once its creator's registration is
\* held.
ClearParked == /\ replica = "parked"
               /\ origin = "held"
               /\ replica' = "cleared"
               /\ UNCHANGED <<rights, certified, holder, admitted, reg, hidden,
                              voided, rejected, resent, replicaSends, origin, foreign>>

\* Every step the system can take.
Step == \/ ChangeRights
        \/ Certify
        \/ \E p \in People : Create(p)
        \/ \E p \in People : Link(p)
        \/ CreateAnonymous
        \/ Settle
        \/ Reject
        \/ Restage
        \/ Resend
        \/ Void
        \/ ReceiveReplica
        \/ OriginSettles
        \/ SettleReplica
        \/ ClearParked

BeginReauthorization ==
    /\ Remote /\ reg = "owed" /\ ~checking
    /\ checking' = TRUE
    /\ UNCHANGED recordVars

\* Only the write transaction can tell whether a final refusal intervened.
FinishReauthorization ==
    /\ checking
    /\ checking' = FALSE
    /\ IF reg = "refused" /\ Bug = "StaleReauthorization"
          THEN /\ reg' = "owed"
               /\ resent' = TRUE
               /\ UNCHANGED <<rights, certified, holder, admitted, hidden, voided,
                              rejected, replica, replicaSends, origin, foreign>>
          ELSE UNCHANGED recordVars

Next == \/ Step /\ UNCHANGED checking
        \/ BeginReauthorization
        \/ FinishReauthorization

\* The whole behaviour: start, then any steps.
Spec == Init /\ [][Next]_vars

\* Promise 1: a person who holds the ID was admitted by what the node decided
\* on. (A create without an identity is promise 2's.)
INV_NoSquat == holder \in People => admitted

\* Promise 2: no create without an identity commits.
INV_NoAnonymous == holder # "anonymous"

\* Promise 3: under Vera nobody reads the document before Vera holds it, but
\* the creator the node admitted, while its create waits for Vera's answer.
\* Consider the actor who archived the create before the provider answered.
\* txn/context.rs, spared_by_owed_archive: an archive never overrides hidden.
History(x) == x = holder /\ (Reads(x) \/ (Bug = "ArchiveOverridesRefusal" /\ reg = "rejected"))
\* A staged parent may support a child only while visible to its creator.
Vouches(x) == reg = "owed" /\ x = holder /\ (~hidden \/ Bug = "HiddenParentVouches")
\* The same visibility bound applies to reads, archive history and parent evidence.
INV_HiddenUntilRegistered ==
    Remote => \A x \in People : (Reads(x) \/ History(x) \/ Vouches(x)) =>
        \/ reg = "held"
        \/ reg = "owed" /\ ~voided /\ ~rejected /\ x = holder /\ admitted

\* Promise 4: a refused registration is never sent again.
INV_RefusalFinal == ~resent

\* Promise 5: a replica's registration is sent a bounded number of times.
INV_ReplicaBounded == replicaSends <= MaxReplicaSends

\* Promise 6: nobody links a document to an object they could not have
\* created it under.
INV_NoForeignLink == ~foreign

\* The replica counter cannot pass the bound plus one before a check fails,
\* so the state space stays finite in every configuration.
StateBound == replicaSends <= MaxReplicaSends + 1
=============================================================================
