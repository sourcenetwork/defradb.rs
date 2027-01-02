---- MODULE BranchableCollectionJoin ----
\* The story, in plain words.
\*
\* A node is asked to add branchable collections that carry a policy. Each
\* collection is also an object on the document access provider, and that
\* object has an owner. The request comes in one of two modes. "register" is
\* the default: the caller means to own the object, so an object nobody holds
\* is registered to the caller, one the caller holds is left alone, and one
\* somebody else holds is refused. "join" is the opt-in: the caller names the
\* owner it expects (the pin), and the node adds the collection only when the
\* provider holds the object live under that owner, writing nothing on the
\* provider.
\*
\* One request goes through six steps: Prepare (node access is checked),
\* Observe (the provider is asked about each collection), Stage (each
\* collection is decided and the new ones are staged in the transaction),
\* Confirm (a remote provider is asked once more), Commit (the transaction
\* becomes durable) and Publish (other requests start to see the
\* collections). With Local ACP the provider is read inside the transaction
\* and the commit validates those reads. With a remote provider (Vera) the
\* answers are read at the network edge before the transaction and are
\* confirmed again at commit.
\*
\* Two actors read under a collection after the join. One is the expected
\* owner itself, which reads what it owns. The other is a reader the owner
\* shared with: it holds a grant on each object the owner holds live. The
\* grant is a relationship on the object, not on its owner. It goes when the
\* object is archived or its policy retired, and the owner can take it back
\* while it keeps the object. It stays when the object is given to somebody
\* else: a transfer replaces the owner and keeps every other relationship, so
\* the reader still reads and the previous owner no longer does.
\*
\* While the request runs, the world moves: an object is archived, its
\* policy is retired, its owner gives it to somebody else, an awaited
\* registration lands, the reader's grant is taken back, the caller's node
\* permission is revoked, or the policy is routed to another home whose
\* provider answers differently. A request
\* that fails can be tried again, and a statement of an explicit transaction
\* can be rolled back to its savepoint.
\*
\* What must never happen:
\*   1. the default mode accepts an object another identity owns -
\*      INV_NoForeignAdoption;
\*   2. a join registers an object - INV_JoinNeverRegisters;
\*   3. a collection is decided on an answer read for another request -
\*      INV_EvidenceMatchesTarget;
\*   4. a collection the node already holds is kept without the check -
\*      INV_KeptTargetsVerified;
\*   5. some collections of a request are added and others not -
\*      INV_AtomicBatch;
\*   6. with Local ACP, a commit stands on a decision that no longer holds
\*      when it commits - INV_LocalDecisionValidated;
\*   7. with a remote provider, a commit stands on an answer that was not
\*      confirmed - INV_RemoteObservationConfirmed;
\*   8. a rolled-back statement leaves a staged collection or an answer
\*      behind - INV_RollbackRestoresState;
\*   9. another request sees a collection before it is durable -
\*      INV_NoPrematurePublication;
\*  10. a read after the join is allowed by what the join saw, not by what
\*      the provider grants its actor now: the object was archived, the
\*      expected owner gave it away and still reads it, or the reader's
\*      grant was taken back - INV_AccessFollowsLiveAcp.
\* One more rule keeps the model's own bookkeeping honest: the reader holds
\* a grant only on an object that is live, whoever owns it -
\* INV_GrantNeedsLiveObject.
\*
\* What is allowed, on purpose: with a remote provider an object may be
\* archived, retired or given away after Confirm. The provider is another
\* system, so the node cannot hold it still until the local commit. The
\* collection then stays on the node, and rule 10 is what keeps it safe:
\* every later read is decided by what the provider grants at that time.
\*
\* The provider refusing to register an archived or awaited object is its
\* own rule and is not modelled: the default mode here only shows what it
\* accepts.
\*
\* The Rust code each part models:
\*   Decide        decide_register and decide_join in
\*                 crates/engine/acp/src/collection_registration.rs, on one
\*                 RegistrationObservation read through
\*                 DocumentACP::observe_registration in
\*                 crates/engine/acp/src/dac.rs. The default mode calls it
\*                 from collection_to_register_acp in
\*                 crates/database/db/src/collection/acp.rs, a join from
\*                 Join::verify_in in
\*                 crates/database/db/src/collection/ops/add/join.rs;
\*   Stage         OwedAcpRegistration in crates/database/db/src/txn/mod.rs,
\*                 which the default mode stages and a join never does,
\*                 Join::targets, which names every collection of a request,
\*                 and Sorted in
\*                 crates/database/db/src/collection/ops/add/existing.rs,
\*                 which tells the kept collections from the new ones;
\*   Observe       add_collections_prepared in
\*                 crates/database/db/src/collection/ops/add/if_missing.rs
\*                 and add_collection_statement in
\*                 crates/database/db/src/txn/registry/schemas.rs, which
\*                 read a remote provider through JoinEvidence::observe
\*                 between attempts, each answer under its
\*                 CollectionEvidenceKey in
\*                 crates/engine/query/src/txn/collection_evidence.rs; with
\*                 Local ACP, DocumentACP::bind_transaction;
\*   Confirm       outside a transaction the second read of
\*                 JoinEvidence::observe, which
\*                 JoinEvidence::take_confirmation hands to one attempt
\*                 only, so a Retry reads again; in a transaction,
\*                 ObservedOwners::confirm in
\*                 crates/engine/query/src/txn/observed_owners.rs, reached
\*                 through QueryRunner::commit_confirming in
\*                 crates/engine/query/src/runner/owner_confirmation.rs.
\*                 OwnedTxn::commit in
\*                 crates/database/db/src/txn/registry/owned.rs refuses a
\*                 transaction that holds answers nobody confirmed, so no
\*                 commit goes round this step;
\*   Retry         JoinRounds in
\*                 crates/database/db/src/collection/ops/add/join.rs: the
\*                 first reading and its confirmation are no retry, and
\*                 every round past them spends one.
\*
\* The guards, each with the bug its RED configuration plants:
\*   OwnerCompare        TRUE: the default mode accepts a live object only
\*                       when the caller owns it. FALSE: it accepts any live
\*                       object;
\*   JoinReadOnly        TRUE: a join refuses an unregistered object. FALSE:
\*                       it registers it to the caller;
\*   FullEvidenceKey     TRUE: an answer is used only when it was read at the
\*                       home the policy is routed to now. FALSE: an answer
\*                       is matched by its collection alone;
\*   VerifyKept          TRUE: a kept collection is checked like a new one.
\*                       FALSE: it is accepted unseen;
\*   AtomicBatch         TRUE: one refused collection fails the request.
\*                       FALSE: the accepted ones are still added;
\*   ValidatedLocalRead  TRUE: a Local ACP commit conflicts when an object it
\*                       read has changed. FALSE: it commits anyway;
\*   RemoteConfirm       TRUE: a remote answer is compared with a fresh one
\*                       before the commit. FALSE: it is not;
\*   CleanRollback       TRUE: a rollback drops what the statement staged
\*                       and read. FALSE: it keeps them;
\*   PublishAfterCommit  TRUE: collections are published after the commit.
\*                       FALSE: they may be published once staged;
\*   ServeFromLive       TRUE: a later read asks the provider whether its
\*                       actor is allowed now. FALSE: it trusts the answer
\*                       the join read, so the expected owner still reads
\*                       an object it gave away, the reader still reads
\*                       after its grant was taken back, and both still
\*                       read an archived object.

