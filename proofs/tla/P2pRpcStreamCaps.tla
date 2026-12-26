---- MODULE P2pRpcStreamCaps ----
\* The story. Each request to the node's API over P2P is one stream, served by
\* one task. Some streams last milliseconds (a query), others hours (a
\* subscription, a backup). Peers are strangers, so the node bounds how many it
\* serves: per peer, so one peer cannot take everything, and in all, so many
\* peers cannot either. Short and long streams are two protocols with their own
\* bounds: a peer full of subscriptions can still ask a question. A client-signing
\* session, which stays open while its caller signs, is a kind of long stream with
\* bounds of its own, and the model's long kind stands for it as for the others.
\* A stream takes a place in its peer's count first and then one in the total; if
\* the total is full, it gives the first one back. A signing session takes both in
\* one step, which is a case of the two steps here, and never waits for a place.
\*
\* A backup has one more bound: a few backups per peer and in all, because each
\* reads or writes the whole store. A block export or import is a long stream. A
\* store backup create is not: it is a call on the short protocol, and the node
\* makes the backup on a worker, so its backup place may outlive the caller's
\* stream and is given back when the backup is made. Each takes its backup place in
\* one step, without waiting, as soon as it is decoded and before it reads the
\* store. If there is no room it is refused, which ends its stream and gives its
\* other places back, and it has read nothing. The operator sets the per-peer
\* numbers, never the totals.
\*
\* What must never happen: a peer or all peers together hold more streams of a
\* kind than allowed, or more backups than allowed; a place stays taken after its
\* stream ended; a backup place outlives its backup (a create's, its worker) or is lost while it runs; a refused backup has read the
\* store; long streams keep a peer from making a short call.
\*
\* It models
\*   crates/database/pinc/src/stream_protocols.rs Registered::acquire_stream (the
\*     peer's place, then the total's) and StreamPlace (given back when dropped),
\*     with DefraProtocol's bounds, the per-peer one set by
\*     DefraRegistration::with_max_streams_per_peer. The long streams' own are
\*     specified before their code (#3705);
\*   crates/surfaces/p2p-adapter/src/rpc/places.rs PeerPlaces::take (a kind's
\*     places, in one step) and Place (given back when dropped, whatever ends the
\*     work), which serves the signing sessions (four per peer, 32 in all) and the
\*     backups (two per peer, eight in all) with bounds from RpcLimits;
\*   crates/surfaces/p2p-adapter/src/rpc/admission.rs Admission::backup (the
\*     refusal: status 503, counted as a refused stream), called by
\*     rpc/dispatch.rs RpcService::answer for a store backup create, whose place
\*     the worker holds until the backup is made, and by
\*     rpc/stream/backup_serve.rs run for a block export or import, whose place
\*     lasts as long as its stream (an export's rides with its pieces, in
\*     rpc/stream/backup_core.rs Placed, and goes back the moment the stream ends),
\*     in both before the store is read;
\*   crates/database/pinc/src/serve.rs Node::serve_stream (Ask, Answer: a stream past a
\*     bound is reset with RESET_BUSY before its handler runs).
EXTENDS Naturals

CONSTANTS
  PeerCap,        \* the most streams of one kind a peer may hold
  TotalCap,       \* the most streams of one kind all peers may hold
  BackupPeerCap,  \* the most backups a peer may run, block backups and store backup creates together
  BackupTotalCap, \* the most backups all peers may run
  Bug             \* "None" for the design; otherwise the one guard a RED config breaks

\* Each RED value plants one bug:
\*   NoPeerCap     nothing bounds one peer
\*   NoTotal       nothing bounds all peers together
\*   KeepFirst     a stream refused by the total keeps its place in its peer's count
\*   Leak          a stream that is cut keeps its place
\*   OneTag        short and long streams share one bound per peer
\*   OneTotal      short and long streams share one bound over all peers
\*   NoBackupPeer  nothing bounds the backups of one peer
\*   NoBackupTotal nothing bounds the backups of all peers together
\*   BackupLeak    a block backup that ends keeps its backup place
\*   CreateLeak    a store backup create that is made or fails keeps its backup place
\*   ReadFirst     a backup reads the store before it asks for its place
ASSUME Bug \in {"None", "NoPeerCap", "NoTotal", "KeepFirst", "Leak", "OneTag", "OneTotal",
                "NoBackupPeer", "NoBackupTotal", "BackupLeak", "CreateLeak", "ReadFirst"}

Kinds == {"call", "long"}        \* a short call, or a long-lived stream
Peers == {"p1", "p2", "p3"}      \* three peers, enough to pass a total of three

VARIABLES
  open,          \* how many streams of each kind each peer has open
  asking,        \* how many streams have a place in their peer's count and not yet in the total
  places,        \* each peer's count of each kind
  total,         \* the count of each kind over all peers
  backups,       \* how many of each peer's open long streams are block backups holding a backup place
  creates,       \* how many store backup creates of each peer hold a backup place, on a worker and not on a stream
  making,        \* how many store backup creates of each peer are really running on a worker
  backupTotal,   \* the backup places taken over all peers, of both sorts
  readByRefused  \* whether a backup that was refused had already read the store

\* The backups' variables, for steps that change none of them.
bk == <<backups, creates, making, backupTotal, readByRefused>>

\* All of them, for steps that change nothing.
vars == <<open, asking, places, total, backups, creates, making, backupTotal, readByRefused>>

\* No peer has a stream of any kind.
None == [k \in Kinds |-> [p \in Peers |-> 0]]

\* No stream, no place taken.
Init ==
  /\ open = None /\ asking = None                     \* nothing open or asking
  /\ places = None                                    \* nothing counted per peer
  /\ total = [k \in Kinds |-> 0]                      \* nor in all
  /\ backups = [p \in Peers |-> 0]                    \* no block backup running
  /\ creates = [p \in Peers |-> 0]                    \* no store backup create holds a place
  /\ making = [p \in Peers |-> 0]                     \* and none is running
  /\ backupTotal = 0                                  \* none in all
  /\ readByRefused = FALSE                            \* no refused backup has read anything

\* The places counted against peer p for a stream of kind k (RED OneTag: of both kinds).
Counted(k, p) == IF Bug = "OneTag" THEN places["call"][p] + places["long"][p] ELSE places[k][p]

\* The places counted against all peers for a kind (RED OneTotal: of both kinds).
CountedAll(k) == IF Bug = "OneTotal" THEN total["call"] + total["long"] ELSE total[k]

\* The backup places peer p holds, of both sorts.
Held(p) == backups[p] + creates[p]

\* The open long streams of peer p that are not backups: the ones that end on their own.
Plain(p) == open["long"][p] - backups[p]

\* A stream arrives and takes a place in its peer's count, in one step. Without
\* room it is reset at once, which changes nothing here.
Ask(k, p) ==
  /\ (Counted(k, p) < PeerCap \/ Bug = "NoPeerCap")   \* room (RED: not asked)
  /\ places[k][p] <= PeerCap                          \* the count stays small for TLC
  /\ places' = [places EXCEPT ![k][p] = @ + 1]        \* counted for the peer
  /\ asking' = [asking EXCEPT ![k][p] = @ + 1]        \* now for the total
  /\ UNCHANGED <<open, total>>                        \* nothing opens yet
  /\ UNCHANGED bk                                     \* no backup is touched

\* It takes a place in the total and opens, or finds it full, is reset, and
\* gives its first place back.
Answer(k, p) ==
  /\ asking[k][p] > 0                                 \* one is asking
  /\ asking' = [asking EXCEPT ![k][p] = @ - 1]        \* it gets its answer
  /\ IF CountedAll(k) < TotalCap \/ Bug = "NoTotal"   \* room in all (RED: not asked)
       THEN /\ open' = [open EXCEPT ![k][p] = @ + 1]  \* open
            /\ total' = [total EXCEPT ![k] = @ + 1]   \* and counted
            /\ UNCHANGED places
       ELSE /\ places' = IF Bug = "KeepFirst" THEN places  \* RED: not given back
                         ELSE [places EXCEPT ![k][p] = @ - 1]
            /\ UNCHANGED <<open, total>>
  /\ UNCHANGED bk                                     \* no backup is touched

\* A stream ends well: both places are free. A long stream that is a backup ends
\* in EndBackup, which gives its backup place back as well.
Finish(k, p) ==
  /\ open[k][p] > 0                                   \* there is one
  /\ (k = "call" \/ Plain(p) > 0)                     \* and it is not a backup
  /\ open' = [open EXCEPT ![k][p] = @ - 1]            \* it ends
  /\ places' = [places EXCEPT ![k][p] = @ - 1]        \* free for its peer
  /\ total' = [total EXCEPT ![k] = @ - 1]             \* and for all
  /\ UNCHANGED asking
  /\ UNCHANGED bk                                     \* no backup is touched

\* A stream is cut (deadline, reset, lost connection): its places are free too.
Cut(k, p) ==
  /\ open[k][p] > 0                                   \* there is one
  /\ (k = "call" \/ Plain(p) > 0)                     \* and it is not a backup
  /\ open' = [open EXCEPT ![k][p] = @ - 1]            \* it ends
  /\ IF Bug = "Leak" THEN UNCHANGED <<places, total>> \* RED: they stay taken
     ELSE /\ places' = [places EXCEPT ![k][p] = @ - 1]  \* free for its peer
          /\ total' = [total EXCEPT ![k] = @ - 1]       \* and for all
  /\ UNCHANGED asking
  /\ UNCHANGED bk                                     \* no backup is touched

\* An open long stream turns out to be a block backup and asks for its backup place, in
\* one step. With room it holds the place. Without, it is refused: its stream
\* ends and its places are free. It reads the store only after it holds the place
\* (RED ReadFirst: before, so a refused one has read it too).
BeginBackup(p) ==
  /\ Plain(p) > 0                                     \* a long stream that is not yet a backup
  /\ IF (Held(p) < BackupPeerCap \/ Bug = "NoBackupPeer")
        /\ (backupTotal < BackupTotalCap \/ Bug = "NoBackupTotal")  \* room per peer and in all (RED: not asked)
       THEN /\ backups' = [backups EXCEPT ![p] = @ + 1]  \* it holds a backup place
            /\ backupTotal' = backupTotal + 1            \* counted in all
            /\ UNCHANGED <<open, places, total, creates, making, readByRefused>>
       ELSE /\ open' = [open EXCEPT !["long"][p] = @ - 1]  \* refused: the stream ends
            /\ places' = [places EXCEPT !["long"][p] = @ - 1]  \* free for its peer
            /\ total' = [total EXCEPT !["long"] = @ - 1]       \* and for all
            /\ readByRefused' = (readByRefused \/ Bug = "ReadFirst")  \* RED: it had read the store
            /\ UNCHANGED <<backups, creates, making, backupTotal>>  \* it held no backup place
  /\ UNCHANGED asking

\* A block backup ends, finished or cut: its stream's places are free and so is its
\* backup place (RED BackupLeak: the backup place stays taken).
EndBackup(p) ==
  /\ backups[p] > 0                                   \* p has a backup running
  /\ open' = [open EXCEPT !["long"][p] = @ - 1]       \* its stream ends
  /\ places' = [places EXCEPT !["long"][p] = @ - 1]   \* free for its peer
  /\ total' = [total EXCEPT !["long"] = @ - 1]        \* and for all
  /\ IF Bug = "BackupLeak" THEN UNCHANGED <<backups, backupTotal>>  \* RED: it stays taken
     ELSE /\ backups' = [backups EXCEPT ![p] = @ - 1]               \* free for its peer
          /\ backupTotal' = backupTotal - 1                         \* and for all
  /\ UNCHANGED <<asking, creates, making, readByRefused>>

\* An open call turns out to be a store backup create and asks for its backup place,
\* in one step, as a block backup does. With room it holds the place on a worker, and
\* its call stays as any call. Without, it is refused: its call ends and its places
\* are free. It reads the store only after it holds the place (RED ReadFirst: before).
BeginCreate(p) ==
  /\ open["call"][p] > 0                              \* a call that is open
  /\ IF (Held(p) < BackupPeerCap \/ Bug = "NoBackupPeer")
        /\ (backupTotal < BackupTotalCap \/ Bug = "NoBackupTotal")  \* room per peer and in all (RED: not asked)
       THEN /\ creates' = [creates EXCEPT ![p] = @ + 1]  \* its worker holds a backup place
            /\ making' = [making EXCEPT ![p] = @ + 1]    \* and is running
            /\ backupTotal' = backupTotal + 1            \* counted in all
            /\ UNCHANGED <<open, places, total, readByRefused>>
       ELSE /\ open' = [open EXCEPT !["call"][p] = @ - 1]  \* refused: the call ends
            /\ places' = [places EXCEPT !["call"][p] = @ - 1]  \* free for its peer
            /\ total' = [total EXCEPT !["call"] = @ - 1]       \* and for all
            /\ readByRefused' = (readByRefused \/ Bug = "ReadFirst")  \* RED: it had read the store
            /\ UNCHANGED <<creates, making, backupTotal>>  \* it held no backup place
  /\ UNCHANGED <<asking, backups>>                    \* no stream asks, no block backup moves

\* A store backup is made, or fails: its worker ends and gives the backup place back,
\* whether or not its caller's call is still open (RED CreateLeak: it stays taken).
EndCreate(p) ==
  /\ making[p] > 0                                    \* p has a create running
  /\ making' = [making EXCEPT ![p] = @ - 1]           \* its worker ends
  /\ IF Bug = "CreateLeak" THEN UNCHANGED <<creates, backupTotal>>  \* RED: it stays taken
     ELSE /\ creates' = [creates EXCEPT ![p] = @ - 1]              \* free for its peer
          /\ backupTotal' = backupTotal - 1                        \* and for all
  /\ UNCHANGED <<open, asking, places, total, backups, readByRefused>>  \* no stream changes

\* Any one step.
Next == \E k \in Kinds, p \in Peers :
  Ask(k, p) \/ Answer(k, p) \/ Finish(k, p) \/ Cut(k, p) \/ BeginBackup(p) \/ EndBackup(p)
    \/ BeginCreate(p) \/ EndCreate(p)
\* Safety only.
Spec == Init /\ [][Next]_vars

\* The streams of kind k open in all.
OpenAll(k) == open[k]["p1"] + open[k]["p2"] + open[k]["p3"]

\* The backups of all peers, of both sorts.
BackupsAll == Held("p1") + Held("p2") + Held("p3")

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ {open, asking, places} \subseteq [Kinds -> [Peers -> Nat]]  \* a count per kind and peer
  /\ total \in [Kinds -> Nat]                        \* a count per kind
  /\ {backups, creates, making} \subseteq [Peers -> Nat] /\ backupTotal \in Nat  \* a count of backups per peer and in all
  /\ readByRefused \in BOOLEAN                       \* true or false

\* No peer holds more streams of a kind than its bound.
INV_PeerCap == \A k \in Kinds, p \in Peers : open[k][p] <= PeerCap

\* All peers together stay within the bound of each kind.
INV_TotalCap == \A k \in Kinds : OpenAll(k) <= TotalCap

\* The counts say exactly what is open or asking: no place is lost.
INV_PlacesExact == \A k \in Kinds :
  /\ total[k] = OpenAll(k)                                          \* in all
  /\ \A p \in Peers : places[k][p] = open[k][p] + asking[k][p]      \* and per peer

\* No peer runs more backups than its bound.
INV_BackupPeerCap == \A p \in Peers : Held(p) <= BackupPeerCap

\* All peers together stay within the bound of backups.
INV_BackupTotalCap == backupTotal <= BackupTotalCap

\* A block backup's place belongs to an open stream. A create's belongs to its worker
\* and not to a stream, whose call may be gone: it is held exactly while the worker
\* runs. The total counts exactly both sorts: a backup that ended holds no place.
INV_BackupPlacesExact ==
  /\ \A p \in Peers : backups[p] <= open["long"][p]                 \* each block backup is an open stream's
  /\ \A p \in Peers : creates[p] = making[p]                        \* each create's place is its running worker's
  /\ backupTotal = BackupsAll                                       \* and the total adds up

\* A backup that was refused has not read the store: its place comes first.
INV_RefusedReadNothing == ~readByRefused

\* Long streams never keep a call out: a peer with fewer calls than its bound can
\* always ask for one, and while all peers together have fewer calls than theirs,
\* one that asked opens. This counts the calls that are really there.
INV_LongNeverBlocksCalls ==
  /\ \A p \in Peers : open["call"][p] + asking["call"][p] < PeerCap => ENABLED Ask("call", p)  \* past its peer's count
  /\ \A p \in Peers : (asking["call"][p] > 0 /\ OpenAll("call") < TotalCap)                    \* and past the total
       => ENABLED (Answer("call", p) /\ open'["call"][p] = open["call"][p] + 1)
====
