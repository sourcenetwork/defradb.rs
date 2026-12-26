---- MODULE P2pRpcVersionSync ----
\* The story. A peer asks a node to sync some collection versions: the node
\* fetches them from other peers one after another and merges each. That can take
\* a long time. If the peer goes away halfway (its connection closes, its call
\* runs out of time, the node stops), nobody is waiting for the rest, so the node
\* should not fetch it. But a version that was already begun is not dropped
\* halfway: it is fetched and merged whole, because a half-merged version is worse
\* than none. The merged ones stay.
\* The sync runs on a worker, apart from the call that waits for it. The call
\* holds a small guard; when the call is dropped (done or gone) the guard says so
\* on a shared flag. The worker looks at the flag before it begins each version.
\*
\* What can happen: the worker begins a version, finishes it, and goes on to the
\* next; the caller leaves at any moment, even in the middle of a version.
\*
\* What must never happen: a version begins after its caller left; a version is
\* cut halfway by the caller's leaving.
\*
\* It models
\*   crates/surfaces/p2p-adapter/src/transport_version_syncer.rs
\*     Leaving::drop (Leave: the guard sets the flag when the call's future is
\*       dropped or ends),
\*     DbTransportVersionSyncer::sync (Begin: the flag is read before each version;
\*       Finish: a version begun is fetched and merged to its end; Done)
\*   and the call that awaits it, in crates/surfaces/p2p-adapter/src/rpc/dispatch.rs
\*   (the Calls handler of SyncCollectionVersions), which pinc drops when the
\*   connection closes, the deadline passes or the node stops. A sync an HTTP client
\*   or an embedder asks for is not stopped this way: nothing there drops the call
\*   when its caller leaves.
EXTENDS Naturals

\* "None" for the design; otherwise the one guard a RED config breaks:
\*   NoCheck        the worker never looks at the flag
\*   NeverTold      the guard does not set the flag when the call is dropped
\*   CutMidVersion  the caller's leaving cuts the version being fetched halfway
CONSTANT Bug
ASSUME Bug \in {"None", "NoCheck", "NeverTold", "CutMidVersion"}

N == 3   \* three versions to sync

VARIABLES
  begun,          \* how many versions the worker has begun
  merged,         \* how many versions are merged whole
  mid,            \* whether a version is being fetched now
  left,           \* whether the caller has left
  flag,           \* the shared flag the guard sets
  stopped,        \* whether the worker is over
  beganAfterLeft, \* whether a version was begun after the caller left
  half            \* whether a version was cut halfway

\* All of them, for steps that change nothing.
vars == <<begun, merged, mid, left, flag, stopped, beganAfterLeft, half>>

\* Nothing begun, the caller is here, the flag is down.
Init ==
  /\ begun = 0 /\ merged = 0 /\ mid = FALSE          \* no version begun or merged
  /\ left = FALSE /\ flag = FALSE                    \* the caller waits, the flag is down
  /\ stopped = FALSE                                 \* the worker runs
  /\ beganAfterLeft = FALSE /\ half = FALSE          \* nothing wrong yet

\* The worker looks at the flag and begins the next version, or sees it is up
\* and stops (RED NoCheck: it never looks).
Begin ==
  /\ ~stopped /\ ~mid /\ begun < N                   \* running, between versions, some left
  /\ IF flag /\ Bug # "NoCheck"                      \* the caller has left (RED: never seen)
       THEN stopped' = TRUE                          \* so the worker stops
            /\ UNCHANGED <<begun, mid, beganAfterLeft>>   \* and begins nothing
       ELSE begun' = begun + 1                       \* it begins one
            /\ mid' = TRUE                           \* which is being fetched
            /\ beganAfterLeft' = (beganAfterLeft \/ left)  \* wrong if the caller had left
            /\ UNCHANGED stopped                     \* and the worker goes on
  /\ UNCHANGED <<merged, left, flag, half>>          \* nothing else moves

\* The version being fetched is merged whole, and the worker is between versions.
Finish ==
  /\ ~stopped /\ mid                                 \* a version is being fetched
  /\ mid' = FALSE /\ merged' = merged + 1            \* it is merged whole
  /\ UNCHANGED <<begun, left, flag, stopped, beganAfterLeft, half>>  \* nothing else moves

\* Every version is done: the worker is over.
Done ==
  /\ ~stopped /\ ~mid /\ begun = N                   \* all begun and merged
  /\ stopped' = TRUE                                 \* nothing left to do
  /\ UNCHANGED <<begun, merged, mid, left, flag, beganAfterLeft, half>>  \* nothing else moves

\* The caller leaves, at any moment. Its guard puts the flag up (RED NeverTold: it
\* does not). The version being fetched goes on (RED CutMidVersion: it is cut).
Leave ==
  /\ ~left                                           \* once
  /\ left' = TRUE                                    \* gone
  /\ flag' = (Bug # "NeverTold")                     \* the guard says so (RED: not)
  /\ IF Bug = "CutMidVersion" /\ mid                 \* RED: a version is being fetched
       THEN /\ mid' = FALSE /\ half' = TRUE          \* it is cut, half merged
            /\ stopped' = TRUE                       \* and the worker ends
       ELSE UNCHANGED <<mid, half, stopped>>         \* it goes on to its end
  /\ UNCHANGED <<begun, merged, beganAfterLeft>>     \* nothing else moves

\* Any one step.
Next == Begin \/ Finish \/ Done \/ Leave
\* Safety only.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ {begun, merged} \subseteq 0..N                  \* counts of versions
  /\ {mid, left, flag, stopped, beganAfterLeft, half} \subseteq BOOLEAN  \* true or false

\* No version is begun after its caller left: nothing is fetched for nobody.
INV_NoStartAfterLeft == ~beganAfterLeft

\* A version that was begun is never cut halfway: it is merged whole or not begun.
INV_NoHalfMerged == ~half

\* What was begun is merged or being merged: no version is lost.
INV_BegunIsMergedOrMid == begun = merged + (IF mid THEN 1 ELSE 0) \/ half
====