EXTENDS Naturals, FiniteSets

CONSTANTS
  Targets,             \* the collections one request declares
  Kept,                \* those the node already holds, identical (KeepSame)
  Modes,               \* the modes a run may pick: "register", "join"
  Remote,              \* TRUE: a remote provider (Vera); FALSE: Local ACP
  InitStates,          \* the states an object may start in
  MaxEnv,              \* how many times the world may move
  MaxRetries,          \* how many times a failed request is tried again
  OwnerCompare,        \* guard: the default mode compares the owner
  JoinReadOnly,        \* guard: a join never registers
  FullEvidenceKey,     \* guard: an answer is keyed by its home too
  VerifyKept,          \* guard: a kept collection is checked
  AtomicBatch,         \* guard: all collections or none
  ValidatedLocalRead,  \* guard: a Local ACP commit validates its reads
  RemoteConfirm,       \* guard: a remote answer is confirmed at commit
  CleanRollback,       \* guard: a rollback drops staged state
  PublishAfterCommit,  \* guard: nothing is published before the commit
  ServeFromLive        \* guard: a later read asks the provider

VARIABLES
  led,           \* led[t]: what the provider holds for collection t's object
  granted,       \* the objects the reader holds a grant on
  home,          \* the home the policy is routed to: "h1" or "h2"
  nac,           \* whether the caller may add collections on this node
  envLeft,       \* how many more times the world may move
  mode,          \* the request's mode
  pc,            \* the step the request is at
  obs,           \* obs[t]: the answer read for t, with the home it came from
  decision,      \* decision[t]: what was decided for t
  staged,        \* the new collections staged in the transaction
  stageHome,     \* the home the policy was routed to when they were staged
  durable,       \* the collections this request made durable
  published,     \* the collections other requests can see
  registered,    \* the objects this node registered on the provider
  dirty,         \* Local ACP: objects that changed after they were read
  retries,       \* how many more tries are left
  confirmValid,  \* whether the answers still held when they were confirmed
  commitValid,   \* whether the decisions still held when they committed
  leak           \* whether a read was allowed that the provider does not grant now

