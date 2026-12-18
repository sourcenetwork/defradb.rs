/-!
The story: a node is started in development mode or not, with or without a
purge handler registered, and callers ask it for the operations only a
development node serves: a dump, a store purge, a lens whose module is read
from a file on the node's disk, and a purge of node access control (NAC); and
a backup export or import, or a store backup, on a node with NAC off (with
NAC on, they need the `backup-export`, `backup-import` or `backup-store`
permission instead, and the core does not ask for development mode:
`BackupAccess.tla`). They come in through the embedded node, the HTTP
API, the CLI (which may carry a `--development` flag of its own) or FFI.
Each way in forwards the request to the database, which makes one check
against the node's own option; a purge also needs the handler.

What must never happen: a node out of development mode serves one of those
operations; a node in development mode refuses one, save a purge on a node
with no handler; the answer depends on the way in or on a flag the caller
holds; a lens sent as inline bytes, which reads nothing from the node's
disk, is refused; the HTTP API answers a refusal with anything but 403
Forbidden; a purge is served without a handler; node access control is
purged on a node out of development mode.

Out of scope: who may ask (node access control, `Nac.tla`,
`BackupAccess.tla`), and the order of requests, which cannot change a
check that reads one fixed option (`NodeDevelopmentGate.tla`).

Rust owners:
  crates/database/db/src/database/development.rs
    DevelopmentOperation, DB::require_development
  crates/database/db/src/definition/migration/committed_lenses.rs
    DB::prepare_lens
  crates/entry-points/defra-node/src/purge.rs        PurgeGate
  crates/entry-points/defra-node/src/node_builder.rs with_purge_handler
  crates/database/db/src/nac/mod.rs              NacManager::purge
  crates/entry-points/defra-node/src/node_acp.rs create_nac_manager
  crates/surfaces/http/src/error.rs              http_status_from_db_error
-/

namespace NodeDevelopmentGate

-- `DevelopmentOperation`: what only a development node serves.
inductive Operation where
  -- `Dump`: the store's keys handed to a caller
  | dump
  -- `Purge`: the store wiped and the node restarted, `PurgeGate`
  | purge
  -- `BackupExport`: asked only when NAC is off
  | backupExport
  -- `BackupImport`
  | backupImport
  -- `BackupStore`: creating, listing or purging store backups, asked only
  -- when NAC is off
  | backupStore
  -- `LensFilePath`: a lens module read from a file on the node's disk
  | lensFilePath
  deriving DecidableEq

-- `DB::require_development`: `Ok` in development mode, otherwise the
-- refusal `Error::DevelopmentModeRequired(operation)`.
def requireDevelopment (development : Bool) (op : Operation) : Except Operation Unit :=
  -- the one check: the node's option, nothing else
  if development then .ok () else .error op

-- One lens module: a file path, or inline bytes when there is none.
structure Module where
  -- `LensModule::path`
  path : Option String

-- `DB::prepare_lens`: a lens naming any file path is checked; one of inline
-- bytes only is not.
def prepareLens (development : Bool) (modules : List Module) : Except Operation Unit :=
  -- `config.lenses.iter().any(|module| module.path.is_some())`
  if modules.any (fun m => m.path.isSome) then requireDevelopment development .lensFilePath
  -- inline bytes only: nothing to check
  else .ok ()

-- The ways a request reaches the node.
inductive Surface where
  -- the embedded node (`NodeBuilder`, the in-process client)
  | node
  -- the HTTP API
  | http
  -- the CLI, through the HTTP API
  | cli
  -- the C API
  | ffi

-- Why a purge is refused past the development check: the node has no purge
-- handler, `PurgeGate::handler`, to wipe the store and restart it.
inductive Refusal where
  -- `Error::DevelopmentModeRequired`
  | developmentModeRequired (op : Operation)
  -- `Error::PurgeNeedsHandler`
  | purgeNeedsHandler

-- What a way in answers: it forwards to the database. `clientFlag` is any
-- development flag the caller holds of its own, which the database never
-- reads; `handler` is whether the node registered a purge handler.
def answer (_surface : Surface) (_clientFlag : Bool) (development : Bool)
    (handler : Bool) (op : Operation) : Except Refusal Unit :=
  -- every way in asks the same check
  match requireDevelopment development op with
  -- a development refusal is the same everywhere
  | .error refused => .error (.developmentModeRequired refused)
  -- a purge also needs a handler, in either mode
  | .ok () =>
    if op = .purge && !handler then .error .purgeNeedsHandler else .ok ()

