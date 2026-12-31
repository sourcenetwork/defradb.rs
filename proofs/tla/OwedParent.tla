---------------------------- MODULE OwedParent ----------------------------
\* The story, in plain words.
\*
\* A collection's policy lets somebody add a child under a parent only when
\* they hold a right on the parent. Vera holds the parent's registration, and
\* learns of it only after the transaction that made the parent committed. A
\* child made in that same transaction, or before Vera has answered, names a
\* parent Vera does not know. The node decides it on what it recorded itself:
\*
\*   * "a" made the parent and so owns it;
\*   * "b" holds a right on it that "a" granted, a change the node still owes;
\*   * "g" made the grandparent, the object the parent names, and holds the
\*     right on the parent through it;
\*   * "m" is a stranger, who may claim anything.
\*
\* Nothing gates the parent's own create, so its registration does not wait
\* for the grandparent's.
\*
\* The parent's record may stop being worth anything: Vera refuses the
\* registration for good, or it is stuck (Vera failed to take it, or nothing
\* lets the node send it). "a" may also take the grant back; that revocation
\* counts from its commit, before Vera has it.
\*
\* Vera then decides the child again, and a refusal there is final: the child
\* is deleted. The records are not sent in the order they were made, so the
\* child waits for its parent, for the grant it was admitted on, and for the
\* grandparent it was admitted through. The child's own record names the
\* grandparent: once the parent is settled its record, which named it, is gone.
\*
\* What must never happen:
\*   1. the node admits a child for somebody whose right neither its own live
\*      record nor Vera's state shows - INV_OnRecord;
\*   2. a child is refused for good, and lost, though nobody refused its
\*      parent, or the grant or grandparent its maker's right came from, and
\*      nobody took the grant back - INV_NoLostChild;
\*   3. Vera holds a child whose parent it does not hold - INV_ChildOfHeld.
\*
\* What the model leaves open on purpose: a child admitted on a parent Vera
\* later refuses is refused as well and released. Meanwhile only the creator the
\* node admitted read it (CreateGate.tla, INV_HiddenUntilRegistered).
\*
\* The code: OwedCreate::decide in crates/engine/acp/src/owed_create.rs, asked
\* by create_gate in crates/database/db/src/write/create/gate.rs; the wait is
\* held_back in crates/engine/acp/src/external/held.rs. The decision's shape
\* is proofs/lean/OwedCreate.lean.
EXTENDS Naturals

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANT Bug

\* grand:    the grandparent's registration, as the parent's.
\* parent:   its registration: "none", "owed", "stuck", "refused" or "held".
\* grant:    "a"'s grant to "b": "none", "owed", "refused" or "held".
\* revoke:   taking it back: "none", "owed" or "held".
\* child:    the child's registration, as the parent's.
\* by:       who made the child, "none" before.
\* onGrant:  whether the child was admitted on the owed grant.
\* onGrand:  whether it was admitted through the owed grandparent.
\* admitted: whether the child's maker had the right; kept for promise 1.
VARIABLES grand, parent, grant, revoke, child, by, onGrant, onGrand, admitted

\* Every variable, for stuttering steps.
vars == <<grand, parent, grant, revoke, child, by, onGrant, onGrand, admitted>>

\* The creator, the one granted a right, the grandparent's creator, and the
\* stranger.
Actors == {"a", "b", "g", "m"}

\* Nothing exists yet.
Init == /\ grand = "none"
        /\ parent = "none"
        /\ grant = "none"
        /\ revoke = "none"
        /\ child = "none"
        /\ by = "none"
        /\ onGrant = FALSE
        /\ onGrand = FALSE
        /\ admitted = TRUE

\* What the node's own record says while the parent waits to be sent.
Recorded(p) == /\ parent = "owed"
               /\ \/ p = "a"
                  \/ p = "b" /\ grant = "owed" /\ revoke = "none"
                  \/ p = "g" /\ grand \in {"owed", "held"}

\* What Vera's state says, less what an owed revocation takes at once.
Certified(p) == /\ parent = "held"
                /\ \/ p = "a"
                   \/ p = "b" /\ grant = "held" /\ revoke = "none"
                   \/ p = "g" /\ grand = "held"

\* What Vera itself answers when the child is registered.
VeraAdmits(p) == /\ parent = "held"
                 /\ \/ p = "a"
                    \/ p = "b" /\ grant = "held" /\ revoke # "held"
                    \/ p = "g" /\ grand = "held"

\* "g" makes the grandparent, before the parent that names it.
CreateGrand == /\ grand = "none"
               /\ parent = "none"
               /\ grand' \in {"owed", "stuck"}
               /\ UNCHANGED <<parent, grant, revoke, child, by, onGrant, onGrand, admitted>>

\* "a" makes the parent. With no credential to send it, it is stuck at once.
CreateParent == /\ parent = "none"
                /\ parent' \in {"owed", "stuck"}
                /\ UNCHANGED <<grand, grant, revoke, child, by, onGrant, onGrand, admitted>>

