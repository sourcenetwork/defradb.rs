---- MODULE FollowDeploymentStandby ----
\* The story, in plain words.
\*
\* A DefraDB node keeps its access rules on a Vera deployment that runs on
\* several devices of one account, one active at a time. This node's device
\* was active and confirmed two requests of its own on one document, A: a
\* grant, then a revocation. Then the device stopped without handing over,
\* and another device took the deployment over from a block below those two
\* requests. They are void: the deployment does not hold them, although this
\* node saw them confirmed. The deployment still lets A's reader in.
\*
\* The device starts again, as a backup of the device that took over. Its
\* own Vera node takes no submission. The node's check of the new term finds
\* the two requests missing and writes down, durably, where its replay of
\* them starts (the mark). It cannot send them: on a backup the check stops
\* there and the requests wait, owed. Meanwhile the node answers reads that
\* cannot see them (document B, which they do not touch) and refuses reads of
\* A: the deployment would still let A's reader in. The node sends nothing of
\* its own either, so nothing it signs later overtakes the waiting requests in
\* the worker's sequence.
\*
\* The device may become active again (a takeover). The check then sends each
\* waiting request again, exactly as signed, in order. It asks for a request's
\* receipt before sending it, so a request the deployment already holds is
\* not executed twice. A grant refused because its authority expired while it
\* waited is reported and not owed again (a missing grant only denies); any
\* other refused request is owed again. The node may restart at any point: it
\* forgets that the check waits, never the mark.
\*
\* What must never happen:
\*   * the node submits anything while its own node is a backup;
\*   * a waiting request is taken as settled without being held, owed again
\*     or reported (nothing is lost);
\*   * a request is executed twice;
\*   * a request the worker signs later executes before the waiting ones;
\*   * a read of A is answered while the revocation waits (access wider than
\*     the node intends);
\*   * an expired grant is owed again under a new authority.
\* What must happen: while the requests wait on a backup, a read of B is
\* served; once the device stays active, the term is checked.
\*
\* Code this models (defradb.rs):
\*   crates/engine/vera/src/vera_rs/follow/mod.rs         reconcile (Replay::Standby ends the check
\*       with Reconciled::Deferred), Follow::admit, Follow::admit_read, Follow::defer, Follow::update
\*   crates/engine/vera/src/vera_rs/follow/deferral.rs    Deferral::of, Deferral::covers
\*   crates/engine/vera/src/vera_rs/follow/chain.rs       ProviderChain::send_and_confirm (asks first,
\*       Start::Ask; a standby refusal ends it with Replay::Standby)
\*   crates/engine/vera/src/vera_rs/follow/journal.rs     Journal::begin_replay, Journal::replaying
\*   crates/engine/vera/src/vera_rs/follow/lost.rs        single_effect (an expired grant is unrestorable)
\*   crates/engine/vera/src/vera_rs/follow/lapse.rs       lapsed
\*   crates/engine/vera/src/vera_rs/provider/terms.rs     Follower::check_with
\*   crates/engine/vera/src/vera_rs/provider.rs           admitted_to_read, admitted_read
\*   crates/engine/vera/src/vera_rs/provider/submission.rs confirm_tx (admitted strictly)
\*   crates/engine/vera-embedded/src/submission.rs        client_error, not_relayed (ClientError::Standby)
\*
\* Correspondence table (model -> Rust):
\*   role                 whether this device's Vera node is a backup or the active device
\*   Relay                a host forwarder (SubmissionForwarder) delivers a backup's submissions
\*   chain                the deployment's executed requests, in order (a worker's sequence)
\*   mark                 Journal::replaying, durable
\*   deferred             Standing::deferred, in memory, lost on Restart
\*   handled              Journal::handled_term reached the certified term
\*   expired              the requests whose delegation or identity deadline passed (lapse.rs)
\*   owedAgain, reported  TakeoverReport::owed handed to the outbox, TakeoverReport::unrestorable
\*   SendNew, newSent     a request the worker signs after the voided ones (confirm_tx)
\*   ReadA, ReadB         admitted_read of the voided object (covered) and of another (not covered)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Relay,         \* TRUE: the host forwards a backup's submissions to the active device
    MaxSwitches,   \* how many times the device's role changes (keeps the model finite)
    MaxRestarts,   \* how many times the node restarts
    GuardSend,     \* TRUE: a backup's check sends nothing
    KeepMark,      \* TRUE: a check held back keeps the mark and the term unchecked
    AskFirst,      \* TRUE: a replay asks for the receipt before it sends
    OrderFirst,    \* TRUE: nothing new is sent while requests wait
    ScopeReads,    \* TRUE: a read of what the waiting requests change is refused
    ServeOthers,   \* TRUE: other reads are served while the requests wait
    DropExpired    \* TRUE: an expired grant is reported, not owed again

