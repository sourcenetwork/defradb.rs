---- MODULE NodeDevelopmentGate ----
\* The story, in plain words.
\*
\* An operator starts a node, in development mode or not: the node option
\* `development` (`defradb start --development`, the C option
\* `enable_development`, `NodeBuilder::with_development`), with or without a
\* purge handler registered (`NodeBuilder::with_purge_handler`). Callers then
\* ask the node for the operations only a development node serves: a dump, a
\* store purge, a backup import, a lens whose module is read from a file on
\* the node's disk, and a purge of node access control. They also add lenses
\* whose modules come as inline bytes, which any node takes. A backup export
\* is not among them: with node access control it needs the `backup-export`
\* permission and not development mode, and only without it does it need
\* development mode; BackupExportAccess.tla models that gate.
\* A caller comes in by one of four ways: the embedded node, the HTTP API,
\* the CLI (which calls the HTTP API, and may carry its own `--development`
\* flag) and FFI.
\*
\* Every way in forwards the request to the database (a store purge to the
\* node's gate), and the database checks the node's development option once,
\* the same for every caller. A purge has one more precondition, on every way
\* in: the node needs a purge handler to wipe the store and restart it, and
\* without one it refuses the purge in either mode.
\*
\* What must never happen:
\*   1. a node out of development mode serves one of those operations, on
\*      any way in - INV_RefusedOutOfDevelopment;
\*   2. a node in development mode refuses one of them, save a purge on a
\*      node without a handler - INV_ServedInDevelopment;
\*   3. two ways in answer the same operation differently, one serving it
\*      and another refusing it - INV_SameAnswerEverywhere;
\*   4. a lens given as inline bytes is refused - INV_InlineBytesServed;
\*   5. a node without a purge handler serves a purge - INV_NoPurgeWithoutHandler.
\*
\* The Rust code this models:
\*   crates/database/db/src/database/development.rs DB::require_development,
\*     the one check, reading DbOptions::development;
\*   crates/database/db/src/backup/dump.rs DB::print_dump;
\*   crates/entry-points/defra-node/src/purge.rs PurgeGate, reading the
\*     node's development option and its registered handler, and
\*     crates/entry-points/defra-node/src/node_builder.rs
\*     NodeBuilder::with_purge_handler;
\*   crates/database/db/src/backup/import.rs import_database_as;
\*   crates/database/db/src/definition/migration/committed_lenses.rs
\*     DB::prepare_lens, which checks only when a module names a path;
\*   crates/database/db/src/nac/mod.rs NacManager::purge, whose NacConfig
\*     dev_mode crates/entry-points/defra-node/src/node_acp.rs
\*     create_nac_manager and crates/entry-points/cli/src/commands/start/server_acp.rs
\*     Node::setup_nac_manager set from the same node option.
\*
\* Out of the model: who may ask (node access control, checked by Nac.tla),
\* the backup export's gate (BackupExportAccess.tla), and `defradb
\* server-dump`, which reads a data directory no node serves and so has
\* nobody to refuse.

EXTENDS Naturals, FiniteSets  \* comparing and counting the answers one operation got

CONSTANTS
  Mode   \* "Correct", or the one bug a RED configuration plants

\* The bugs a RED configuration can plant, one at a time.
Modes == {"Correct", "BugSkipGate", "BugOwnFlag", "BugGateInlineBytes",
         "BugPurgeWithoutHandler"}

\* Mode names a known bug or none.
ASSUME Mode \in Modes

\* The four ways a request reaches the node.
Edges == {"node", "http", "cli", "ffi"}

\* The operations only a development node serves.
Gated == {"dump", "purge", "import", "lensPath", "nacPurge"}

\* A lens whose modules all come as inline bytes: any node takes it.
Ops == Gated \cup {"lensBytes"}

\* The ways in that can ask for `op`: a purge has no FFI call, node access
\* control is purged only through FFI, the rest through every way in.
Reach(op) ==
  CASE op = "purge"    -> {"node", "http", "cli"}  \* `Node::purge_as`, `/purge`, `client purge`
    [] op = "nacPurge" -> {"ffi"}                  \* `defra_acp_nac_purge`
    [] OTHER           -> Edges                    \* everything else

\* What a way in can answer.
Answers == {"served", "refused"}

VARIABLES
  development, \* the node's development option, fixed when it starts
  handler,     \* whether a purge handler is registered, fixed at start
  ownFlag,     \* ownFlag[e]: a development flag the way in e holds of its own
  answers      \* answers[op]: every answer some way in gave to op so far

vars == <<development, handler, ownFlag, answers>>

\* Every variable holds a value of the right kind.
TypeOK ==
  /\ development \in BOOLEAN                   \* on or off
  /\ handler \in BOOLEAN                       \* a purge handler, or none
  /\ ownFlag \in [Edges -> BOOLEAN]            \* one flag per way in
  /\ answers \in [Ops -> SUBSET Answers]       \* the answers seen per operation

\* The node starts in either mode, with or without a purge handler; each way
\* in may hold a flag of its own that says anything (a CLI user's
\* `--development`, a server setting); no request has been answered yet.
Init ==
  /\ development \in BOOLEAN                   \* the operator picks the mode
  /\ handler \in BOOLEAN                       \* and whether to take a purge
  /\ ownFlag \in [Edges -> BOOLEAN]            \* any flags at all
  /\ answers = [op \in Ops |-> {}]             \* nothing answered

\* The database's check: served only in development mode.
Core == IF development THEN "served" ELSE "refused"

\* How the request for `op` through way in `e` is answered.
\* - A lens of inline bytes is served, unless BugGateInlineBytes checks it too.
\* - Any other operation is the database's check, unless BugSkipGate lets the
\*   embedded node through without it, or BugOwnFlag lets the HTTP API and the
\*   CLI decide by a flag of their own instead of the node's option.
\* - A purge is refused without a registered handler, in either mode, unless
\*   BugPurgeWithoutHandler serves it as soon as development mode allows.
Decide(e, op) ==
  IF op \notin Gated
    THEN IF Mode = "BugGateInlineBytes" THEN Core ELSE "served"   \* inline bytes
  ELSE IF op = "purge" /\ ~handler /\ Mode /= "BugPurgeWithoutHandler"
    THEN "refused"                                                \* no handler: 501
  ELSE IF Mode = "BugSkipGate" /\ e = "node"
    THEN "served"                                                 \* bug: no check
  ELSE IF Mode = "BugOwnFlag" /\ e \in {"http", "cli"}
    THEN IF ownFlag[e] THEN "served" ELSE "refused"               \* bug: own flag
  ELSE Core                                                       \* the one check

\* A caller asks for `op` through way in `e`; the answer is recorded.
Ask(e, op) ==
  /\ e \in Reach(op)                                              \* that way in has the call
  /\ answers' = [answers EXCEPT ![op] = @ \cup {Decide(e, op)}]   \* record the answer
  /\ UNCHANGED <<development, handler, ownFlag>>                  \* the mode never changes

\* Anything that can happen next: some caller asks for something.
Next == \E op \in Ops, e \in Edges : Ask(e, op)

\* The whole behaviour: start, then answer requests.
Spec == Init /\ [][Next]_vars

\* A node out of development mode never serves a development-only operation.
INV_RefusedOutOfDevelopment ==
  ~development => \A op \in Gated : "served" \notin answers[op]

\* A node in development mode never refuses a development-only operation,
\* save a purge on a node with no handler to carry it out.
INV_ServedInDevelopment ==
  development =>
    \A op \in Gated :
      (op /= "purge" \/ handler) => "refused" \notin answers[op]

\* No operation is served through one way in and refused through another.
INV_SameAnswerEverywhere ==
  \A op \in Ops : Cardinality(answers[op]) <= 1

\* A lens given as inline bytes is never refused.
INV_InlineBytesServed ==
  "refused" \notin answers["lensBytes"]

\* A node without a purge handler never serves a purge, in either mode.
INV_NoPurgeWithoutHandler ==
  handler \/ "served" \notin answers["purge"]

====
