---- MODULE BackupExportAccess ----
\* The story: a caller asks a node for a backup export, a block backup of its
\* documents. The request can come in four ways: the embedded node, the HTTP
\* API (the node's own server or `defradb start`'s), the CLI (which calls
\* the HTTP API) and FFI. With node access control on, the export needs the
\* caller to hold the `backup-export` node permission, and the node need not
\* be in development mode; with it off, nobody holds permissions, and the
\* export needs the node to be in development mode instead.
\*
\* Who acts: one export request per way in. Whether node access control is
\* on, whether the node is in development mode and whether the caller holds
\* the permission are chosen up front, so the model explores every mix.
\*
\* What happens: every way in calls the core's export, which makes the one
\* check that applies (the permission with node access control on,
\* development mode with it off) before it reads any document. No way in
\* checks anything of its own: the HTTP route is `Dynamic` in the route table
\* and leaves the decision to the core.
\*
\* What must never happen: a way in reads documents for a caller who lacks
\* the permission while node access control is on; a node with node access
\* control off exports out of development mode; an export the gate allows is
\* refused; or two ways in answer the same caller differently (one refuses
\* while another exports).
\*
\* Code it models:
\*   crates/database/db/src/backup/car_export/run.rs authorize  the core's
\*     check, before the export reads anything
\*   crates/entry-points/defra-node/src/ops/backup.rs NodeOps::export_backup,
\*     crates/database/db/src/client/db_client.rs DbClient::export_backup and
\*     crates/entry-points/ffi/src/backup/export.rs defra_backup_export and
\*     crates/surfaces/http/src/handlers/backup.rs export  the ways in,
\*     which only forward to the core
\*   crates/surfaces/http/src/route_table.rs  the export route, `Dynamic`:
\*     no permission checked at the route
EXTENDS Naturals

CONSTANTS
  CoreChecks,   \* TRUE when the core's export checks the permission
  DevGate,      \* when the core asks for development mode: "WithoutNac", or a RED's "Never" or "Always"
  Forwarding    \* the ways in that call the core's export (the rest read on their own)

\* The four ways an export reaches a node.
Edges == {"node", "http", "cli", "ffi"}

ASSUME CoreChecks \in BOOLEAN
ASSUME DevGate \in {"WithoutNac", "Never", "Always"}
ASSUME Forwarding \subseteq Edges

\* Where a request is: in the core, finished.
Steps == {"core", "done"}

VARIABLES
  nac,      \* whether node access control is on
  dev,      \* whether the node is in development mode
  allowed,  \* whether the caller holds `backup-export`
  step,     \* step[e]: how far the request through way in e got
  read,     \* read[e]: the request through e read the documents
  refused   \* refused[e]: the request through e ended with `not authorized`

vars == <<nac, dev, allowed, step, read, refused>>

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ nac \in BOOLEAN
  /\ dev \in BOOLEAN
  /\ allowed \in BOOLEAN
  /\ step \in [Edges -> Steps]
  /\ read \in [Edges -> BOOLEAN]
  /\ refused \in [Edges -> BOOLEAN]

\* Node access control on or off, the node in development mode or not, the
\* caller holding the permission or not; nothing has run yet.
Init ==
  /\ nac \in BOOLEAN
  /\ dev \in BOOLEAN
  /\ allowed \in BOOLEAN
  /\ step = [e \in Edges |-> "core"]
  /\ read = [e \in Edges |-> FALSE]
  /\ refused = [e \in Edges |-> FALSE]

\* The core's check: the permission with node access control on (unless a
\* RED leaves it out), development mode with it off (or, in a RED, never or
\* always).
CorePasses ==
  /\ (nac /\ CoreChecks) => allowed
  /\ CASE DevGate = "WithoutNac" -> ~nac => dev
       [] DevGate = "Never"      -> TRUE
       [] DevGate = "Always"     -> dev

\* The export itself. A way in that forwards runs the core's check; a way in
\* that does not forward reads with no check at all (the copy a RED
\* configuration plants).
Export(e) ==
  /\ step[e] = "core"
  /\ IF e \in Forwarding /\ ~CorePasses
       THEN /\ refused' = [refused EXCEPT ![e] = TRUE]
            /\ UNCHANGED read
       ELSE /\ read' = [read EXCEPT ![e] = TRUE]
            /\ UNCHANGED refused
  /\ step' = [step EXCEPT ![e] = "done"]
  /\ UNCHANGED <<nac, dev, allowed>>

\* Some way in takes its next step.
Next == \E e \in Edges : Export(e)

\* Every request finished stays finished.
Done == (\A e \in Edges : step[e] = "done") /\ UNCHANGED vars

Spec == Init /\ [][Next \/ Done]_vars

\* With node access control on, no way in reads the documents for a caller
\* without the permission.
INV_NoReadWithoutPermission ==
  \A e \in Edges : read[e] /\ nac => allowed

\* With node access control off, no way in exports out of development mode.
INV_NoReadOutOfDevelopment ==
  \A e \in Edges : read[e] /\ ~nac => dev

\* An export the gate allows is served: with node access control on, to a
\* caller holding the permission in either mode; with it off, on a node in
\* development mode.
INV_ServedWhenAllowed ==
  \A e \in Edges :
    step[e] = "done" /\ (IF nac THEN allowed ELSE dev) => read[e]

\* Once every request has finished, all four ways in gave the caller the
\* same answer.
INV_SameAnswer ==
  (\A e \in Edges : step[e] = "done") =>
    \A e, f \in Edges : refused[e] = refused[f] /\ read[e] = read[f]
====
