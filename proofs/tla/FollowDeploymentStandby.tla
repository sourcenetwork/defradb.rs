---- MODULE FollowDeploymentStandby ----
\* The story, in plain words.
\*
\* A DefraDB node keeps its access rules on a Vera deployment that runs on
\* several devices of one account, one active at a time. This node's device
\* was active and confirmed two requests of its own on one document, A, in
\* policy P: a grant, then a revocation. Then the device stopped without
\* handing over, and another device took the deployment over from a block
\* below those two requests. They are void: the deployment does not hold
\* them, although this node saw them confirmed. The deployment still lets A's
\* reader in.
\*
\* An earlier switch may also have left a revocation on document C, in
\* another policy Q, owed and not yet handed to the node's outbox (earlier),
\* and may have left the grant itself owed already, because it was refused
\* then before its deadline (the grant is "carried").
\*
\* The device starts again, as a backup of the device that took over. Its
\* own Vera node takes no submission. The node's check of the new term finds
\* the two requests missing and writes down, durably, where its replay of
\* them starts (the mark). It cannot send them: on a backup the check stops
\* there and the requests wait, owed. Meanwhile the node answers reads that
\* cannot see them or the earlier revocation (document B, in a third policy)
\* and refuses reads of policy P, and of policy Q while the earlier
\* revocation waits: a read of one document may follow relationships to
\* other documents of its policy, so the whole policy waits. The node sends
\* nothing of its own either, so nothing it signs later overtakes the
\* waiting requests in the worker's sequence. A hybrid replay also waits
\* when the certified branch has no binding for its signer, as when the
\* cut removed its enrollment. This applies even if the device is active
\* or a relay can reach the active device.
\*
\* The device may become active again (a takeover). The check then sends each
\* waiting request again, exactly as signed, in order, once the signer
\* has its certified binding. It asks for a request's
\* receipt before sending it, so a request the deployment already holds is
\* not executed twice. A grant refused because its authority expired while it
\* waited is reported and not owed again, and a carried copy is owed no more
\* (a missing grant only denies), unless its policy subtracts a relation
\* (restrictive: the grant is "blocked", and a missing one lets a reader in):
\* then it stays owed. Any other refused request is owed again. Once the term
\* is checked, what it left owed and the earlier revocation go to the outbox.
\* The node may restart at any point: it forgets that the check waits, never
\* the mark.
\*
\* What must never happen:
\*   * the node submits anything while its own node is a backup;
\*   * the node replays a request whose hybrid signer has no certified binding;
\*   * a waiting request is taken as settled without being held, owed again
\*     or reported (nothing is lost);
\*   * a request is executed twice;
\*   * a request the worker signs later executes before the waiting ones;
\*   * a read of policy P is answered while the revocation waits, or of policy
\*     Q while the earlier revocation is not handed to the outbox (access
\*     wider than the node intends);
\*   * an expired grant that only gives access is owed again under a new
\*     authority, or is both reported and still owed;
\*   * an expired grant that takes access away is dropped.
\* What must happen: while the requests wait on a backup, a read of B is
\* served, whether or not an earlier revocation waits too; once the device
\* stays active and the binding is present, the term is checked.
\*
\* Code this models (defradb.rs):
\*   crates/engine/vera/src/vera_rs/follow/mod.rs         reconcile (Replay::Standby ends the check
\*       with Reconciled::Deferred; restricting), Follow::admit, Follow::admit_read, Follow::defer,
\*       Follow::update
\*   crates/engine/vera/src/vera_rs/follow/deferral.rs    Deferral::of (the waiting requests and the
\*       journal's undelivered changes), Deferral::covers (by policy)
\*   crates/engine/vera/src/vera_rs/follow/chain.rs       ProviderChain::send_and_confirm (asks first,
\*       Start::Ask; a standby refusal or absent binding ends it with Replay::Standby;
\*       Replayed::time), require_replay_signing_key, subtracts
\*   crates/engine/vera/src/vera_rs/follow/journal.rs     Journal::begin_replay, Journal::replaying,
\*       Journal::undelivered
\*   crates/engine/vera/src/vera_rs/follow/lost.rs        single_effect (an expired grant is
\*       unrestorable and its carried copy is owed no more)
\*   crates/engine/vera/src/vera_rs/follow/lapse.rs       lapsed
\*   crates/engine/vera/src/vera_rs/provider/terms.rs     Follower::check_with
\*   crates/engine/vera/src/vera_rs/provider.rs           admitted_to_read, admitted_read
\*   crates/engine/vera/src/vera_rs/provider/submission.rs confirm_tx (admitted strictly)
\*   crates/engine/vera-embedded/src/submission.rs        client_error, not_relayed (ClientError::Standby)
\*   crates/engine/vera/src/vera_rs/client.rs             node_error (ClientError::Standby for a node
\*       reached over JSON-RPC that answers as a backup)
\*
\* Correspondence table (model -> Rust):
\*   role                 whether this device's Vera node is a backup or the active device
\*   Relay                a host forwarder (SubmissionForwarder) delivers a backup's submissions
\*   bound                replay signer has a certified command-key binding
\*   chain                the deployment's executed requests, in order (a worker's sequence)
\*   mark                 Journal::replaying, durable
\*   deferred             Standing::deferred, in memory, lost on Restart
\*   handled              Journal::handled_term reached the certified term
\*   earlier              Journal::undelivered holds an earlier term's revocation (on C, policy Q)
\*   expired              the requests whose delegation or identity deadline passed (lapse.rs)
\*   restrictive          Chain::subtracts for the grant's policy: a permission or create rule
\*                        subtracts, or the policy cannot be read
\*                        (follow/subtraction.rs record_subtracts)
\*   refusedExpired       the grant was refused when sent again after its authority ran out
\*   owedAgain, reported  TakeoverReport::owed handed to the outbox, TakeoverReport::unrestorable
\*   SendNew, newSent     a request the worker signs after the voided ones (confirm_tx)
\*   ReadA, ReadB, ReadC  admitted_read of policy P (covered), of a third policy (not covered) and
\*                        of policy Q (covered while the earlier revocation waits)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    GuardBinding,      \* TRUE: Replay requires the certified command-key binding.
    Relay,             \* TRUE: the host forwards a backup's submissions to the active device
    MaxSwitches,       \* how many times the device's role changes (keeps the model finite)
    MaxRestarts,       \* how many times the node restarts
    GuardSend,         \* TRUE: a backup's check sends nothing
    KeepMark,          \* TRUE: a check held back keeps the mark and the term unchecked
    AskFirst,          \* TRUE: a replay asks for the receipt before it sends
    OrderFirst,        \* TRUE: nothing new is sent while requests wait
    ScopeReads,        \* TRUE: a read of the policy the waiting requests change is refused
    ServeOthers,       \* TRUE: other reads are served while the requests wait
    DropExpired,       \* TRUE: an expired grant is reported, not owed again
    ScopeEarlier,      \* TRUE: an earlier term's undelivered change joins the refused scope
    ServeWithEarlier,  \* TRUE: an earlier term's undelivered change does not refuse every read
    KeepRestrictive,   \* TRUE: an expired grant in a policy that subtracts stays owed
    UncarryExpired     \* TRUE: a carried copy of a grant reported as expired is owed no more