vars == <<led, granted, home, nac, envLeft, mode, pc, obs, decision, staged,
          stageHome, durable, published, registered, dirty, retries,
          confirmValid, commitValid, leak>>   \* every variable

Pin == "alice"                                \* the owner a join expects
Joiner == "joiner"                            \* the caller
Reader == "reader"                            \* the actor the expected owner shared with
Actors == {Pin, Reader}                       \* who reads under a collection after the join
Owners == {"alice", "mallory", "joiner"}      \* who can own an object
New == Targets \ Kept                         \* the collections to be added

Live(o) == [reg |-> "live", owner |-> o]      \* a live object owned by o
Bare(r) == [reg |-> r, owner |-> "none"]      \* an object with no owner: state r

\* Every state an object can be in on the provider.
LedgerStates ==
  {Live(o) : o \in Owners} \cup {Bare(r) : r \in {"public", "awaited", "closed"}}

NoObs == [reg |-> "none", owner |-> "none", home |-> "none"]  \* nothing read yet

\* What the provider answers for t now. The other home, h2, is another
\* deployment: there the object is live and mallory's.
Read(t) == IF home = "h2" THEN Live("mallory") ELSE led[t]

\* That answer, with the home it came from.
Fresh(t) == [reg |-> Read(t).reg, owner |-> Read(t).owner, home |-> home]

\* The objects the expected owner holds live: the ones it can share.
PinHeld == {t \in Targets : led[t] = Live(Pin)}

\* Whether the provider lets `actor` read under t now. Only the first home
\* holds these objects: the other home's object is mallory's, with no grant
\* for anybody here. The expected owner reads exactly what it owns live. The
\* reader reads a live object it holds a grant on, whoever owns the object.
LiveAllowed(t, actor) ==
  /\ home = "h1"                              \* the home that holds these objects
  /\ IF actor = Pin                           \* the expected owner:
     THEN led[t] = Live(Pin)                  \* it still owns the object, live
     ELSE led[t].reg = "live" /\ t \in granted  \* the reader: live, and granted

\* The decision for one collection from the answer e read for it.
Decide(t, e) ==
  IF mode = "join" THEN                                        \* a join:
    IF t \in Kept /\ ~VerifyKept THEN "accept"                 \* MUTATION verify_kept: unseen
    ELSE IF e.reg = "live" /\ e.owner = Pin THEN "accept"      \* live under the pin: joined
    ELSE IF e.reg = "public" /\ ~JoinReadOnly THEN "register"  \* MUTATION join_read_only
    ELSE IF e.reg = "awaited" THEN "retry"                     \* not certified yet
    ELSE "reject"                                              \* the uniform refusal
  ELSE                                                         \* the default mode:
    IF t \in Kept THEN "accept"                                \* kept as it is
    ELSE IF e.reg = "live" THEN                                \* somebody holds it
      IF e.owner = Joiner \/ ~OwnerCompare THEN "accept"       \* MUTATION owner_compare
      ELSE "reject"                                            \* somebody else: refused
    ELSE "register"                                            \* nobody: the caller registers