-- The part of the database's error the HTTP API maps here.
inductive DbError where
  -- `Error::DevelopmentModeRequired`
  | developmentModeRequired (op : Operation)
  -- any other error, which this proof does not map
  | other

-- `http_status_from_db_error` for a development refusal: 403 Forbidden.
def httpStatus : DbError → Option Nat
  -- every development refusal is Forbidden
  | .developmentModeRequired _ => some 403
  -- the rest is mapped elsewhere
  | .other => none

-- `NacConfig` as `create_nac_manager` and `Node::setup_nac_manager` build it.
structure NacConfig where
  -- `NacConfig::dev_mode`
  devMode : Bool

-- The NAC configuration a node builds: `dev_mode` is the node's option.
def nacConfig (development : Bool) : NacConfig :=
  -- copied from the node option, never fixed on
  { devMode := development }

-- `NacManager::purge`'s checks, past an enabled NAC: development, then admin.
def nacPurgeAllowed (c : NacConfig) (isAdmin : Bool) : Bool :=
  -- both must hold
  c.devMode && isAdmin

-- A development-only operation is served exactly when the node is in development mode.
theorem served_iff_development (d : Bool) (op : Operation) :
    requireDevelopment d op = .ok () ↔ d = true := by
  -- look at both modes
  cases d <;> simp [requireDevelopment]

-- Out of development mode the refusal names the operation that was refused.
theorem refusal_names_the_operation (op : Operation) :
    requireDevelopment false op = .error op := by
  -- the `else` branch
  rfl

-- Every way in, with any flag of its caller's own, gives the same answer,
-- the node's mode and handler being the same.
theorem same_answer_everywhere (s₁ s₂ : Surface) (f₁ f₂ d h : Bool) (op : Operation) :
    answer s₁ f₁ d h op = answer s₂ f₂ d h op := by
  -- the answer reads only the node's mode and handler
  rfl

-- A lens of inline bytes only is taken in either mode.
theorem inline_bytes_always_taken (d : Bool) (modules : List Module)
    (h : ∀ m ∈ modules, m.path = none) : prepareLens d modules = .ok () := by
  -- no module names a path, so `any` is false
  have hany : modules.any (fun m => m.path.isSome) = false := by
    -- `any` is false when every element fails the test
    simp only [List.any_eq_false]
    -- each module's path is none
    intro m hm
    -- so `isSome` is false
    simp [h m hm]
  -- the `else` branch
  simp [prepareLens, hany]

-- Out of development mode, a lens naming a file path is refused as `LensFilePath`.
theorem a_path_is_refused_out_of_development (modules : List Module)
    (h : ∃ m ∈ modules, m.path.isSome) : prepareLens false modules = .error .lensFilePath := by
  -- some module names a path, so `any` is true
  have hany : modules.any (fun m => m.path.isSome) = true := by
    -- `any` is true when one element passes the test
    simpa [List.any_eq_true] using h
  -- the check refuses
  simp [prepareLens, hany, requireDevelopment]

-- In development mode every lens is taken.
theorem development_takes_every_lens (modules : List Module) :
    prepareLens true modules = .ok () := by
  -- both branches answer `ok`
  unfold prepareLens
  -- split on whether a path is named
  split <;> rfl

-- The HTTP API answers every development refusal with 403 Forbidden.
theorem refusal_is_forbidden (op : Operation) :
    httpStatus (.developmentModeRequired op) = some 403 := by
  -- the first arm
  rfl

-- A node's NAC is in development mode exactly when the node is.
theorem nac_follows_the_node (d : Bool) : (nacConfig d).devMode = d := by
  -- copied field
  rfl

-- A node out of development mode never purges its NAC, even for an admin.
theorem no_nac_purge_out_of_development (isAdmin : Bool) :
    nacPurgeAllowed (nacConfig false) isAdmin = false := by
  -- `false && _` is false
  rfl

-- A node in development mode lets an admin purge its NAC.
theorem admin_purges_nac_in_development :
    nacPurgeAllowed (nacConfig true) true = true := by
  -- `true && true`
  rfl

-- A node in development mode serves a purge only when a handler is registered.
theorem no_purge_without_handler (s : Surface) (f : Bool) :
    answer s f true false .purge = .error .purgeNeedsHandler := by
  -- the development check passes, the handler check refuses
  simp [answer, requireDevelopment]

-- With a handler, a development node serves a purge through every way in.
theorem purge_with_handler_in_development (s : Surface) (f : Bool) :
    answer s f true true .purge = .ok () := by
  -- both checks pass
  simp [answer, requireDevelopment]

end NodeDevelopmentGate
