---- MODULE StoreBackup ----
\* The story: a node backs its whole store up into a backup directory, where
\* backups share the table files they have in common, and later purges old
\* backups. Writes go on while a backup is copied. Two requests on the node
\* may each create or purge at the same moment, and so may another process
\* pointed at the same backup directory. Separately, an operator restores a
\* backup from that directory into a store directory with the server binary,
\* while a node may be started on that store directory, and the restore may
\* be killed part way and run again.
\*
\* Who acts: two requests on the node ("n1", "n2") and one in another process
\* ("p"), each a create or a purge, chosen up front; writes to the store; one
\* offline restore, which may crash and rerun; one node on the restore's
\* store directory.
\*
\* What happens: a request on the node first waits for the node's turn (one
\* create or purge at a time), then takes the backup directory's lock file,
\* which another process holding it refuses at once. A create captures the
\* store's tables, copies each one the directory lacks, and lists the backup
\* last. A purge drops some listed backups and deletes every shared file no
\* listed backup holds. A restore takes the same backup directory lock for
\* its whole run, picks a listed backup, refuses a store directory a node
\* holds or that holds a store or anything else, then takes the store
\* directory's lock, marks it as being restored and copies the backup's
\* tables into it, in place; once whole, it removes the mark and lets go.
\* Killed, it lets go of its locks and leaves the mark and the tables it
\* wrote; its next run clears them under the mark. A node opens only a store
\* directory no one holds and no mark is in, makes a store of its own where
\* there is none, and holds it while up.
\*
\* What must never happen: a listed backup misses a file (a purge deleted a
\* file a create had copied but not yet listed); a request on the node is
\* refused because another request on the same node held the directory; a
\* restore reads a backup a purge deleted files of; a restore writes into or
\* replaces a store a node has open; or a node opens a store a restore has
\* only half written.
\*
\* Code it models:
\*   crates/engine/storage/src/backends/regolith/backups.rs
\*     StoreBackups::create, StoreBackups::purge  the node's turn
\*       (`turn`, a one-permit regolith semaphore held until the blocking
\*       work ends) and the directory lock (`hold_directory`)
\*     create_in  regolith's BackupEngine::create_backup: capture, copy what
\*       the directory lacks, list last
\*     restore_holding  `hold_directory(from)` for the whole restore, the
\*       backup chosen from the listing, `vacant` (the store directory's
\*       lock probed, then nothing in it but a mark), `take_store_directory`
\*       (its lock), `mark` (the RESTORING file, or the clearing under one a
\*       cut-short restore left), BackupEngine::restore in place, and
\*       `unmark`
\*     refuse_restoring, refuse_cut_short  a node's open refuses a marked
\*       store directory (called from rewrite::open)
\*   regolith Db::open  the store directory lock a node's store takes
EXTENDS FiniteSets

CONSTANTS
  UseTurn,             \* TRUE when requests on the node wait for the node's turn
  UseLock,             \* TRUE when a create or purge takes the backup directory's lock
  MarkerChecked,       \* TRUE when a node refuses to open a store directory a restore marked
  RestoreHoldsBackups  \* TRUE when a restore holds the backup directory's lock

ASSUME UseTurn \in BOOLEAN
ASSUME UseLock \in BOOLEAN
ASSUME MarkerChecked \in BOOLEAN
ASSUME RestoreHoldsBackups \in BOOLEAN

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
  rpc,       \* the restore: "idle", "copying", "done", "refused" or "crashed"
  rsrc,      \* the backup the restore copies: the tables it lists
  rcopied,   \* the tables of rsrc the restore copied so far
  rbroken,   \* TRUE once the restore found a table of rsrc missing
  clobbered, \* TRUE once a restore wrote into or replaced a store a node had open
  node,      \* the node on the store directory: "down" or "up"
  nodeSaw    \* what the node found when it opened: None or one of Contents

