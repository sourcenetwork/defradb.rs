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
\* Remote turns model DbAcpOps::relationship_in_txn in
\* crates/entry-points/defra-node/src/acp_ops/transactional.rs.
EXTENDS Naturals

CONSTANT Bug                        \* Each RED config removes one guard.
VARIABLES pending, version, grant, staged, seen, authorized, revoked, remote
vars == <<pending, version, grant, staged, seen, authorized, revoked, remote>>

Init ==                             \* An unpublished request has no grant.
  /\ remote = [turn |-> FALSE, answer |-> "none", looking |-> FALSE,
                 owed |-> FALSE, open |-> TRUE, earlierWrite |-> TRUE]
                                     \* The open transaction already has an unrelated write.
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
  /\ UNCHANGED <<pending, version, revoked, remote>>

OtherPublisher ==                   \* Another publisher wins the race.
  /\ pending
  /\ pending' = FALSE               \* Its marker and grants commit together.
  /\ version' = 1
  /\ grant' = TRUE
  /\ UNCHANGED <<staged, seen, authorized, revoked, remote>>

Revoke ==                           \* A later explicit revocation wins.
  /\ ~pending /\ grant
  /\ grant' = FALSE
  /\ revoked' = TRUE
  /\ UNCHANGED <<pending, version, staged, seen, authorized, remote>>

Commit ==                           \* Commit is atomic with marker transition.
  /\ staged
  /\ IF seen = version \/ Bug = "Conflict" THEN
       /\ grant' = TRUE
       /\ pending' = FALSE
       /\ version' = 1
     ELSE /\ UNCHANGED <<grant, pending, version>>
  /\ staged' = FALSE
  /\ UNCHANGED <<seen, authorized, revoked, remote>>

Discard ==                          \* Discard leaves committed state alone.
  /\ staged
  /\ staged' = FALSE
  /\ UNCHANGED <<pending, version, grant, seen, authorized, revoked, remote>>

RemoteBegin ==                       \* Read local policy and owed registration in the first turn.
  /\ remote.open /\ ~remote.turn /\ ~remote.looking /\ remote.answer = "none" \* This request has not started.
  /\ remote' = [remote EXCEPT !.turn = TRUE] \* The caller holds the turn.
  /\ UNCHANGED <<pending, version, grant, staged, seen, authorized, revoked>> \* The local publisher is unaffected.

RemoteLookup ==                      \* Release the first turn before waiting for the provider.
  /\ remote.turn /\ ~remote.looking \* Discovery has the turn and needs a lookup.
  /\ remote' = [remote EXCEPT !.turn = (Bug = "LookupInTurn"), !.looking = TRUE] \* A broken start keeps the turn.
  /\ UNCHANGED <<pending, version, grant, staged, seen, authorized, revoked>> \* The local publisher is unaffected.

RemoteAnswer(answer) ==              \* Record a provider answer without touching earlier writes.
  /\ remote.looking \* Only an in-flight lookup can finish.
  /\ remote' = [remote EXCEPT !.looking = FALSE, !.turn = FALSE, !.answer = answer, \* The wait ends with this answer.
                 !.open = ~(answer = "unavailable" /\ Bug = "DiscardOnFailure"), \* A broken failure closes the transaction.
                 !.earlierWrite = ~(answer = "unavailable" /\ Bug = "DiscardOnFailure")] \* Closing it loses the earlier write.
  /\ UNCHANGED <<pending, version, grant, staged, seen, authorized, revoked>> \* The local publisher is unaffected.

RemoteStage ==                       \* The next turn can stage only with an affirmative answer.
  /\ remote.open /\ ~remote.looking /\ ~remote.owed \* Staging takes a new, open turn.
  /\ \/ remote.answer = "allowed" \* The provider confirmed the actor's authority.
     \/ (remote.answer = "refused" /\ Bug = "StageRefused") \* A broken turn accepts a refusal.
     \/ (remote.answer = "unavailable" /\ Bug = "StageUnavailable") \* A broken turn stages a grant without an answer.
  /\ remote' = [remote EXCEPT !.owed = TRUE] \* The transaction holds an owed write.
  /\ UNCHANGED <<pending, version, grant, staged, seen, authorized, revoked>> \* The local publisher is unaffected.

Next ==                             \* Explore every interleaving and caller.
  (\E owner, writable, nac, dac, bound, fresh, backend \in BOOLEAN : Stage(owner, writable, nac, dac, bound, fresh, backend))
  \/ OtherPublisher \/ Revoke \/ Commit \/ Discard
  \/ RemoteBegin \/ RemoteLookup \/ RemoteStage
  \/ \E answer \in {"allowed", "refused", "unavailable"} : RemoteAnswer(answer) \* A timeout is unavailable too.
Spec == Init /\ [][Next]_vars

INV_Authority == (staged => authorized) /\ (remote.owed => remote.answer = "allowed")
                                     \* A staged change has authority from its local or remote decision.
INV_Private == pending => ~grant              \* A transaction never autocommits.
INV_NoRevival == revoked => ~grant           \* A stale publisher never restores a revoke.
INV_LookupBetweenTurns == remote.looking => ~remote.turn \* A lookup never holds a statement turn.
INV_FailurePreservesTxn == remote.answer = "unavailable" =>
  remote.open /\ remote.earlierWrite \* A failed statement preserves the caller's earlier work.
=============================================================================