Ok == {"accept", "register"}                  \* the decisions that let a request go on

\* The steps during which the transaction is open.
InTxn == {"observed", "staged", "confirmed"}

\* The steps at which the request's collections are decided and staged.
Decided == {"staged", "confirmed", "committed", "published"}

Init ==                                       \* at the start:
  /\ led \in [Targets -> InitStates]          \* each object is in some state
  /\ granted = PinHeld                        \* the expected owner shares what it owns
  /\ home = "h1"                              \* the policy is routed to the first home
  /\ nac = TRUE                               \* the caller may add collections
  /\ envLeft = MaxEnv                         \* the world may still move
  /\ mode \in Modes                           \* the request picks its mode
  /\ pc = "idle"                              \* nothing has started
  /\ obs = [t \in Targets |-> NoObs]          \* nothing is read
  /\ decision = [t \in Targets |-> "none"]    \* nothing is decided
  /\ staged = {}                              \* nothing is staged
  /\ stageHome = "none"                       \* nothing was staged anywhere
  /\ durable = {}                             \* nothing is durable
  /\ published = {}                           \* nothing is visible
  /\ registered = {}                          \* nothing was registered
  /\ dirty = {}                               \* nothing changed under a read
  /\ retries = MaxRetries                     \* every retry is left
  /\ confirmValid = FALSE                     \* nothing is confirmed
  /\ commitValid = FALSE                      \* nothing is committed
  /\ leak = FALSE                             \* no read went wrong

\* ---- the world ----

\* The objects among `changed` that the open Local ACP transaction has read.
\* A commit must conflict on them.
Touched(changed) ==
  IF ~Remote /\ pc \in InTxn THEN dirty \cup changed ELSE dirty

\* What every step of the world leaves alone.
WorldKeeps ==
  UNCHANGED <<mode, pc, obs, decision, staged, stageHome, durable, published,
              registered, retries, confirmValid, commitValid, leak>>

\* The owner archives t's object.
Archive(t) ==
  /\ envLeft > 0                              \* the world may still move
  /\ led[t].reg = "live"                      \* the object is live
  /\ led' = [led EXCEPT ![t] = Bare("closed")]  \* now it is closed
  /\ granted' = granted \ {t}                 \* and nobody is granted on it
  /\ dirty' = Touched({t})                    \* a transaction that read it must conflict
  /\ envLeft' = envLeft - 1                   \* one move spent
  /\ UNCHANGED <<home, nac>>                  \* nothing else moves
  /\ WorldKeeps                               \* the request is not touched

\* The policy is retired: every live object under it closes.
Retire ==
  /\ envLeft > 0                              \* the world may still move
  /\ \E t \in Targets : led[t].reg = "live"   \* something is live
  /\ led' = [t \in Targets |->                \* each live object closes
               IF led[t].reg = "live" THEN Bare("closed") ELSE led[t]]
  /\ granted' = granted \ {t \in Targets : led[t].reg = "live"}  \* their grants go with them
  /\ dirty' = Touched({t \in Targets : led[t].reg = "live"})  \* all of them changed
  /\ envLeft' = envLeft - 1                   \* one move spent
  /\ UNCHANGED <<home, nac>>                  \* nothing else moves
  /\ WorldKeeps                               \* the request is not touched

\* The expected owner gives t's object to somebody else. The object stays
\* live, and every relationship on it but the owner's stays: the reader keeps
\* its grant, and the expected owner reads the object no longer
\* (transfer_owner in crates/engine/acp/src/zanzibar/acp/transfer.rs).
Transfer(t) ==
  /\ envLeft > 0                              \* the world may still move
  /\ led[t] = Live(Pin)                       \* the pin owns it
  /\ led' = [led EXCEPT ![t] = Live("mallory")]  \* now mallory does
  /\ dirty' = Touched({t})                    \* a transaction that read it must conflict
  /\ envLeft' = envLeft - 1                   \* one move spent
  /\ UNCHANGED <<granted, home, nac>>         \* the reader's grant stays; nothing else moves
  /\ WorldKeeps                               \* the request is not touched