backupVars == <<op, pc, turn, refuser, tables, snap, shared, listed>>
restoreVars == <<dir, marked, dirLock, rpc, rsrc, rcopied, rbroken, clobbered, node, nodeSaw>>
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
  /\ rpc \in {"idle", "copying", "done", "refused", "crashed"}
  /\ rsrc \subseteq Tables
  /\ rcopied \subseteq Tables
  /\ rbroken \in BOOLEAN
  /\ clobbered \in BOOLEAN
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
  /\ clobbered = FALSE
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

\* The restore begins, first or again after a crash. It takes the backup
\* directory's lock (refused while anyone holds it) and picks a listed
\* backup (refused with none). It refuses a store directory a node holds or
\* that holds a store; one a restore cut short left (marked) it takes and
\* clears under the mark. Then it takes the store directory's lock and marks
\* it before writing.
RestoreBegin ==
  /\ rpc \in {"idle", "crashed"}
  /\ rbroken' = FALSE
  /\ rcopied' = {}
  /\ IF (RestoreHoldsBackups /\ flock # None) \/ listed = {}
       \/ dirLock # None \/ (~marked /\ dir # "absent")
       THEN /\ rpc' = "refused"
            /\ UNCHANGED <<flock, rsrc, dirLock, marked, dir>>
       ELSE /\ rpc' = "copying"
            /\ flock' = IF RestoreHoldsBackups THEN "restore" ELSE flock
            /\ \E b \in listed : rsrc' = b
            /\ dirLock' = "restore"
            /\ marked' = TRUE
            /\ dir' = "absent"
  /\ UNCHANGED <<clobbered, node, nodeSaw, backupVars>>

\* The restore copies one table of its backup into the store directory,
\* finding it missing when a purge deleted it.
RestoreCopy ==
  /\ rpc = "copying"
  /\ \E t \in rsrc \ rcopied :
       /\ rcopied' = rcopied \cup {t}
       /\ rbroken' = (rbroken \/ t \notin shared)
  /\ dir' = "partial"
  /\ clobbered' = (clobbered \/ node = "up")
  /\ UNCHANGED <<flock, marked, dirLock, rpc, rsrc, node, nodeSaw, backupVars>>

\* The restore writes the manifest, removes the mark last, and lets go of
\* its locks.
RestoreFinish ==
  /\ rpc = "copying"
  /\ rcopied = rsrc
  /\ dir' = "restored"
  /\ marked' = FALSE
  /\ rpc' = "done"
  /\ dirLock' = IF dirLock = "restore" THEN None ELSE dirLock
  /\ RestoreLetsGo
  /\ UNCHANGED <<rsrc, rcopied, rbroken, clobbered, node, nodeSaw, backupVars>>

\* The restore is killed while copying: the system lets go of its locks,
\* and what it wrote stays, its mark included.
RestoreCrash ==
  /\ rpc = "copying"
  /\ rpc' = "crashed"
  /\ RestoreLetsGo
  /\ dirLock' = IF dirLock = "restore" THEN None ELSE dirLock
  /\ UNCHANGED <<dir, marked, rsrc, rcopied, rbroken, clobbered, node, nodeSaw, backupVars>>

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
  /\ UNCHANGED <<flock, marked, rpc, rsrc, rcopied, rbroken, clobbered, backupVars>>

\* The node stops and lets go of the store directory.
NodeStop ==
  /\ node = "up"
  /\ node' = "down"
  /\ dirLock' = IF dirLock = "node" THEN None ELSE dirLock
  /\ UNCHANGED <<flock, dir, marked, rpc, rsrc, rcopied, rbroken, clobbered, nodeSaw, backupVars>>

Next ==
  \/ \E r \in Requests :
       Start(r) \/ TakeTurn(r) \/ Lock(r) \/ Copy(r) \/ Publish(r) \/ Purge(r)
  \/ Write
  \/ RestoreBegin \/ RestoreCopy \/ RestoreFinish \/ RestoreCrash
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

\* A restore never writes into a store a node has open. No cfg breaks it:
\* the store directory's lock, which the restore takes before it writes and
\* a node holds while up, keeps it.
INV_RestoreNeverUnderNode ==
  ~clobbered

\* A node never opens a store a restore has only half written.
INV_NodeNeverSeesHalfRestore ==
  nodeSaw # "partial"
====