\* The two voided requests, in the worker's order: 1 grants on A, 2 revokes on A.
Grant == 1
Revoke == 2
Voided == {Grant, Revoke}

\* The request the worker signs after them.
New == 3

VARIABLES
    role,            \* "backup" or "active": what this device's own Vera node is
    bound,           \* whether the signer has its command-key binding
    switches,        \* how many role changes happened
    restarts,        \* how many restarts happened
    chain,           \* the deployment's executed or refused requests, in order
    mark,            \* TRUE while the journal marks a replay to run; durable
    deferred,        \* TRUE while the node knows the check waits for the active role; in memory
    handled,         \* TRUE once the term is checked
    earlier,         \* TRUE while an earlier term's revocation on C is not handed to the outbox
    expired,         \* the voided requests whose authority ran out
    restrictive,     \* TRUE when the grant's policy subtracts, so the grant takes access away
    refusedExpired,  \* TRUE once the grant was refused after its authority ran out
    owedAgain,       \* the refused requests handed to the outbox
    reported,        \* the refused requests reported and not owed again
    sentOnBackup,    \* TRUE once something was submitted while the node was a backup
    newSent,         \* TRUE once the worker's later request was sent
    wide,            \* TRUE once a read was answered that a waiting revocation would change
    servedB          \* TRUE once a read of B was served while the requests waited

vars == <<role, bound, switches, restarts, chain, mark, deferred, handled, earlier, expired, restrictive,
          refusedExpired, owedAgain, reported, sentOnBackup, newSent, wide, servedB>>