\* The awaited registration of t's object lands: the pin owns it.
Certify(t) ==
  /\ envLeft > 0                              \* the world may still move
  /\ led[t].reg = "awaited"                   \* it was on its way
  /\ led' = [led EXCEPT ![t] = Live(Pin)]     \* now it is live
  /\ granted' = granted \cup {t}              \* and its owner shares it with the reader
  /\ dirty' = Touched({t})                    \* a transaction that read it must conflict
  /\ envLeft' = envLeft - 1                   \* one move spent
  /\ UNCHANGED <<home, nac>>                  \* nothing else moves
  /\ WorldKeeps                               \* the request is not touched

\* The expected owner takes the reader's grant on t back and keeps the
\* object. A join reads the object's state and owner, never a grant, so no
\* open transaction has read what changes here.
GrantRevoke(t) ==
  /\ envLeft > 0                              \* the world may still move
  /\ t \in granted                            \* the reader was granted on it
  /\ granted' = granted \ {t}                 \* now it is not
  /\ envLeft' = envLeft - 1                   \* one move spent
  /\ UNCHANGED <<led, home, nac, dirty>>      \* the object itself is as it was
  /\ WorldKeeps                               \* the request is not touched

\* The caller loses its permission to add collections on this node.
NacRevoke ==
  /\ envLeft > 0                              \* the world may still move
  /\ nac                                      \* it still held the permission
  /\ nac' = FALSE                             \* now it does not
  /\ envLeft' = envLeft - 1                   \* one move spent
  /\ UNCHANGED <<led, granted, home, dirty>>  \* the provider is not touched
  /\ WorldKeeps                               \* the request is not touched

\* The policy is routed to another home. Only a remote provider has homes.
RouteChange ==
  /\ Remote                                   \* a remote provider
  /\ envLeft > 0                              \* the world may still move
  /\ home = "h1"                              \* it was on the first home
  /\ home' = "h2"                             \* now it is on the other
  /\ envLeft' = envLeft - 1                   \* one move spent
  /\ UNCHANGED <<led, granted, nac, dirty>>   \* neither provider is touched
  /\ WorldKeeps                               \* the request is not touched

\* ---- the request ----

\* What every step of the request leaves alone.
RequestKeeps == UNCHANGED <<home, nac, envLeft, mode, leak>>

\* What every step of the request but a registering commit leaves alone on
\* the provider.
ProviderKeeps == UNCHANGED <<led, granted>>

\* Prepare: the request starts, and node access is checked first.
Prepare ==
  /\ pc = "idle"                              \* nothing has started
  /\ pc' = IF nac THEN "prepared" ELSE "failed"  \* no permission: refused at once
  /\ UNCHANGED <<obs, decision, staged, stageHome, durable, published,
                 registered, dirty, retries, confirmValid, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* Observe: the provider is asked about every collection, kept ones too.
Observe ==
  /\ pc = "prepared"                          \* the request has started
  /\ obs' = [t \in Targets |-> Fresh(t)]      \* each answer, with its home
  /\ dirty' = {}                              \* nothing has changed under these reads
  /\ pc' = "observed"                         \* the answers are at hand
  /\ UNCHANGED <<decision, staged, stageHome, durable, published,
                 registered, retries, confirmValid, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* Whether every answer at hand was read for the request as it is now.
KeysMatch == \A t \in Targets : obs[t].home = home

\* An answer read at another home is not used: the provider is asked again.
Reobserve ==
  /\ pc = "observed"                          \* the answers are at hand
  /\ FullEvidenceKey                          \* MUTATION full_evidence_key: never asked again
  /\ ~KeysMatch                               \* one was read at another home
  /\ obs' = [t \in Targets |-> NoObs]         \* the answers are dropped
  /\ pc' = "prepared"                         \* and read again
  /\ UNCHANGED <<decision, staged, stageHome, durable, published,
                 registered, dirty, retries, confirmValid, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* Stage: every collection is decided; the new ones are staged if all pass.