\* The two voided requests, in the worker's order: 1 grants on A, 2 revokes on A.
Grant == 1
Revoke == 2
Voided == {Grant, Revoke}

\* The request the worker signs after them.
New == 3

VARIABLES
    role,          \* "backup" or "active": what this device's own Vera node is
    switches,      \* how many role changes happened
    restarts,      \* how many restarts happened
    chain,         \* the deployment's executed or refused requests, in order
    mark,          \* TRUE while the journal marks a replay to run; durable
    deferred,      \* TRUE while the node knows the check waits for the active role; in memory
    handled,       \* TRUE once the term is checked
    expired,       \* the voided requests whose authority ran out
    owedAgain,     \* the refused requests handed to the outbox
    reported,      \* the refused requests reported and not owed again
    sentOnBackup,  \* TRUE once something was submitted while the node was a backup
    newSent,       \* TRUE once the worker's later request was sent
    wide,          \* TRUE once a read of A was answered while the revocation waited
    servedB        \* TRUE once a read of B was served while the requests waited

vars == <<role, switches, restarts, chain, mark, deferred, handled, expired, owedAgain,
          reported, sentOnBackup, newSent, wide, servedB>>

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

\* Whether a read of A may be answered: the term is checked, or the requests
\* wait and reads of what they change are not refused.
ReadAOpen == handled \/ (deferred /\ ~ScopeReads)

\* Whether a read of B may be answered: the term is checked, or the requests wait.
ReadBOpen == handled \/ (deferred /\ ServeOthers)

\* Every variable holds a value of the expected kind.
TypeOK ==
    /\ role \in {"backup", "active"}                                 \* a role
    /\ switches \in 0..MaxSwitches /\ restarts \in 0..MaxRestarts    \* counts
    /\ chain \in Seq(Voided \cup {New})                              \* requests
    /\ {mark, deferred, handled, sentOnBackup, newSent, wide, servedB} \subseteq BOOLEAN  \* flags
    /\ expired \subseteq Voided /\ owedAgain \subseteq Voided /\ reported \subseteq Voided  \* sets

\* At the start: a backup whose check of the new term marked both requests.
Init ==
    /\ role = "backup" /\ switches = 0 /\ restarts = 0  \* a backup, nothing happened yet
    /\ chain = <<>>                                      \* the deployment holds neither request
    /\ mark = TRUE /\ deferred = FALSE /\ handled = FALSE \* marked, not checked
    /\ expired = {} /\ owedAgain = {} /\ reported = {}   \* nothing expired, owed or reported
    /\ sentOnBackup = FALSE /\ newSent = FALSE           \* nothing sent
    /\ wide = FALSE /\ servedB = FALSE                   \* nothing read

\* The check finds the next waiting request and cannot send it: the node is a
\* backup and nothing relays it. It stops; with KeepMark it keeps the mark and
\* the term unchecked and knows the requests wait, without it the term is
\* taken as checked. Without GuardSend the backup sends it anyway.
Defer ==
    /\ mark /\ ~handled /\ ~deferred                      \* a replay is marked and not running
    /\ NextOwed # 0 /\ ~Reaches                           \* a request waits; nothing reaches the active device
    /\ IF GuardSend
       THEN /\ IF KeepMark
               THEN /\ deferred' = TRUE                   \* the requests wait, marked
                    /\ UNCHANGED <<mark, handled>>
               ELSE /\ handled' = TRUE /\ mark' = FALSE   \* taken as checked: the mark is gone
                    /\ deferred' = FALSE
            /\ UNCHANGED <<chain, sentOnBackup>>
       ELSE /\ chain' = Append(chain, NextOwed)           \* the backup submits it
            /\ sentOnBackup' = TRUE                       \* which must never happen
            /\ UNCHANGED <<mark, deferred, handled>>
    /\ UNCHANGED <<role, switches, restarts, expired, owedAgain, reported, newSent, wide, servedB>>

\* The check sends the next waiting request again, once it reaches the active
\* device. With AskFirst a request the deployment holds is answered by its
\* receipt and not sent; without, the last one is sent again whatever the
\* deployment holds. A refused request is owed again, or reported when it is
\* an expired grant (DropExpired).
Replay ==
    /\ mark /\ ~handled /\ Reaches                        \* a replay is marked; the active device is reached
    /\ LET r == IF AskFirst \/ NextOwed # 0 THEN NextOwed ELSE Revoke  \* the request sent
       IN /\ r # 0                                      \* there is one
          /\ chain' = Append(chain, r)                  \* the deployment executes or refuses it
          /\ IF r \in expired                           \* refused: its authority ran out
             THEN IF DropExpired /\ r = Grant
                  THEN /\ reported' = reported \cup {r} \* reported, not owed again
                       /\ UNCHANGED owedAgain
                  ELSE /\ owedAgain' = owedAgain \cup {r}  \* owed again
                       /\ UNCHANGED reported
             ELSE UNCHANGED <<owedAgain, reported>>     \* executed again
    /\ deferred' = FALSE                                  \* it no longer waits
    /\ UNCHANGED <<role, switches, restarts, mark, handled, expired, sentOnBackup, newSent, wide,
                   servedB>>