\* The set of the elements of a sequence.
Range(s) == {s[i] : i \in DOMAIN s}

\* The requests the deployment holds.
Held == Range(chain)

\* How many times request r is on the chain.
Count(r) == Cardinality({i \in DOMAIN chain : chain[i] = r})

\* The first voided request the deployment does not hold, 0 when it holds both.
NextOwed == IF Grant \notin Held THEN Grant ELSE IF Revoke \notin Held THEN Revoke ELSE 0

\* Whether a submission reaches the active device: the node is active, or a relay carries it.
Reaches == role = "active" \/ Relay

\* Whether the node may send now: the term is checked.
SendOpen == handled /\ ~(deferred /\ OrderFirst)

\* Whether the waiting requests let other reads be served: they wait, other
\* reads are served, and an earlier undelivered change does not refuse them all.
DeferredServes == deferred /\ ServeOthers /\ (ServeWithEarlier \/ ~earlier)

\* Whether a read is admitted once the term is checked: nothing earlier is
\* still to be handed to the outbox.
CheckedServes == handled /\ ~earlier

\* Whether a read of policy P may be answered: checked, or the requests wait
\* and reads of what they change are not refused.
ReadAOpen == CheckedServes \/ (DeferredServes /\ ~ScopeReads)

\* Whether a read of B, in a third policy, may be answered.
ReadBOpen == CheckedServes \/ DeferredServes

\* Whether a read of policy Q may be answered: as B, unless the earlier
\* revocation waits and joins the refused scope.
ReadCOpen == CheckedServes \/ (DeferredServes /\ ~(earlier /\ ScopeEarlier))

\* Every variable holds a value of the expected kind.
TypeOK ==
    /\ role \in {"backup", "active"}                                 \* a role
    /\ switches \in 0..MaxSwitches /\ restarts \in 0..MaxRestarts    \* counts
    /\ chain \in Seq(Voided \cup {New})                              \* requests
    /\ {bound, mark, deferred, handled, earlier, restrictive, refusedExpired, sentOnBackup, newSent,
        wide, servedB} \subseteq BOOLEAN                             \* flags
    /\ expired \subseteq Voided /\ owedAgain \subseteq Voided /\ reported \subseteq Voided  \* sets

\* At the start: a backup whose check of the new term marked both requests;
\* an earlier revocation may wait, the grant may already be owed (carried),
\* and the grant's policy may subtract.
Init ==
    /\ role = "backup" /\ switches = 0 /\ restarts = 0  \* a backup, nothing happened yet
    /\ bound \in BOOLEAN                                \* the cut may have removed enrollment
    /\ chain = <<>>                                      \* the deployment holds neither request
    /\ mark = TRUE /\ deferred = FALSE /\ handled = FALSE \* marked, not checked
    /\ earlier \in BOOLEAN                               \* an earlier revocation waits, or not
    /\ restrictive \in BOOLEAN                           \* the grant's policy subtracts, or not
    /\ owedAgain \in {{}, {Grant}}                       \* the grant is carried owed, or not
    /\ expired = {} /\ reported = {}                     \* nothing expired or reported
    /\ refusedExpired = FALSE                            \* the grant was not refused yet
    /\ sentOnBackup = FALSE /\ newSent = FALSE           \* nothing sent
    /\ wide = FALSE /\ servedB = FALSE                   \* nothing read

\* The check finds the next waiting request and cannot send it: the node is a
\* backup and nothing relays it, or the signer has no command-key binding.
\* It stops; with KeepMark it keeps the mark and
\* the term unchecked and knows the requests wait, without it the term is
\* taken as checked. Without GuardSend the backup sends it anyway.
Defer ==
    /\ mark /\ ~handled /\ ~deferred                      \* a replay is marked and not running
    /\ NextOwed # 0 /\ (~Reaches \/ ~bound)              \* the replay cannot be sent
    /\ IF GuardSend
       THEN /\ IF KeepMark
               THEN /\ deferred' = TRUE                   \* the requests wait, marked
                    /\ UNCHANGED <<mark, handled>>
               ELSE /\ handled' = TRUE /\ mark' = FALSE   \* taken as checked: the mark is gone
                    /\ deferred' = FALSE
            /\ UNCHANGED <<chain, sentOnBackup>>
       ELSE /\ chain' = Append(chain, NextOwed)           \* the backup submits it
            /\ sentOnBackup' = (sentOnBackup \/ ~Reaches)
            /\ UNCHANGED <<mark, deferred, handled>>
    /\ UNCHANGED <<role, bound, switches, restarts, earlier, expired, restrictive, refusedExpired,
                   owedAgain, reported, newSent, wide, servedB>>