Stage ==
  /\ pc = "observed"                          \* the answers are at hand
  /\ FullEvidenceKey => KeysMatch             \* MUTATION full_evidence_key: any answer for t
  /\ LET d == [t \in Targets |-> Decide(t, obs[t])]  \* each collection's decision
         allOk == \A t \in Targets : d[t] \in Ok     \* whether every one passes
         part == {t \in New : d[t] \in Ok}           \* the new ones that pass
     IN /\ decision' = d                             \* the decisions are kept
        /\ stageHome' = home                         \* and the home they were made for
        /\ IF allOk THEN                             \* every collection passes:
             /\ staged' = New                        \* the new ones are staged
             /\ pc' = "staged"                       \* and the request goes on
           ELSE IF ~AtomicBatch /\ part # {} THEN    \* MUTATION atomic_batch:
             /\ staged' = part                       \* the ones that pass are staged
             /\ pc' = "staged"                       \* and the request goes on
           ELSE                                      \* one refusal:
             /\ staged' = {}                         \* nothing is staged
             /\ pc' = "failed"                       \* and the request fails
  /\ UNCHANGED <<obs, durable, published, registered, dirty, retries,
                 confirmValid, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* Whether every answer at hand is what the provider answers now.
StillHolds == \A t \in Targets : Fresh(t) = obs[t]

\* Confirm: a remote provider is asked once more, just before the commit.
Confirm ==
  /\ pc = "staged"                            \* the collections are staged
  /\ IF Remote /\ RemoteConfirm /\ ~StillHolds THEN  \* an answer changed:
       /\ pc' = "failed"                      \* the request fails
       /\ staged' = {}                        \* and nothing stays staged
       /\ UNCHANGED confirmValid              \* nothing was confirmed
     ELSE                                     \* MUTATION remote_confirm: not compared
       /\ pc' = "confirmed"                   \* the request goes on
       /\ confirmValid' = StillHolds          \* whether the answers did hold
       /\ UNCHANGED staged                    \* the collections stay staged
  /\ UNCHANGED <<obs, decision, stageHome, durable, published, registered,
                 dirty, retries, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* The objects the decisions register to the caller.
ToRegister == {t \in Targets : decision[t] = "register"}

\* Commit: the transaction becomes durable, or it is refused.
Commit ==
  /\ pc = "confirmed"                         \* the request is confirmed
  /\ IF ~nac THEN                             \* the permission was revoked:
       /\ pc' = "failed"                      \* the commit is refused
       /\ staged' = {}                        \* and nothing stays staged
       /\ UNCHANGED <<led, granted, durable, registered, commitValid>>
     ELSE IF ~Remote /\ ValidatedLocalRead /\ dirty # {} THEN  \* a read changed:
       /\ pc' = "aborted"                     \* a conflict: the attempt ends
       /\ staged' = {}                        \* and nothing stays staged
       /\ UNCHANGED <<led, granted, durable, registered, commitValid>>
     ELSE                                     \* MUTATION validated_local_read: commits anyway
       /\ pc' = "committed"                   \* the transaction is durable
       /\ durable' = staged                   \* its collections are durable
       /\ commitValid' = \A t \in Targets : Decide(t, Fresh(t)) = decision[t]  \* still so?
       /\ registered' = registered \cup ToRegister  \* the objects it registered
       /\ led' = [t \in Targets |->           \* each registered object is the caller's
                    IF t \in ToRegister THEN Live(Joiner) ELSE led[t]]
       /\ granted' = granted \ ToRegister     \* the caller's new objects grant the reader nothing
       /\ UNCHANGED staged                    \* what was staged is what committed
  /\ UNCHANGED <<obs, decision, stageHome, published, dirty, retries, confirmValid>>
  /\ RequestKeeps                             \* the world is not touched

\* Publish: other requests start to see the collections.
Publish ==
  /\ published = {}                           \* nothing is visible yet
  /\ staged # {}                              \* there is something to show
  /\ \/ pc = "committed"                      \* after the commit
     \/ ~PublishAfterCommit /\ pc \in {"staged", "confirmed"}  \* MUTATION publish_after_commit
  /\ published' = staged                      \* they are visible
  /\ pc' = IF pc = "committed" THEN "published" ELSE pc  \* the request is done, or goes on
  /\ UNCHANGED <<obs, decision, staged, stageHome, durable, registered,
                 dirty, retries, confirmValid, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* Rollback: the statement of an explicit transaction is rolled back to its