\* "a" grants "b" a right on the parent.
Grant == /\ parent \in {"owed", "held"}
         /\ grant = "none"
         /\ grant' = "owed"
         /\ UNCHANGED <<grand, parent, revoke, child, by, onGrant, onGrand, admitted>>

\* "a" takes it back.
Revoke == /\ grant \in {"owed", "held"}
          /\ revoke = "none"
          /\ revoke' = "owed"
          /\ UNCHANGED <<grand, parent, grant, child, by, onGrant, onGrand, admitted>>

\* p makes a child under the parent. The guard: the node's live record or
\* Vera's state shows the right. Bugs: "ClaimedCreator" believes whoever asks,
\* "StuckCounts" takes a record that is not waiting for its first sending,
\* "RevokedCounts" overlooks an owed revocation.
CreateChild(p) ==
    /\ child = "none"
    /\ \/ Recorded(p)
       \/ Certified(p)
       \/ Bug = "ClaimedCreator" /\ parent = "owed"
       \/ Bug = "StuckCounts" /\ parent \in {"stuck", "refused"} /\ p = "a"
       \/ Bug = "RevokedCounts" /\ parent = "owed" /\ p = "b" /\ grant = "owed"
    /\ child' = "owed"
    /\ by' = p
    /\ onGrant' = (p = "b" /\ grant = "owed")
    /\ onGrand' = (p = "g" /\ grand = "owed")
    /\ admitted' = (Recorded(p) \/ Certified(p))
    /\ UNCHANGED <<grand, parent, grant, revoke>>

\* The grandparent is sent, as the parent is, and as often.
SettleGrand == /\ grand = "owed"
               /\ grand' \in {"held", "refused", "stuck"}
               /\ UNCHANGED <<parent, grant, revoke, child, by, onGrant, onGrand, admitted>>

\* A stuck grandparent gets a fresh credential.
UnstickGrand == /\ grand = "stuck"
                /\ grand' = "owed"
                /\ UNCHANGED <<parent, grant, revoke, child, by, onGrant, onGrand, admitted>>

\* The parent is sent, whatever its own parent came to: Vera takes it, refuses it for good, or it gets stuck.
SettleParent == /\ parent = "owed"
                /\ parent' \in {"held", "refused", "stuck"}
                /\ UNCHANGED <<grand, grant, revoke, child, by, onGrant, onGrand, admitted>>

\* A stuck parent gets a fresh credential and waits to be sent again.
Unstick == /\ parent = "stuck"
           /\ parent' = "owed"
           /\ UNCHANGED <<grand, grant, revoke, child, by, onGrant, onGrand, admitted>>

\* A grant is sent once Vera holds its object.
SettleGrant == /\ grant = "owed"
               /\ parent = "held"
               /\ grant' \in {"held", "refused"}
               /\ UNCHANGED <<grand, parent, revoke, child, by, onGrant, onGrand, admitted>>

\* The revocation is sent after the grant it takes back.
SettleRevoke == /\ revoke = "owed"
                /\ grant \in {"held", "refused"}
                /\ revoke' = "held"
                /\ UNCHANGED <<grand, parent, grant, child, by, onGrant, onGrand, admitted>>

\* The child is sent, and Vera decides it for good. The guard: its parent is
\* settled, and so are the grant it was admitted on and the grandparent it was
\* admitted through. Bug "ChildFirst" does not wait for the parent,
\* "GrantNotAwaited" not for the grant, and "GrandNotAwaited" not for the
\* grandparent.
SettleChild ==
    /\ child = "owed"
    /\ parent \in {"held", "refused"} \/ Bug = "ChildFirst"
    /\ \/ ~onGrant
       \/ grant # "owed"
       \* No grant is ever sent under a refused parent.
       \/ parent = "refused"
       \/ Bug = "GrantNotAwaited"
    /\ \/ ~onGrand
       \/ grand \in {"held", "refused"}
       \/ Bug = "GrandNotAwaited"
    /\ child' = IF VeraAdmits(by) THEN "held" ELSE "refused"
    /\ UNCHANGED <<grand, parent, grant, revoke, by, onGrant, onGrand, admitted>>

\* Every step the system can take.
Next == \/ CreateGrand
        \/ CreateParent
        \/ Grant
        \/ Revoke
        \/ \E p \in Actors : CreateChild(p)
        \/ SettleGrand
        \/ UnstickGrand
        \/ SettleParent
        \/ Unstick
        \/ SettleGrant
        \/ SettleRevoke
        \/ SettleChild

\* The whole behaviour: start, then any steps.
Spec == Init /\ [][Next]_vars

\* Promise 1: a child is made only by somebody a live record shows the right of.
INV_OnRecord == admitted

\* Promise 2: a child is refused only when something it rests on was refused
\* or taken back.
INV_NoLostChild == child = "refused" =>
    \/ parent = "refused"
    \/ by = "b" /\ (grant = "refused" \/ revoke # "none")
    \/ by = "g" /\ grand = "refused"

\* Promise 3: Vera holds no child of a parent it does not hold.
INV_ChildOfHeld == child = "held" => parent = "held"
=============================================================================