\* Whether a refused grant is dropped as expired: DropExpired is on, and the
\* grant takes no access away (or the model ignores that it does).
DropsGrant == DropExpired /\ ~(restrictive /\ KeepRestrictive)

\* The check sends the next waiting request again, once it reaches the active
\* device. With AskFirst a request the deployment holds is answered by its
\* receipt and not sent; without, the last one is sent again whatever the
\* deployment holds. A refused request is owed again, or reported when it is
\* an expired grant that takes no access away; then its carried copy is
\* owed no more (UncarryExpired).
Replay ==
    /\ mark /\ ~handled /\ Reaches /\ (bound \/ ~GuardBinding) \* only a bound signer may replay
    /\ LET r == IF AskFirst \/ NextOwed # 0 THEN NextOwed ELSE Revoke  \* the request sent
       IN /\ r # 0                                      \* there is one
          /\ chain' = Append(chain, r)                  \* the deployment executes or refuses it
          /\ refusedExpired' = (refusedExpired \/ (r = Grant /\ r \in expired))  \* refused late?
          /\ IF r \in expired                           \* refused: its authority ran out
             THEN IF r = Grant /\ DropsGrant
                  THEN /\ reported' = reported \cup {r} \* reported, not owed again
                       /\ owedAgain' = IF UncarryExpired THEN owedAgain \ {r} ELSE owedAgain
                  ELSE /\ owedAgain' = owedAgain \cup {r}  \* owed again
                       /\ UNCHANGED reported
             ELSE UNCHANGED <<owedAgain, reported>>     \* executed again
    /\ deferred' = FALSE                                  \* it no longer waits
    /\ UNCHANGED <<role, bound, switches, restarts, mark, handled, earlier, expired, restrictive,
                   sentOnBackup, newSent, wide, servedB>>

\* Every voided request is held: the term is checked and the mark cleared.
Finish ==
    /\ mark /\ ~handled /\ NextOwed = 0                   \* the deployment holds both
    /\ handled' = TRUE /\ mark' = FALSE /\ deferred' = FALSE  \* checked
    /\ UNCHANGED <<role, bound, switches, restarts, chain, earlier, expired, restrictive, refusedExpired,
                   owedAgain, reported, sentOnBackup, newSent, wide, servedB>>

\* Once the term is checked, the earlier revocation goes to the outbox with
\* what the term left owed.
Deliver ==
    /\ handled /\ earlier                                 \* checked, and the earlier change waits
    /\ earlier' = FALSE                                   \* the outbox holds it now
    /\ UNCHANGED <<role, bound, switches, restarts, chain, mark, deferred, handled, expired, restrictive,
                   refusedExpired, owedAgain, reported, sentOnBackup, newSent, wide, servedB>>

\* A request's authority runs out while it waits.
Expire ==
    /\ \E r \in Voided \ (Held \cup expired) : expired' = expired \cup {r}  \* one more expired
    /\ UNCHANGED <<role, bound, switches, restarts, chain, mark, deferred, handled, earlier, restrictive,
                   refusedExpired, owedAgain, reported, sentOnBackup, newSent, wide, servedB>>

\* The device's role changes: a takeover makes it active, a switch away a backup.
Switch ==
    /\ switches < MaxSwitches                             \* the run still switches
    /\ role' = IF role = "backup" THEN "active" ELSE "backup"  \* the other role
    /\ switches' = switches + 1                           \* one more switch
    /\ UNCHANGED <<bound, restarts, chain, mark, deferred, handled, earlier, expired, restrictive,
                   refusedExpired, owedAgain, reported, sentOnBackup, newSent, wide, servedB>>

\* A later certified state may hold the signer's binding.
Enroll ==
    /\ ~bound
    /\ bound' = TRUE
    /\ UNCHANGED <<role, switches, restarts, chain, mark, deferred, handled, earlier,
                   expired, restrictive, refusedExpired, owedAgain, reported, sentOnBackup,
                   newSent, wide, servedB>>

