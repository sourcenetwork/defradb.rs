-------------------- MODULE TransactionalRelationship --------------------
\* A caller stages an authorized relationship grant in its own writable
\* transaction. A separate publisher can finish the marker and revoke the
\* grant before the first publisher commits. The commit must validate its
\* marker read and must never restore the revoked grant. The model abstracts
\* both the marker write and all relationship writes as one transaction.
\* It models query's transaction turn and ACP binding, and the HTTP edge.
\* HTTP operation traits return HttpError and delegate to private _message
\* helpers containing their original bodies. Routes unwrap only that legacy
\* relay before the existing status mapping. No transaction, authority, index
\* work, permission order or publication step moves.
\* The staging turn is DocumentRelationships::in_txn in
\* crates/database/db/src/access/dac/client/in_txn.rs.
EXTENDS Naturals

CONSTANT Bug                        \* Each RED config removes one guard.
VARIABLES pending, version, grant, staged, seen, authorized, revoked
vars == <<pending, version, grant, staged, seen, authorized, revoked>>

Init ==                             \* An unpublished request has no grant.
  /\ pending = TRUE                 \* Its publication marker is pending.
  /\ version = 0                    \* No other publisher has changed it.
  /\ grant = FALSE                  \* No relationship is visible.
  /\ staged = FALSE                 \* This publisher has done nothing.
  /\ seen = 0                       \* No marker version has been observed.
  /\ authorized = FALSE             \* The publisher has no decision about its authority yet.
  /\ revoked = FALSE                \* The completed grant was not revoked.

Stage(owner, writable, nac, dac, bound, fresh, backend) ==
  /\ pending /\ ~staged             \* This publisher sees a pending marker.
  /\ LET allowed ==                 \* Every authority and binding is required.
       (owner \/ Bug = "Owner") /\ (writable \/ Bug = "Readonly") /\
       (nac \/ Bug = "Nac") /\ (dac \/ Bug = "Dac") /\
       (bound \/ Bug = "Provider") /\ (fresh \/ Bug = "Expiry") /\
       (backend \/ Bug = "Backend")
     IN staged' = allowed           \* A denied request stages nothing.
  /\ authorized' = (owner /\ writable /\ nac /\ dac /\ bound /\ fresh /\ backend)
                                     \* Record what authority the publisher actually had.
  /\ seen' = version                \* Commit validates the observed version.
  /\ IF Bug = "Autocommit" /\ staged' THEN
       grant' = TRUE               \* The broken edge publishes too early.
     ELSE UNCHANGED grant
  /\ UNCHANGED <<pending, version, revoked>>

OtherPublisher ==                   \* Another publisher wins the race.
  /\ pending
  /\ pending' = FALSE               \* Its marker and grants commit together.
  /\ version' = 1
  /\ grant' = TRUE
  /\ UNCHANGED <<staged, seen, authorized, revoked>>

Revoke ==                           \* A later explicit revocation wins.
  /\ ~pending /\ grant
  /\ grant' = FALSE
  /\ revoked' = TRUE
  /\ UNCHANGED <<pending, version, staged, seen, authorized>>

Commit ==                           \* Commit is atomic with marker transition.
  /\ staged
  /\ IF seen = version \/ Bug = "Conflict" THEN
       /\ grant' = TRUE
       /\ pending' = FALSE
       /\ version' = 1
     ELSE /\ UNCHANGED <<grant, pending, version>>
  /\ staged' = FALSE
  /\ UNCHANGED <<seen, authorized, revoked>>

Discard ==                          \* Discard leaves committed state alone.
  /\ staged
  /\ staged' = FALSE
  /\ UNCHANGED <<pending, version, grant, seen, authorized, revoked>>

Next ==                             \* Explore every interleaving and caller.
  (\E owner, writable, nac, dac, bound, fresh, backend \in BOOLEAN : Stage(owner, writable, nac, dac, bound, fresh, backend))
  \/ OtherPublisher \/ Revoke \/ Commit \/ Discard
Spec == Init /\ [][Next]_vars

INV_Authority == staged => authorized         \* A staged change has the authority its publisher was given.
INV_Private == pending => ~grant              \* A transaction never autocommits.
INV_NoRevival == revoked => ~grant           \* A stale publisher never restores a revoke.
=============================================================================