\* savepoint, because it failed or was cancelled.
Rollback ==
  /\ pc \in {"staged", "confirmed"}           \* the statement had staged its collections
  /\ pc' = "rolledback"                       \* it is undone
  /\ IF CleanRollback THEN                    \* the fix:
       /\ staged' = {}                        \* nothing stays staged
       /\ obs' = [t \in Targets |-> NoObs]    \* and no answer stays
     ELSE                                     \* MUTATION clean_rollback:
       UNCHANGED <<staged, obs>>              \* both stay behind
  /\ UNCHANGED <<decision, stageHome, durable, published, registered,
                 dirty, retries, confirmValid, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* The explicit transaction then commits its other statements.
CommitRest ==
  /\ pc = "rolledback"                        \* the join's statement was undone
  /\ pc' = "done"                             \* the transaction commits
  /\ durable' = staged                        \* whatever is still staged becomes durable
  /\ UNCHANGED <<obs, decision, staged, stageHome, published, registered,
                 dirty, retries, confirmValid, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* Retry: a failed or conflicted request is tried again from the start.
Retry ==
  /\ pc \in {"failed", "aborted"}             \* the request did not go through
  /\ retries > 0                              \* a try is left
  /\ retries' = retries - 1                   \* one try spent
  /\ pc' = "idle"                             \* start over
  /\ obs' = [t \in Targets |-> NoObs]         \* nothing is read
  /\ decision' = [t \in Targets |-> "none"]   \* nothing is decided
  /\ staged' = {}                             \* nothing is staged
  /\ dirty' = {}                              \* nothing changed under a read
  /\ confirmValid' = FALSE                    \* nothing is confirmed
  /\ UNCHANGED <<stageHome, durable, published, registered, commitValid>>
  /\ ProviderKeeps                            \* the provider is not touched
  /\ RequestKeeps                             \* the world is not touched

\* A later request reads under collection t, as the expected owner or as
\* the reader it shared with. The join saw the object live; whether the actor
\* may read now is the provider's answer now. An archive since refuses both
\* actors, a transfer refuses the expected owner, and a revoked grant refuses
\* the reader.
ServeRead(t, actor) ==
  /\ pc = "published"                         \* the collections are in use
  /\ t \in Targets                            \* one of them
  /\ actor \in Actors                         \* read by one of the two actors
  /\ LET allowed == IF ServeFromLive          \* who decides the read:
                    THEN LiveAllowed(t, actor)  \* the provider, now
                    ELSE obs[t].reg = "live"  \* MUTATION serve_from_live: the join's answer
     IN leak' = (leak \/ (allowed /\ ~LiveAllowed(t, actor)))  \* allowed, and refused now?
  /\ UNCHANGED <<led, granted, home, nac, envLeft, mode, pc, obs, decision,
                 staged, stageHome, durable, published, registered, dirty,
                 retries, confirmValid, commitValid>>

Next ==                                       \* any of these, in any order:
  \/ \E t \in Targets : Archive(t)            \* an object is archived
  \/ Retire                                   \* the policy is retired
  \/ \E t \in Targets : Transfer(t)           \* an object is given away
  \/ \E t \in Targets : Certify(t)            \* a registration lands
  \/ \E t \in Targets : GrantRevoke(t)        \* the reader's grant is taken back
  \/ NacRevoke                                \* the node permission is revoked
  \/ RouteChange                              \* the policy moves to another home
  \/ Prepare                                  \* the request starts
  \/ Observe                                  \* the provider is asked
  \/ Reobserve                                \* and asked again
  \/ Stage                                    \* the collections are decided
  \/ Confirm                                  \* the answers are confirmed
  \/ Commit                                   \* the transaction commits
  \/ Publish                                  \* the collections are shown
  \/ Rollback                                 \* the statement is undone
  \/ CommitRest                               \* the transaction commits without it
  \/ Retry                                    \* the request is tried again
  \/ \E t \in Targets, a \in Actors : ServeRead(t, a)  \* a later read is decided

Spec == Init /\ [][Next]_vars                 \* every behaviour

\* An answer: nothing yet, or a provider state with the home it came from.
Answers ==
  {NoObs} \cup                                \* either nothing was read yet,
  [reg : {"live", "public", "awaited", "closed"},  \* or the object's state,
   owner : Owners \cup {"none"},               \* who owns it, or nobody the provider names,
   home : {"h1", "h2"}]                        \* and the home that gave the answer