\* Every voided request is held: the term is checked and the mark cleared.
Finish ==
    /\ mark /\ ~handled /\ NextOwed = 0                   \* the deployment holds both
    /\ handled' = TRUE /\ mark' = FALSE /\ deferred' = FALSE  \* checked
    /\ UNCHANGED <<role, switches, restarts, chain, expired, owedAgain, reported, sentOnBackup,
                   newSent, wide, servedB>>

\* A request's authority runs out while it waits.
Expire ==
    /\ \E r \in Voided \ (Held \cup expired) : expired' = expired \cup {r}  \* one more expired
    /\ UNCHANGED <<role, switches, restarts, chain, mark, deferred, handled, owedAgain, reported,
                   sentOnBackup, newSent, wide, servedB>>

\* The device's role changes: a takeover makes it active, a switch away a backup.
Switch ==
    /\ switches < MaxSwitches                             \* the run still switches
    /\ role' = IF role = "backup" THEN "active" ELSE "backup"  \* the other role
    /\ switches' = switches + 1                           \* one more switch
    /\ UNCHANGED <<restarts, chain, mark, deferred, handled, expired, owedAgain, reported,
                   sentOnBackup, newSent, wide, servedB>>

\* The node restarts: it forgets that the check waits; the mark stays.
Restart ==
    /\ restarts < MaxRestarts                             \* the run still restarts
    /\ restarts' = restarts + 1                           \* one more restart
    /\ deferred' = FALSE                                  \* in memory: gone
    /\ UNCHANGED <<role, switches, chain, mark, handled, expired, owedAgain, reported,
                   sentOnBackup, newSent, wide, servedB>>

\* The worker sends a request it signed after the voided ones, when it may send
\* and its node takes it.
SendNew ==
    /\ ~newSent /\ Reaches                                \* not sent yet, and it reaches the active device
    /\ SendOpen \/ (~OrderFirst /\ deferred)              \* admitted (or, without OrderFirst, while they wait)
    /\ chain' = Append(chain, New)                        \* the deployment takes it
    /\ newSent' = TRUE                                    \* sent
    /\ UNCHANGED <<role, switches, restarts, mark, deferred, handled, expired, owedAgain, reported,
                   sentOnBackup, wide, servedB>>

\* A read of A is answered: while the revocation waits, from a state that still
\* lets A's reader in.
ReadA ==
    /\ ReadAOpen                                          \* admitted
    /\ wide' = (wide \/ (Revoke \notin Held /\ Revoke \notin owedAgain))  \* wider than intended?
    /\ UNCHANGED <<role, switches, restarts, chain, mark, deferred, handled, expired, owedAgain,
                   reported, sentOnBackup, newSent, servedB>>

\* A read of B is answered.
ReadB ==
    /\ ReadBOpen /\ ~servedB                              \* admitted, not served yet
    /\ servedB' = TRUE                                    \* served
    /\ UNCHANGED <<role, switches, restarts, chain, mark, deferred, handled, expired, owedAgain,
                   reported, sentOnBackup, newSent, wide>>

\* Nothing more happens for now: the device waits as a backup for a
\* switch, or everything is settled. The run stutters.
Rest == UNCHANGED vars

\* One of these happens at each step.
Next == Defer \/ Replay \/ Finish \/ Expire \/ Switch \/ Restart \/ SendNew \/ ReadA \/ ReadB
        \/ Rest

\* The node keeps checking, reading and sending.
Spec == Init /\ [][Next]_vars
        /\ WF_vars(Defer) /\ WF_vars(Replay) /\ WF_vars(Finish) /\ WF_vars(ReadB)

\* Nothing is submitted by a backup's own check.
INV_BackupNeverSubmits == ~sentOnBackup

\* A checked term leaves every voided request held, owed again or reported.
INV_NothingLost ==
    handled => \A r \in Voided : r \in Held \/ r \in owedAgain \/ r \in reported

\* No request is executed twice.
INV_AtMostOnce == \A r \in Voided \cup {New} : Count(r) <= 1

\* The worker's later request executes only after every voided one.
INV_InSequence == newSent => Voided \subseteq Held

\* No read of A is answered while the revocation waits.
INV_NoWideRead == ~wide

\* An expired grant is never owed again.
INV_ExpiredGrantNotOwed == ~(Grant \in owedAgain /\ Grant \in expired)

\* While the requests wait on a backup, a read of B is served.
LIVE_BackupServes == (deferred /\ role = "backup") ~> (servedB \/ ~deferred)

\* Once the device stays active, the term is checked.
LIVE_ActiveChecks == <>[](role = "active") => <>handled
====
