---- MODULE BackupAccess ----
\* The story: a caller asks a node for a backup export, a block backup of its
\* documents, for a backup import, which restores one, or for a store backup
\* (created, listed or purged), a copy of the node's whole store. The request can
\* come in four ways: the embedded node, the HTTP API (the node's own server
\* or `defradb start`'s), the CLI (which calls the HTTP API) and FFI. With
\* node access control on, an export needs the caller to hold the
\* `backup-export` node permission, an import `backup-import` and a store
\* backup `backup-store`, and the node need not be in development mode; with
\* it off, nobody holds permissions, and each needs the node to be in
\* development mode instead.
\*
\* Who acts: one request per way in, all for the same operation. Which
\* operation, whether node access control is on, whether the node is in
\* development mode and which of the three permissions the caller holds are
\* chosen up front, so the model explores every mix.
\*
\* What happens: every way in calls the core, which makes the one check that
\* applies (the operation's own permission with node access control on,
\* development mode with it off) before it touches anything: an export reads
\* no document, an import takes no byte of the file, and a store backup
\* touches neither the store nor the backup directory, until the check
\* passes. No way in checks anything of its own: the HTTP routes are
\* `Dynamic` in the route table and leave the decision to the core. An
\* import then writes what it took, and checks again in each write: the
\* node's admin may take `backup-import` away while it runs, and the import
\* stops at its next write. A store backup's create or purge then waits for
\* the node's turn behind the one under way, and checks again once it has it:
\* the admin may take `backup-store` away while it waits, and it is refused
\* then. Once that check passes, the copy or the deletion runs in a step of
\* its own, off the database's workers, and checks nothing more: the admin
\* may take the permission away while it runs, and it finishes, as an
\* export already streaming does. (A store backup list waits for nothing,
\* and is served at the check as an export is; the model's store backup is a
\* create or a purge.)
\*
\* What must never happen: a way in reads documents, writes any of a file,
\* or backs the store up, for a caller who lacks that operation's permission
\* when it was last checked, while node access control is on (an import
\* checks in every write, so one whose permission was taken away writes
\* nothing after; a store backup whose permission was taken away while it
\* waited for its turn does nothing); a node with node access
\* control off exports or imports out of
\* development mode; an import refused takes a byte of its file; a request
\* the gate allows is refused; or two ways in answer the same caller
\* differently (one refuses while another serves).
\*
\* Code it models:
\*   crates/database/db/src/backup/access.rs authorize  the core's check,
\*     run by crates/database/db/src/backup/car_export/run.rs (export, with
\*     `BackupExport`) and crates/database/db/src/backup/car_import/run.rs
\*     `allowed` (import, with `BackupImport`), before the export reads
\*     anything and before the import hands its caller the upload, and by
\*     crates/database/db/src/backup/store.rs `allowed` (store backups, with
\*     `BackupStore`), before the store or the backup directory is touched
\*   crates/entry-points/defra-node/src/ops/backup.rs NodeOps::export_backup,
\*     NodeOps::import_backup, crates/database/db/src/client/db_client.rs
\*     DbClient::export_backup, DbClient::import_backup,
\*     crates/entry-points/ffi/src/backup/export.rs defra_backup_export,
\*     crates/entry-points/ffi/src/backup/import.rs defra_backup_import and
\*     crates/surfaces/http/src/handlers/backup.rs export, import,
\*     crates/entry-points/defra-node/src/ops/backup.rs
\*     NodeOps::create_store_backup, list_store_backups, purge_store_backups,
\*     DbClient::create_store_backup, list_store_backups, purge_store_backups,
\*     crates/entry-points/ffi/src/backup/store.rs defra_store_backup_create,
\*     defra_store_backup_list, defra_store_backup_purge and
\*     crates/surfaces/http/src/handlers/storage_backups.rs create, list,
\*     purge  the ways in, which only forward to the core
\*   crates/surfaces/http/src/route_table.rs  the backup and store backup
\*     routes, `Dynamic`:
\*     no permission checked at the route
\*   crates/database/db/src/backup/car_import/run.rs allowed_in  the check
\*     again inside each write transaction of the import: Restore::flush in
\*     car_import/restore.rs, and the definition, policy, activation and
\*     relationship writes in car_import/state.rs
\*   crates/database/db/src/backup/store.rs create_store_backup_as,
\*     purge_store_backups_as  `allowed` again once StoreBackups::turn
\*     (crates/engine/storage/src/backends/regolith/backups.rs) gives the
\*     node's turn, before the create or purge runs in it
EXTENDS Naturals

CONSTANTS
  CoreChecks,   \* TRUE when the core checks the permission
  DevGate,      \* when the core asks for development mode: "WithoutNac", or a RED's "Never" or "Always"
  Forwarding,   \* the ways in that call the core (the rest serve on their own)
  ImportNeeds,  \* the permission the core asks of an import: "backup-import", or a RED's "backup-export"
  Recheck,      \* TRUE when each of an import's writes checks again; FALSE in a RED
  StoreNeeds,   \* the permission the core asks of a store backup: "backup-store", or a RED's "backup-export"
  StoreRecheck, \* TRUE when a store backup checks again once it has the node's turn; FALSE in a RED
  TakeFirst     \* TRUE in a RED where the import takes its file before the check

\* The four ways a request reaches a node.
Edges == {"node", "http", "cli", "ffi"}

\* The three node permissions a backup asks for.
Permissions == {"backup-export", "backup-import", "backup-store"}

\* The operations a caller asks for.
Ops == {"export", "import", "store"}

ASSUME CoreChecks \in BOOLEAN
ASSUME DevGate \in {"WithoutNac", "Never", "Always"}
ASSUME Forwarding \subseteq Edges
ASSUME ImportNeeds \in Permissions
ASSUME Recheck \in BOOLEAN
ASSUME StoreNeeds \in Permissions
ASSUME StoreRecheck \in BOOLEAN
ASSUME TakeFirst \in BOOLEAN

\* The permission each operation needs (spec), and the one the core asks for.
Needs(o) == CASE o = "export" -> "backup-export"
               [] o = "import" -> "backup-import"
               [] o = "store"  -> "backup-store"
Asks(o) == CASE o = "export" -> "backup-export"
              [] o = "import" -> ImportNeeds
              [] o = "store"  -> StoreNeeds

\* Whether operation `o`'s second step checks again: an import's write, or a
\* store backup once it has the node's turn.
Rechecks(o) == IF o = "import" THEN Recheck ELSE StoreRecheck

\* Where a request is: in the core, an import writing what it took or a
\* store backup waiting for the node's turn, a store backup checked again
\* and running its copy or deletion, finished.
Steps == {"core", "writing", "approved", "done"}

VARIABLES
  op,       \* the operation every way in asks for: "export", "import" or "store"
  nac,      \* whether node access control is on
  dev,      \* whether the node is in development mode
  holds,    \* the backup permissions the caller holds
  step,     \* step[e]: how far the request through way in e got
  served,   \* served[e]: the request through e read the documents, restored the file or backed the store up
  took,     \* took[e]: the import through e took bytes of its file
  refused,  \* refused[e]: the request through e ended refused
  stopped,  \* stopped[e]: the import or store backup through e stopped at its second check, its permission gone
  illicit,  \* illicit[e]: e read or wrote, or was let run, while node access control was on and the caller lacked the permission at its last check
  revoked   \* the admin took the operation's permission away while a request ran

vars == <<op, nac, dev, holds, step, served, took, refused, stopped, illicit, revoked>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ op \in Ops
  /\ nac \in BOOLEAN
  /\ dev \in BOOLEAN
  /\ holds \subseteq Permissions
  /\ step \in [Edges -> Steps]
  /\ served \in [Edges -> BOOLEAN]
  /\ took \in [Edges -> BOOLEAN]
  /\ refused \in [Edges -> BOOLEAN]
  /\ stopped \in [Edges -> BOOLEAN]
  /\ illicit \in [Edges -> BOOLEAN]
  /\ revoked \in BOOLEAN

\* Any operation; node access control on or off, the node in development
\* mode or not, the caller holding any set of the permissions; nothing has
\* run yet.
Init ==
  /\ op \in Ops
  /\ nac \in BOOLEAN
  /\ dev \in BOOLEAN
  /\ holds \in SUBSET Permissions
  /\ step = [e \in Edges |-> "core"]
  /\ served = [e \in Edges |-> FALSE]
  /\ took = [e \in Edges |-> FALSE]
  /\ refused = [e \in Edges |-> FALSE]
  /\ stopped = [e \in Edges |-> FALSE]
  /\ illicit = [e \in Edges |-> FALSE]
  /\ revoked = FALSE

\* The core's check: the permission the core asks for with node access
\* control on (unless a RED leaves it out), development mode with it off
\* (or, in a RED, never or always).
CorePasses ==
  /\ (nac /\ CoreChecks) => Asks(op) \in holds
  /\ CASE DevGate = "WithoutNac" -> ~nac => dev
       [] DevGate = "Never"      -> TRUE
       [] DevGate = "Always"     -> dev

\* The caller lacks the operation's permission while node access control is
\* on: reading or writing now is what must never happen.
Unpermitted == nac /\ Needs(op) \notin holds

\* The request itself. A way in that forwards runs the core's check; a way in
\* that does not forward serves with no check at all (the copy a RED
\* configuration plants). An export reads at once. An import takes its file
\* only once the check passes, unless a RED takes it first, and writes it in
\* the next step; a store backup waits for the node's turn, and copies or
\* purges in the next step.
Serve(e) ==
  /\ step[e] = "core"
  /\ IF e \in Forwarding /\ ~CorePasses
       THEN /\ refused' = [refused EXCEPT ![e] = TRUE]
            /\ took' = [took EXCEPT ![e] = (op = "import" /\ TakeFirst)]
            /\ step' = [step EXCEPT ![e] = "done"]
            /\ UNCHANGED <<served, illicit>>
       ELSE IF op \in {"import", "store"}
       THEN /\ took' = [took EXCEPT ![e] = (op = "import")]
            /\ step' = [step EXCEPT ![e] = "writing"]
            /\ UNCHANGED <<served, refused, illicit>>
       ELSE /\ served' = [served EXCEPT ![e] = TRUE]
            /\ illicit' = [illicit EXCEPT ![e] = Unpermitted]
            /\ step' = [step EXCEPT ![e] = "done"]
            /\ UNCHANGED <<took, refused>>
  /\ UNCHANGED <<op, nac, dev, holds, stopped, revoked>>

\* An import's write, or a store backup once it has the node's turn. It
\* checks again, unless a RED leaves the check out or the way in does not
\* forward, and stops when the permission is gone. An import writes in the
\* same step, inside the transaction it checked in; a store backup is only
\* let run, and copies or deletes in a step of its own (`Run`).
Write(e) ==
  /\ step[e] = "writing"
  /\ IF e \in Forwarding /\ Rechecks(op) /\ ~CorePasses
       THEN /\ stopped' = [stopped EXCEPT ![e] = TRUE]
            /\ step' = [step EXCEPT ![e] = "done"]
            /\ UNCHANGED <<served, illicit>>
       ELSE /\ illicit' = [illicit EXCEPT ![e] = Unpermitted]
            /\ IF op = "import"
                 THEN /\ served' = [served EXCEPT ![e] = TRUE]
                      /\ step' = [step EXCEPT ![e] = "done"]
                 ELSE /\ step' = [step EXCEPT ![e] = "approved"]
                      /\ UNCHANGED served
            /\ UNCHANGED stopped
  /\ UNCHANGED <<op, nac, dev, holds, took, refused, revoked>>

\* A store backup let run copies the store or deletes old backups, off the
\* database's workers, checking nothing more.
Run(e) ==
  /\ step[e] = "approved"
  /\ served' = [served EXCEPT ![e] = TRUE]
  /\ step' = [step EXCEPT ![e] = "done"]
  /\ UNCHANGED <<op, nac, dev, holds, took, refused, stopped, illicit, revoked>>

\* The node's admin takes the operation's permission away while an import
\* writes, or a store backup waits for its turn or runs.
Revoke ==
  /\ nac
  /\ ~revoked
  /\ Needs(op) \in holds
  /\ \E e \in Edges : step[e] \in {"writing", "approved"}
  /\ holds' = holds \ {Needs(op)}
  /\ revoked' = TRUE
  /\ UNCHANGED <<op, nac, dev, step, served, took, refused, stopped, illicit>>

\* Some way in takes its next step, or the admin revokes.
Next == (\E e \in Edges : Serve(e) \/ Write(e) \/ Run(e)) \/ Revoke

\* Every request finished stays finished.
Done == (\A e \in Edges : step[e] = "done") /\ UNCHANGED vars

Spec == Init /\ [][Next \/ Done]_vars

\* With node access control on, no way in reads or writes, or lets a store
\* backup run, for a caller who lacks the operation's own permission when it
\* was last checked.
INV_NoServeWithoutPermission ==
  \A e \in Edges : ~illicit[e]

\* With node access control off, no way in serves out of development mode.
INV_NoServeOutOfDevelopment ==
  \A e \in Edges : served[e] /\ ~nac => dev

\* An import refused took no byte of its file.
INV_RefusedTakesNothing ==
  \A e \in Edges : refused[e] => ~took[e]

\* A request the gate allows is served: with node access control on, to a
\* caller holding the operation's permission in either mode; with it off,
\* on a node in development mode.
INV_ServedWhenAllowed ==
  \A e \in Edges :
    step[e] = "done" /\ (IF nac THEN Needs(op) \in holds ELSE dev) => served[e]

\* Once every request has finished, all four ways in gave the caller the
\* same answer, unless the permission changed in between.
INV_SameAnswer ==
  (\A e \in Edges : step[e] = "done") /\ ~revoked =>
    \A e, f \in Edges : refused[e] = refused[f] /\ served[e] = served[f]
====
