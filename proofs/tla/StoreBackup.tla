---- MODULE StoreBackup ----
\* The story: a node backs its whole store up into a backup directory, where
\* backups share the table files they have in common, and later purges old
\* backups. Writes go on while a backup is copied. Two requests on the node
\* may each create or purge at the same moment, and so may another process
\* pointed at the same backup directory. Separately, an operator restores a
\* backup from that directory into a store directory with the server binary,
\* while a node may be started and stopped on that store directory, and
\* another restore, from another backup directory, may run into it too; the
\* restore may fail (a full disk, a missing key, a mark that will not go) and
\* remove what it wrote, or be killed part way, even while removing, and run
\* again.
\*
\* Who acts: two requests on the node ("n1", "n2") and one in another process
\* ("p"), each a create or a purge, chosen up front; writes to the store; one
\* offline restore, which may fail, crash and rerun; another restore into the
\* same store directory, whole in one step; one node on the restore's store
\* directory.
\*
\* What happens: a request on the node first waits for the node's turn (one
\* create or purge at a time), then takes the backup directory's lock file,
\* which another process holding it refuses at once. A create captures the
\* store's tables, copies each one the directory lacks, and lists the backup
\* last. A purge drops some listed backups and deletes every shared file no
\* listed backup holds. A restore takes the same backup directory lock for
\* its whole run, picks a listed backup, and looks at the store directory: it
\* refuses one a node holds or that holds a store or anything else. Then, in
\* a step of its own, it takes the store directory's lock, and looks again
\* under it, since a node may have made a store there and stopped, or the
\* other restore finished there, after the first look. Then it marks the
\* directory as being restored (or, finding a mark a restore cut short left,
\* clears what that one wrote under it) and copies the backup's tables into
\* it, in place; once whole, it removes the mark, then lets go. A failed
\* restore removes what it wrote, then its mark, unless it found the
\* directory marked, which it leaves marked; one whose mark is already gone
\* does not remove anything, as the store is whole. Killed, it lets go of its
\* locks and leaves the mark and the tables it wrote; its next run clears them
\* under the mark. A node opens only a store directory no one holds and no
\* mark is in, makes a store of its own where there is none, and holds it
\* while up.
\*
\* What must never happen: a listed backup misses a file (a purge deleted a
\* file a create had copied but not yet listed); a request on the node is
\* refused because another request on the same node held the directory; a
\* restore reads a backup a purge deleted files of; a restore writes into or
\* replaces a store a node has open; a restore clears or writes over a whole
\* store it did not write; a node opens a store a restore has only half
\* written; or a failed restore leaves the store directory marked when it
\* found it unmarked, or unmarked when it found it marked.
\*
\* Code it models:
\*   crates/engine/storage/src/backends/regolith/backups.rs
\*     StoreBackups::turn, StoreBackups::create, StoreBackups::purge  the
\*       node's turn (`turn`, a one-permit regolith semaphore held until the
\*       blocking work ends) and the directory lock (`hold_directory`)
\*     create_in  regolith's BackupEngine::create_backup: capture, copy what
\*       the directory lacks, list last
\*     restore_holding  `hold_directory(from)` for the whole restore, the
\*       backup chosen from the listing, `vacant` (the look: the store
\*       directory's lock probed, then nothing in it but a mark),
\*       `take_store_directory` (its lock), `vacancy` (the look again, under
\*       the lock), `mark` (the RESTORING file, or the clearing under one a
\*       cut-short restore left), BackupEngine::restore in place, and
\*       `unmark`, outside the undo; on a failure before it, `undo` (what it
\*       wrote, then the mark unless it found one)
\*     refuse_restoring, refuse_cut_short  a node's open refuses a marked
\*       store directory (called from rewrite::open)
\*   regolith Db::open  the store directory lock a node's store takes
EXTENDS FiniteSets

CONSTANTS
  UseTurn,             \* TRUE when requests on the node wait for the node's turn
  UseLock,             \* TRUE when a create or purge takes the backup directory's lock
  MarkerChecked,       \* TRUE when a node refuses to open a store directory a restore marked
  RestoreHoldsBackups, \* TRUE when a restore holds the backup directory's lock
  UnmarkLast,          \* TRUE when a failed restore removes its mark after what it wrote
  UseStoreLock,        \* TRUE when a restore probes and takes the store directory's lock
  RecheckUnderLock,    \* TRUE when a restore looks at the store directory again under its lock
  KeepFoundMark,       \* TRUE when a failed restore that found a mark leaves it
  WholeKept            \* TRUE when a restore whose mark is gone never removes what it wrote

ASSUME UseTurn \in BOOLEAN
ASSUME UseLock \in BOOLEAN
ASSUME MarkerChecked \in BOOLEAN
ASSUME RestoreHoldsBackups \in BOOLEAN
ASSUME UnmarkLast \in BOOLEAN
ASSUME UseStoreLock \in BOOLEAN
ASSUME RecheckUnderLock \in BOOLEAN
ASSUME KeepFoundMark \in BOOLEAN
ASSUME WholeKept \in BOOLEAN

\* The requests: two on the node, one in another process.
NodeRequests == {"n1", "n2"}
Requests == NodeRequests \cup {"p"}

\* Who may hold the backup directory's lock: a request or the restore.
Holders == Requests \cup {"restore"}

\* The tables the store may come to hold as writes are flushed.
Tables == {1, 2}

\* No one, for the turn and the locks.
None == "none"

\* Where a request is.
Steps == {"idle", "turn", "lock", "copy", "publish", "purge", "done", "refused"}

\* What a directory holds: nothing (it does not exist), the node's own store,
\* some of a restore's tables, or a whole restored store.
Contents == {"absent", "live", "partial", "restored"}


\* Where the restore is: not begun, looked at the store directory, holding
\* its lock, copying, whole and unmarked, removing what it wrote after a
\* failure, or finished, failed, refused or killed.
RestoreSteps == {"idle", "looked", "taken", "copying", "unmarked", "undoing",
                 "done", "failed", "refused", "crashed"}

VARIABLES
  op,        \* op[r]: what request r does, "create" or "purge"
  pc,        \* pc[r]: how far request r got
  turn,      \* the node request holding the node's turn, or None
  flock,     \* who holds the backup directory's lock, or None
  refuser,   \* refuser[r]: who held the lock that refused r, or None
  tables,    \* the store's tables now
  snap,      \* snap[r]: the tables create r captured
  shared,    \* the table files the backup directory holds
  listed,    \* the listed backups, each the set of tables it needs
  dir,       \* the restore's store directory
  marked,    \* TRUE while the store directory holds a restore's mark
  dirLock,   \* who holds the store directory's lock: None, "node" or "restore"
  rpc,       \* the restore: one of RestoreSteps
  rsrc,      \* the backup the restore copies: the tables it lists
  rcopied,   \* the tables of rsrc the restore copied so far
  rbroken,   \* TRUE once the restore found a table of rsrc missing
  rresumed,  \* TRUE when the restore found the store directory marked, under its lock
  clobbered, \* TRUE once a restore wrote into or replaced a store a node had open
  lost,      \* TRUE once a restore cleared or wrote over a whole store it did not write
  asFound,   \* FALSE once a failed restore left the mark otherwise than it found it
  node,      \* the node on the store directory: "down" or "up"
  nodeSaw    \* what the node found when it opened: None or one of Contents

backupVars == <<op, pc, turn, refuser, tables, snap, shared, listed>>
restoreVars == <<dir, marked, dirLock, rpc, rsrc, rcopied, rbroken, rresumed, clobbered, lost,
                 asFound, node, nodeSaw>>
vars == <<backupVars, flock, restoreVars>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ op \in [Requests -> {"create", "purge"}]
  /\ pc \in [Requests -> Steps]
  /\ turn \in NodeRequests \cup {None}
  /\ flock \in Holders \cup {None}
  /\ refuser \in [Requests -> Holders \cup {None}]
  /\ tables \subseteq Tables
  /\ snap \in [Requests -> SUBSET Tables]
  /\ shared \subseteq Tables
  /\ listed \subseteq SUBSET Tables
  /\ dir \in Contents
  /\ marked \in BOOLEAN
  /\ dirLock \in {None, "node", "restore"}
  /\ rpc \in RestoreSteps
  /\ rsrc \subseteq Tables
  /\ rcopied \subseteq Tables
  /\ rbroken \in BOOLEAN
  /\ rresumed \in BOOLEAN
  /\ clobbered \in BOOLEAN
  /\ lost \in BOOLEAN
  /\ asFound \in BOOLEAN
  /\ node \in {"down", "up"}
  /\ nodeSaw \in {None} \cup Contents

\* Each request a create or a purge; the store holds one table; the backup
\* directory is empty; the node on the store directory is up on its store,
\* or down with no store directory.
Init ==
  /\ op \in [Requests -> {"create", "purge"}]
  /\ pc = [r \in Requests |-> "idle"]
  /\ turn = None
  /\ flock = None
  /\ refuser = [r \in Requests |-> None]
  /\ tables = {1}
  /\ snap = [r \in Requests |-> {}]
  /\ shared = {}
  /\ listed = {}
  /\ node \in {"down", "up"}
  /\ dir = IF node = "up" THEN "live" ELSE "absent"
  /\ dirLock = IF node = "up" THEN "node" ELSE None
  /\ marked = FALSE
  /\ rpc = "idle"
  /\ rsrc = {}
  /\ rcopied = {}
  /\ rbroken = FALSE
  /\ rresumed = FALSE
  /\ clobbered = FALSE
  /\ lost = FALSE
  /\ asFound = TRUE
  /\ nodeSaw = None

\* The turn and the lock `r` holds, let go.
Release(r) ==
  /\ turn' = IF turn = r THEN None ELSE turn
  /\ flock' = IF flock = r THEN None ELSE flock

\* A request starts: one on the node waits for its turn first.
Start(r) ==
  /\ pc[r] = "idle"
  /\ pc' = [pc EXCEPT ![r] = IF r \in NodeRequests /\ UseTurn THEN "turn" ELSE "lock"]
  /\ UNCHANGED <<op, turn, flock, refuser, tables, snap, shared, listed, restoreVars>>

\* A request on the node takes the node's turn once no other holds it.
TakeTurn(r) ==
  /\ pc[r] = "turn"
  /\ turn = None
  /\ turn' = r
  /\ pc' = [pc EXCEPT ![r] = "lock"]
  /\ UNCHANGED <<op, flock, refuser, tables, snap, shared, listed, restoreVars>>

\* The backup directory's lock: taken when free, else the request is
\* refused at once and lets its turn go. Once in, a create captures the
\* store's tables; a purge goes to its deletions. A request that does not
\* lock still waits out a restore's hold, so the restore's own lock is what
\* the RestoreHoldsBackups cfgs measure.
Lock(r) ==
  /\ pc[r] = "lock"
  /\ IF flock # None /\ (UseLock \/ flock = "restore")
       THEN /\ pc' = [pc EXCEPT ![r] = "refused"]
            /\ refuser' = [refuser EXCEPT ![r] = flock]
            /\ Release(r)
            /\ UNCHANGED snap
       ELSE /\ flock' = IF UseLock THEN r ELSE flock
            /\ turn' = turn
            /\ pc' = [pc EXCEPT ![r] = IF op[r] = "create" THEN "copy" ELSE "purge"]
            /\ snap' = IF op[r] = "create" THEN [snap EXCEPT ![r] = tables] ELSE snap
            /\ UNCHANGED refuser
  /\ UNCHANGED <<op, tables, shared, listed, restoreVars>>

\* A create copies one captured table the directory lacks, or, with none
\* left, goes on to list the backup.
Copy(r) ==
  /\ pc[r] = "copy"
  /\ IF \E t \in snap[r] : t \notin shared
       THEN /\ \E t \in snap[r] \ shared : shared' = shared \cup {t}
            /\ UNCHANGED pc
       ELSE /\ pc' = [pc EXCEPT ![r] = "publish"]
            /\ UNCHANGED shared
  /\ UNCHANGED <<op, turn, flock, refuser, tables, snap, listed, restoreVars>>

\* A create lists its backup last, and lets go of its turn and lock.
Publish(r) ==
  /\ pc[r] = "publish"
  /\ listed' = listed \cup {snap[r]}
  /\ pc' = [pc EXCEPT ![r] = "done"]
  /\ Release(r)
  /\ UNCHANGED <<op, refuser, tables, snap, shared, restoreVars>>

\* A purge keeps some of the listed backups and deletes every shared file
\* none of those holds, then lets go of its turn and lock.
Purge(r) ==
  /\ pc[r] = "purge"
  /\ \E kept \in SUBSET listed :
       /\ listed' = kept
       /\ shared' = shared \cap UNION kept
  /\ pc' = [pc EXCEPT ![r] = "done"]
  /\ Release(r)
  /\ UNCHANGED <<op, refuser, tables, snap, restoreVars>>

\* A write goes on during everything: the store flushes a new table.
Write ==
  /\ \E t \in Tables \ tables : tables' = tables \cup {t}
  /\ UNCHANGED <<op, pc, turn, flock, refuser, snap, shared, listed, restoreVars>>

\* The restore lets go of the backup directory.
RestoreLetsGo == flock' = IF flock = "restore" THEN None ELSE flock

\* The restore lets go of the store directory.
RestoreLetsStoreGo == dirLock' = IF dirLock = "restore" THEN None ELSE dirLock

\* A whole store, which no restore of this run wrote: a node's own, or the
\* one the other restore finished.
WholeStore == dir \in {"live", "restored"}

\* The look (`vacant`): a store directory that holds a store or anything but
\* a restore's mark.
Occupied == ~marked /\ dir # "absent"

\* The restore begins, first or again after a crash or a failure. It takes
\* the backup directory's lock (refused while anyone holds it) and picks a
\* listed backup (refused with none). It looks at the store directory without
\* taking it: refused while a node or a restore holds its lock (when it
\* probes the lock at all) or while it is occupied.
RestoreLook ==
  /\ rpc \in {"idle", "crashed", "failed"}
  /\ rbroken' = FALSE
  /\ rcopied' = {}
  /\ IF (RestoreHoldsBackups /\ flock # None) \/ listed = {}
       \/ (UseStoreLock /\ dirLock # None) \/ Occupied
       THEN /\ rpc' = "refused"
            /\ UNCHANGED <<flock, rsrc>>
       ELSE /\ rpc' = "looked"
            /\ flock' = IF RestoreHoldsBackups THEN "restore" ELSE flock
            /\ \E b \in listed : rsrc' = b
  /\ UNCHANGED <<dir, marked, dirLock, rresumed, clobbered, lost, asFound, node, nodeSaw,
                 backupVars>>

\* A step after the look: the restore takes the store directory's lock
\* (refused while a node or a restore holds it), and looks again under it,
\* refusing a directory occupied since. A node may have started and stopped,
\* or the other restore run, in between. What it finds under the lock, a
\* mark or none, is what it goes by. Without the second look it goes by the
\* first.
RestoreTake ==
  /\ rpc = "looked"
  /\ IF (UseStoreLock /\ dirLock # None) \/ (RecheckUnderLock /\ Occupied)
       THEN /\ rpc' = "refused"
            /\ RestoreLetsGo
            /\ UNCHANGED dirLock
       ELSE /\ rpc' = "taken"
            /\ dirLock' = IF UseStoreLock THEN "restore" ELSE dirLock
            /\ UNCHANGED flock
  /\ rresumed' = marked
  /\ UNCHANGED <<dir, marked, rsrc, rcopied, rbroken, clobbered, lost, asFound, node, nodeSaw,
                 backupVars>>

\* Holding the store directory, the restore marks it (or clears what a
\* restore cut short left under its mark) before it writes a table: whatever
\* the directory held is gone. A node may have opened it, without the lock.
RestoreMark ==
  /\ rpc = "taken"
  /\ rpc' = "copying"
  /\ marked' = TRUE
  /\ dir' = "absent"
  /\ lost' = (lost \/ WholeStore)
  /\ clobbered' = (clobbered \/ node = "up")
  /\ UNCHANGED <<flock, dirLock, rsrc, rcopied, rbroken, rresumed, asFound, node, nodeSaw,
                 backupVars>>

\* The restore copies one table of its backup into the store directory,
\* finding it missing when a purge deleted it.
RestoreCopy ==
  /\ rpc = "copying"
  /\ \E t \in rsrc \ rcopied :
       /\ rcopied' = rcopied \cup {t}
       /\ rbroken' = (rbroken \/ t \notin shared)
  /\ dir' = "partial"
  /\ clobbered' = (clobbered \/ node = "up")
  /\ UNCHANGED <<flock, marked, dirLock, rpc, rsrc, rresumed, lost, asFound, node, nodeSaw,
                 backupVars>>

\* The restore writes the manifest, and the store is whole; it removes the
\* mark.
RestoreWhole ==
  /\ rpc = "copying"
  /\ rcopied = rsrc
  /\ dir' = "restored"
  /\ marked' = FALSE
  /\ rpc' = "unmarked"
  /\ UNCHANGED <<flock, dirLock, rsrc, rcopied, rbroken, rresumed, clobbered, lost, asFound,
                 node, nodeSaw, backupVars>>

\* The restore lets go of its locks: done, or failed at the last step
\* (`unmark` failing after the mark went), which removes nothing.
RestoreFinish ==
  /\ rpc = "unmarked"
  /\ rpc' = "done"
  /\ RestoreLetsStoreGo
  /\ RestoreLetsGo
  /\ UNCHANGED <<dir, marked, rsrc, rcopied, rbroken, rresumed, clobbered, lost, asFound,
                 node, nodeSaw, backupVars>>

\* The restore fails while copying (a full disk, a missing key, the
\* engine's failure) and sets about removing what it wrote, still holding
\* its locks. With WholeKept FALSE, a failure once the mark is gone does too.
RestoreFail ==
  /\ rpc \in IF WholeKept THEN {"copying"} ELSE {"copying", "unmarked"}
  /\ rpc' = "undoing"
  /\ UNCHANGED <<flock, dir, marked, dirLock, rsrc, rcopied, rbroken, rresumed, clobbered,
                 lost, asFound, node, nodeSaw, backupVars>>

\* One step of a failed restore's removal (`undo`): what it wrote, a whole
\* store by way of a partial one, then its mark, or with UnmarkLast FALSE the
\* other way round. A mark it found it leaves (unless KeepFoundMark is
\* FALSE). Once done it lets go of its locks, and notes whether it left the
\* mark as it found it.
RestoreUndo ==
  /\ rpc = "undoing"
  /\ LET wrote == dir # "absent"
          drop == marked /\ ~(KeepFoundMark /\ rresumed)
          first == IF UnmarkLast THEN wrote ELSE drop
          second == IF UnmarkLast THEN drop ELSE wrote
          remove == /\ dir' = IF dir = "partial" THEN "absent" ELSE "partial"
                    /\ UNCHANGED <<marked, rpc, flock, dirLock, asFound>>
          unmark == /\ marked' = FALSE
                    /\ UNCHANGED <<dir, rpc, flock, dirLock, asFound>>
      IN IF first
           THEN IF UnmarkLast THEN remove ELSE unmark
           ELSE IF second
             THEN IF UnmarkLast THEN unmark ELSE remove
             ELSE /\ rpc' = "failed"
                  /\ RestoreLetsGo
                  /\ RestoreLetsStoreGo
                  /\ asFound' = (asFound /\ marked = rresumed)
                  /\ UNCHANGED <<dir, marked>>
  /\ UNCHANGED <<rsrc, rcopied, rbroken, rresumed, clobbered, lost, node, nodeSaw, backupVars>>

\* The restore is killed anywhere along the way: the system lets go of its
\* locks, and what it wrote stays, its mark included unless it was gone.
RestoreCrash ==
  /\ rpc \in {"looked", "taken", "copying", "unmarked", "undoing"}
  /\ rpc' = "crashed"
  /\ RestoreLetsGo
  /\ RestoreLetsStoreGo
  /\ UNCHANGED <<dir, marked, rsrc, rcopied, rbroken, rresumed, clobbered, lost, asFound,
                 node, nodeSaw, backupVars>>

\* Another restore, from another backup directory, runs whole while no one
\* holds the store directory: into an empty one, or one a restore cut short
\* left marked, which it clears. It leaves a whole store, unmarked.
OtherRestore ==
  /\ dirLock = None
  /\ marked \/ dir = "absent"
  /\ dir' = "restored"
  /\ marked' = FALSE
  /\ UNCHANGED <<flock, dirLock, rpc, rsrc, rcopied, rbroken, rresumed, clobbered, lost,
                 asFound, node, nodeSaw, backupVars>>

\* A node starts on the store directory once nothing holds its lock and,
\* when it checks, no mark is in it, and holds it. With no store there, it
\* makes one of its own.
NodeStart ==
  /\ node = "down"
  /\ dirLock = None
  /\ ~(MarkerChecked /\ marked)
  /\ node' = "up"
  /\ dirLock' = "node"
  /\ nodeSaw' = dir
  /\ dir' = IF dir = "absent" THEN "live" ELSE dir
  /\ UNCHANGED <<flock, marked, rpc, rsrc, rcopied, rbroken, rresumed, clobbered, lost, asFound,
                 backupVars>>

\* The node stops and lets go of the store directory.
NodeStop ==
  /\ node = "up"
  /\ node' = "down"
  /\ dirLock' = IF dirLock = "node" THEN None ELSE dirLock
  /\ UNCHANGED <<flock, dir, marked, rpc, rsrc, rcopied, rbroken, rresumed, clobbered, lost,
                 asFound, nodeSaw, backupVars>>

Next ==
  \/ \E r \in Requests :
       Start(r) \/ TakeTurn(r) \/ Lock(r) \/ Copy(r) \/ Publish(r) \/ Purge(r)
  \/ Write
  \/ RestoreLook \/ RestoreTake \/ RestoreMark \/ RestoreCopy \/ RestoreWhole
  \/ RestoreFinish \/ RestoreFail \/ RestoreUndo \/ RestoreCrash
  \/ OtherRestore
  \/ NodeStart \/ NodeStop

Spec == Init /\ [][Next]_vars

\* Every listed backup's files are in the backup directory.
INV_ListedBackupsWhole ==
  \A b \in listed : b \subseteq shared

\* A request on the node is refused only by another process holding the
\* backup directory, never by a request on the same node.
INV_NodeRequestsTakeTurns ==
  \A r \in NodeRequests : refuser[r] \notin NodeRequests

\* A restore finds every table of the backup it restores.
INV_RestoreReadsWhole ==
  ~rbroken

\* A restore never writes into a store a node has open.
INV_RestoreNeverUnderNode ==
  ~clobbered

\* A restore never clears or writes over a whole store it did not write.
INV_RestoreKeepsStores ==
  ~lost

\* A node never opens a store a restore has only half written.
INV_NodeNeverSeesHalfRestore ==
  nodeSaw # "partial"

\* A failed restore leaves the store directory marked exactly when it found
\* it marked.
INV_FailedRestoreLeavesItAsFound ==
  asFound
====