\* The node restarts: it forgets that the check waits; the mark stays.
Restart ==
    /\ restarts < MaxRestarts                             \* the run still restarts
    /\ restarts' = restarts + 1                           \* one more restart
    /\ deferred' = FALSE                                  \* in memory: gone
    /\ UNCHANGED <<role, bound, switches, chain, mark, handled, earlier, expired, restrictive,
                   refusedExpired, owedAgain, reported, sentOnBackup, newSent, wide, servedB>>

\* The worker sends a request it signed after the voided ones, when it may send
\* and its node takes it.
SendNew ==
    /\ ~newSent /\ Reaches                                \* not sent yet, and it reaches the active device
    /\ SendOpen \/ (~OrderFirst /\ deferred)              \* admitted (or, without OrderFirst, while they wait)
    /\ chain' = Append(chain, New)                        \* the deployment takes it
    /\ newSent' = TRUE                                    \* sent
    /\ UNCHANGED <<role, bound, switches, restarts, mark, deferred, handled, earlier, expired, restrictive,
                   refusedExpired, owedAgain, reported, sentOnBackup, wide, servedB>>

\* A read of policy P is answered: while the revocation waits, from a state
\* that still lets A's reader in.
ReadA ==
    /\ ReadAOpen                                          \* admitted
    /\ wide' = (wide \/ (Revoke \notin Held /\ Revoke \notin owedAgain))  \* wider than intended?
    /\ UNCHANGED <<role, bound, switches, restarts, chain, mark, deferred, handled, earlier, expired,
                   restrictive, refusedExpired, owedAgain, reported, sentOnBackup, newSent, servedB>>

\* A read of B, in a third policy, is answered.
ReadB ==
    /\ ReadBOpen /\ ~servedB                              \* admitted, not served yet
    /\ servedB' = TRUE                                    \* served
    /\ UNCHANGED <<role, bound, switches, restarts, chain, mark, deferred, handled, earlier, expired,
                   restrictive, refusedExpired, owedAgain, reported, sentOnBackup, newSent, wide>>

\* A read of policy Q is answered: while the earlier revocation is not handed
\* to the outbox, from a state that still lets C's reader in.
ReadC ==
    /\ ReadCOpen                                          \* admitted
    /\ wide' = (wide \/ earlier)                          \* wider than intended?
    /\ UNCHANGED <<role, bound, switches, restarts, chain, mark, deferred, handled, earlier, expired,
                   restrictive, refusedExpired, owedAgain, reported, sentOnBackup, newSent, servedB>>

\* Nothing more happens for now: the device waits as a backup for a
\* switch, or everything is settled. The run stutters.
Rest == UNCHANGED vars

\* One of these happens at each step.
Next == Defer \/ Replay \/ Finish \/ Deliver \/ Expire \/ Switch \/ Enroll \/ Restart \/ SendNew \/ ReadA
        \/ ReadB \/ ReadC \/ Rest

\* The node keeps checking, reading and sending.
Spec == Init /\ [][Next]_vars
        /\ WF_vars(Defer) /\ WF_vars(Replay) /\ WF_vars(Finish) /\ WF_vars(Deliver)
        /\ WF_vars(ReadB)

\* Nothing is submitted by a backup's own check.
INV_BackupNeverSubmits == ~sentOnBackup

\* No hybrid replay is sent before its signer has a binding.
INV_NoUnboundReplay == ~bound => chain = <<>>

\* A checked term leaves every voided request held, owed again or reported.
INV_NothingLost ==
    handled => \A r \in Voided : r \in Held \/ r \in owedAgain \/ r \in reported

\* No request is executed twice.
INV_AtMostOnce == \A r \in Voided \cup {New} : Count(r) <= 1

\* The worker's later request executes only after every voided one.
INV_InSequence == newSent => Voided \subseteq Held

\* No read is answered that a waiting revocation would change.
INV_NoWideRead == ~wide

\* A grant that only gives access, refused after its authority ran out, is
\* reported and not owed, not even as a copy an earlier term left owed.
INV_ExpiredGrantNotOwed ==
    (refusedExpired /\ ~restrictive) => (Grant \in reported /\ Grant \notin owedAgain)

\* A grant that takes access away stays owed although its authority ran out.
INV_RestrictiveGrantKept == (refusedExpired /\ restrictive) => Grant \in owedAgain

\* While the requests wait on a backup, a read of B is served.
LIVE_BackupServes == (deferred /\ role = "backup") ~> (servedB \/ ~deferred)

\* Once the device stays active with its binding, the term is checked.
LIVE_ActiveChecks == <>[](role = "active" /\ bound) => <>handled
====
