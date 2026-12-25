---- MODULE P2pRpcSigning ----
\* The story. A node never signs a remote caller's write with its own key, so a
\* peer that wants a signed write signs it itself. The peer sends the write; the
\* target builds the blocks and sends their digests back on the same stream (a
\* wave); the peer signs them and answers; the target checks the signatures and
\* commits. How the waves and their contents work is ClientSignedCreate's story.
\* This one is about the stream: over HTTP a session has an ID, here the stream
\* is the session, so there is no ID for anyone else to use.
\*
\* What can happen: two peers each run one session; either may send signatures
\* made with its own key; a stream is cut at any moment; the operator switches
\* node access control (NAC) off between the waves.
\*
\* What must never happen:
\*   - signatures sent on one stream are taken for another's session;
\*   - a write commits with signatures of a key other than its caller's;
\*   - a session whose stream was cut before its signatures arrived commits (once
\*     they arrived, the write is on its way: it commits or not, as
\*     P2pRpcRequest's writes do);
\*   - a write commits although NAC was off when it did.
\*
\* Built in the core and the P2P adapter (#4908; specified before its code in
\* #3703). Where each step is:
\*   Answer  crates/database/db/src/stream/signing/waves.rs SigningWaves::answer
\*           (the exact wave and its signatures are checked, against the caller's
\*           own key), reached from the stream's frames by
\*           crates/surfaces/p2p-adapter/src/rpc/stream/sign_transport.rs inbound:
\*           a stream carries its own frames only, so the stream is the session
\*   Commit  the executor, run with the peer's context by
\*           crates/surfaces/p2p-adapter/src/rpc/stream/sign_serve.rs run, which
\*           asks node access control again as the caller
\*   Cut     the same run: crates/database/db/src/stream/signing/serve.rs serve
\*           reads the end of its stream while it waits, and run stops it when
\*           the token ends, its 90 seconds pass, or the node stops
\* A session's end by its token, its 90 seconds or the node stopping is a Cut here.
EXTENDS Naturals

\* "None" for the design; otherwise the one guard a RED config breaks:
\*   BySessionId  any stream may answer any session, by naming it
\*   AnyKey       a signature is taken without checking whose key made it
\*   LateAnswer   signatures are still taken for a session whose stream was cut
\*   NoRecheck    NAC is looked at only when the session opens
CONSTANT Bug
ASSUME Bug \in {"None", "BySessionId", "AnyKey", "LateAnswer", "NoRecheck"}

Sessions == {"alice", "mallory"}   \* one session per peer, named after its caller

VARIABLES
  phase,     \* each session: "waiting" (wave sent), "signed", "committed" or "refused"
  cut,       \* whether each session's stream was cut before its signatures arrived
  answeredOn,\* the stream the accepted signatures came on, or "none"
  signedBy,  \* whose key made the accepted signatures, or "none"
  nacOn,     \* whether NAC is on now
  nacAt      \* whether NAC was on when each session committed

\* All of them, for steps that change nothing.
vars == <<phase, cut, answeredOn, signedBy, nacOn, nacAt>>

\* Both sessions were allowed, and wait for signatures.
Init ==
  /\ phase = [s \in Sessions |-> "waiting"]     \* the wave went out
  /\ cut = [s \in Sessions |-> FALSE]           \* both streams are open
  /\ answeredOn = [s \in Sessions |-> "none"]   \* no answer yet
  /\ signedBy = [s \in Sessions |-> "none"]     \* nothing signed
  /\ nacOn = TRUE                               \* NAC is on
  /\ nacAt = [s \in Sessions |-> TRUE]          \* nothing committed without it

\* Signatures made with the key of `key` arrive on stream `on` for session s.
\* They are taken on the session's own stream, from its caller's key only.
Answer(s, on, key) ==
  /\ phase[s] = "waiting"                                           \* wanted
  /\ (~cut[on] \/ Bug = "LateAnswer")                               \* and the stream lives (RED: not asked)
  /\ (on = s \/ Bug = "BySessionId")                                \* its own stream (RED: any)
  /\ LET good == key = s \/ Bug = "AnyKey"                          \* its own key (RED: any)
     IN /\ phase' = [phase EXCEPT ![s] = IF good THEN "signed" ELSE "refused"]  \* or the write is refused
        /\ answeredOn' = [answeredOn EXCEPT ![s] = IF good THEN on ELSE @]      \* where from
        /\ signedBy' = [signedBy EXCEPT ![s] = IF good THEN key ELSE @]         \* by whom
  /\ UNCHANGED <<cut, nacOn, nacAt>>

\* The write commits, and NAC is looked at again in the commit.
Commit(s) ==
  /\ phase[s] = "signed"                                            \* signed
  /\ LET ok == nacOn \/ Bug = "NoRecheck"                           \* still served (RED: not asked)
     IN /\ phase' = [phase EXCEPT ![s] = IF ok THEN "committed" ELSE "refused"]
        /\ nacAt' = [nacAt EXCEPT ![s] = IF ok THEN nacOn ELSE @]   \* what was true then
  /\ UNCHANGED <<cut, answeredOn, signedBy, nacOn>>

\* A stream is cut while its session waits for signatures. Cut later, it changes
\* nothing here: the commit no longer needs it.
Cut(s) ==
  /\ phase[s] = "waiting" /\ ~cut[s]                                \* still going
  /\ cut' = [cut EXCEPT ![s] = TRUE]                                \* cut
  /\ UNCHANGED <<phase, answeredOn, signedBy, nacOn, nacAt>>

\* The operator switches NAC off.
SwitchOff ==
  /\ nacOn /\ nacOn' = FALSE                                        \* once
  /\ UNCHANGED <<phase, cut, answeredOn, signedBy, nacAt>>

\* Any one step.
Next == \/ SwitchOff
        \/ \E s \in Sessions : \/ Commit(s) \/ Cut(s)
                               \/ \E on, key \in Sessions : Answer(s, on, key)
\* Safety only.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ phase \in [Sessions -> {"waiting", "signed", "committed", "refused"}]  \* a known phase
  /\ cut \in [Sessions -> BOOLEAN] /\ nacAt \in [Sessions -> BOOLEAN]       \* true or false
  /\ answeredOn \in [Sessions -> Sessions \cup {"none"}]                    \* a stream or none
  /\ signedBy \in [Sessions -> Sessions \cup {"none"}] /\ nacOn \in BOOLEAN \* a key or none

\* Signatures are taken only from the session's own stream.
INV_OwnStream == \A s \in Sessions : answeredOn[s] \in {"none", s}

\* A committed write carries its caller's signature.
INV_OwnKey == \A s \in Sessions : phase[s] = "committed" => signedBy[s] = s

\* A stream cut before its signatures arrived commits nothing.
INV_NoCommitAfterCut == \A s \in Sessions : ~(cut[s] /\ phase[s] = "committed")

\* A write commits only while NAC is on.
INV_CommitUnderNac == \A s \in Sessions : phase[s] = "committed" => nacAt[s]
====