\* Every variable only ever holds a value of its own kind. It promises nothing
\* about the protocol: it catches a step that writes nonsense into a variable.
TypeOK ==                                     \* every variable holds what it should
  /\ led \in [Targets -> LedgerStates]        \* each object has one provider state
  /\ granted \subseteq Targets                \* the objects the reader is granted on
  /\ home \in {"h1", "h2"}                    \* the policy is decided at one of two homes
  /\ nac \in BOOLEAN                          \* the caller may add collections, or may not
  /\ envLeft \in 0..MaxEnv                    \* how many outside changes are still allowed
  /\ mode \in {"register", "join"}            \* the request registers, or it joins
  /\ pc \in {"idle", "prepared", "observed",  \* where the request is: not begun, parsed, read,
             "staged", "confirmed", "committed",  \* written, read again, durable,
             "published", "failed", "aborted",    \* visible, refused, lost its commit,
             "rolledback", "done"}                \* undone by its caller, or finished
  /\ obs \in [Targets -> Answers]             \* the answer held for each object, if any
  /\ decision \in [Targets ->                 \* what was decided for each object:
       {"none", "accept", "register",          \* nothing yet, use it, register it,
        "retry", "reject"}]                    \* ask again later, or refuse
  /\ staged \subseteq Targets                 \* the collections written in the transaction
  /\ stageHome \in {"none", "h1", "h2"}       \* the home the staged answers came from, if any
  /\ durable \subseteq Targets                \* the collections a commit made permanent
  /\ published \subseteq Targets              \* the collections other requests can see
  /\ registered \subseteq Targets             \* the objects this request registered
  /\ dirty \subseteq Targets                  \* what a rolled-back statement left behind
  /\ retries \in 0..MaxRetries                \* how many times the request ran again
  /\ confirmValid \in BOOLEAN                 \* whether the answers were read again unchanged
  /\ commitValid \in BOOLEAN                  \* whether the commit stood on decisions that held
  /\ leak \in BOOLEAN                         \* whether a read went through that the provider refuses

\* The default mode uses an existing object only when the caller owns it.
INV_NoForeignAdoption ==
  (mode = "register" /\ pc \in Decided) =>
    \A t \in New : decision[t] = "accept" => obs[t].owner = Joiner

\* A join registers nothing on the provider.
INV_JoinNeverRegisters ==
  mode = "join" => (registered = {} /\ ToRegister = {})

\* Every collection is decided on an answer read at the home it is decided for.
INV_EvidenceMatchesTarget ==
  pc \in Decided => \A t \in Targets : obs[t].home = stageHome

\* A join keeps a collection the node holds only when its object is live
\* under the expected owner.
INV_KeptTargetsVerified ==
  (mode = "join" /\ pc \in Decided) =>
    \A t \in Kept : obs[t].reg = "live" /\ obs[t].owner = Pin

\* A request makes all of its new collections durable, each collection of it
\* having passed, or none.
INV_AtomicBatch ==
  durable # {} => (durable = New /\ \A t \in Targets : decision[t] \in Ok)

\* With Local ACP, every decision of a committed request still held when it
\* committed.
INV_LocalDecisionValidated ==
  (~Remote /\ pc \in {"committed", "published"}) => commitValid

\* With a remote provider, every answer of a committed request was what the
\* provider still answered when it was confirmed.
INV_RemoteObservationConfirmed ==
  (Remote /\ pc \in {"committed", "published"}) => confirmValid

\* A rolled-back statement leaves nothing staged, no answer, and nothing durable.
INV_RollbackRestoresState ==
  pc \in {"rolledback", "done"} =>
    (staged = {} /\ durable = {} /\ \A t \in Targets : obs[t] = NoObs)

\* Other requests see only collections that are durable.
INV_NoPrematurePublication == published \subseteq durable

\* The reader holds a grant only on a live object: a grant never outlives an
\* archive of its object, and it does outlive a transfer, which keeps the
\* object live.
INV_GrantNeedsLiveObject == granted \subseteq {t \in Targets : led[t].reg = "live"}

\* No read is allowed that the provider refuses its actor now: not on an
\* archived object, not by the expected owner on an object it gave away, and
\* not by the reader after its grant was taken back.
INV_AccessFollowsLiveAcp == ~leak
====
