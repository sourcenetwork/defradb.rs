-------------------- MODULE UsersetRelationManager --------------------
\* The story. Someone asks to add or remove a relationship on a document
\* under a policy. Before the policy's log records the operation, the node
\* checks, in the same transaction, that the requester may make it
\* (authorize_change): the document's owner may; otherwise the resource must
\* declare the relation and name a manager for it other than the owner, and
\* the acp-rs library's check_management, run over this node's copy of the view, must find
\* the requester among that relation's managers. A manager may be named
\* directly, by a wildcard, or through a userset on one exact document of
\* another resource (here a `nodes` document's `owner` or `administrator`
\* relation, as in the bound test's policy). A userset on another document, or
\* a manager of another relation, gives nothing. This is a relation the policy
\* declares; the node administrator's own route was dropped (decision 21).
\*
\* Meanwhile the `nodes` document's owner may revoke the administrator's
\* relation in another transaction. The check read that membership from the
\* view inside the grant's transaction, and the read is validated at commit,
\* so a revocation that commits first makes the grant conflict.
\*
\* A delete of a relationship naming the requester itself, as an actor, needs
\* none of that: the relation only has to be declared (a subject may always
\* leave, acp1.5 decision 77; the owner relation is refused before this check,
\* and a userset or wildcard target is not the requester itself).
\*
\* What must never happen:
\*   - the check answers differently from the declared membership rule
\*     (INV_Membership);
\*   - a delete by someone who is neither the owner nor a manager passes when
\*     its target is not the requester itself (INV_OnlySubjectLeaves);
\*   - a grant commits on a membership a revocation removed meanwhile
\*     (INV_Revocation).
\*
\* Rust: crates/engine/acp/src/zanzibar/acp/document_acp.rs authorize_change
\* (owner, then a delete naming the requester itself, then the declared and
\* non-owner-managed relation, then manages);
\* crates/engine/acp/src/acp_view/mod.rs manages (Evaluation::check_management
\* over the view); crates/database/db/src/access/dac/client/in_txn.rs
\* DocumentRelationships::in_txn (the check and the log operation in one
\* transaction). Bound by crates/entry-points/defra-node/tests/unit/
\* userset_manager.rs.
EXTENDS Naturals
\* Each RED value of Bug removes one authority or conflict guard; "None" is the design.
CONSTANT Bug
\* The variables: whether a check ever disagreed with the rule, whether the
\* administrator membership is still there, the view's version of it, whether
\* a grant is staged, the version that grant read, and whether a stale grant
\* committed.
\* (leaked: whether a delete by neither the owner nor a manager passed for a
\* target other than the requester.)
VARIABLES mismatch, adminLive, version, staged, seen, stale, leaked
\* Every variable, for stuttering steps.
vars == <<mismatch, adminLive, version, staged, seen, stale, leaked>>
\* At the start the administrator is a member and nothing is staged.
Init == /\ mismatch = FALSE /\ adminLive = TRUE /\ version = 0              \* no disagreement, member, version 0
        /\ staged = FALSE /\ seen = 0 /\ stale = FALSE                      \* no grant, nothing stale
        /\ leaked = FALSE                                                    \* no stranger's delete passed
\* One check, for any combination of facts: the requester owns the document
\* (owner); the resource declares the relation and names a non-owner manager
\* for it (declared); the requester is a manager directly (direct) or by a
\* wildcard (wildcard); the manager userset names this exact `nodes` document
\* (same), whose owner (nodeOwner) or current administrator (nodeAdmin) the
\* requester is; the change is a delete (delete) whose target is the
\* requester itself as an actor (self), on a relation the resource declares
\* (named). The rule is `expected`; what the code answers is `actual`,
\* which each RED changes in one place.
Attempt(owner, declared, direct, wildcard, same, nodeOwner, nodeAdmin, delete, self, named) ==
  LET manager == declared /\ (direct \/ wildcard \/
        (same /\ (nodeOwner \/ (nodeAdmin /\ adminLive))))                \* a manager of the relation
      leaves == delete /\ self /\ named                                    \* the subject leaving
      expected == owner \/ leaves \/ manager                               \* the rule
      actual == (owner /\ Bug # "Owner") \/                                \* the owner passes
        (delete /\ (self \/ Bug = "AnySubject") /\ named /\ Bug # "NoLeave") \/ \* a delete naming the requester
        ((declared \/ Bug = "Target") /\                                   \* only a declared, managed relation
          ((direct /\ Bug # "Direct") \/ (wildcard /\ Bug # "Wildcard") \/ \* direct or wildcard managers
           ((same \/ Bug = "Node") /\                                      \* a userset on this exact document
             ((nodeOwner /\ Bug # "NodeOwner") \/                          \* its owner
              (nodeAdmin /\ adminLive /\ Bug # "NodeAdmin")))))            \* or its current administrator
  IN /\ mismatch' = (mismatch \/ (actual # expected))                      \* remember any disagreement
     /\ leaked' = (leaked \/ (actual /\ delete /\ ~owner /\ ~manager /\ ~self)) \* a stranger's delete passed
     /\ UNCHANGED <<adminLive, version, staged, seen, stale>>
\* The administrator stages a grant in its transaction, reading the membership.
Stage == /\ adminLive /\ ~staged /\ staged' = TRUE /\ seen' = version       \* staged at the version read
         /\ UNCHANGED <<mismatch, adminLive, version, stale, leaked>>
\* The `nodes` document's owner revokes the administrator relation, which
\* rewrites the view key the check read.
Revoke == /\ adminLive /\ adminLive' = FALSE /\ version' = 1                \* the membership goes
          /\ UNCHANGED <<mismatch, staged, seen, stale, leaked>>
\* The grant's transaction commits. Its validated read conflicts if the
\* membership changed (the Conflict RED commits anyway, stale).
Commit == /\ staged /\ staged' = FALSE                                       \* the grant leaves staging
          /\ stale' = (stale \/ (seen # version /\ Bug = "Conflict"))       \* a stale grant got through
          /\ UNCHANGED <<mismatch, adminLive, version, seen, leaked>>
\* The grant's transaction is discarded, or ends in its conflict.
Discard == /\ staged /\ staged' = FALSE                                      \* nothing commits
           /\ UNCHANGED <<mismatch, adminLive, version, seen, stale, leaked>>
\* Any check, or the grant and the revocation in any order.
Next == (\E owner, declared, direct, wildcard, same, nodeOwner, nodeAdmin,
            delete, self, named \in BOOLEAN :
           Attempt(owner, declared, direct, wildcard, same, nodeOwner, nodeAdmin,
                   delete, self, named))
        \/ Stage \/ Revoke \/ Commit \/ Discard
\* Every behaviour from the start.
Spec == Init /\ [][Next]_vars
\* Promise: every check answers as the declared membership rule says.
INV_Membership == ~mismatch
\* Promise: no grant commits on a membership a revocation removed meanwhile.
INV_Revocation == ~stale
\* Promise: only the owner, a manager, or the subject itself deletes a
\* relationship.
INV_OnlySubjectLeaves == ~leaked
=============================================================================
