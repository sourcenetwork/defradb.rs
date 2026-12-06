/-!
The story: three entry points start a node and each turns its own options
into the node's configuration. An embedder calls `NodeBuilder`
(`with_node_acp_owner`, `with_development`), a C caller fills
`NodeInitOptions` (`enable_node_acp`, `node_acp_owner`,
`enable_development`), and `defradb start` reads its flags
(`--node-acp-enable`, `--node-acp-owner`, `--identity`, `--development`).
The node then picks who owns node access control (NAC) when it is enabled at
startup.

What must never happen: an entry point that names an owner leaves NAC off;
a named owner is passed over for another identity (the node's own, or
`--identity`); a named owner is refused because the node holds no key for
it; NAC comes up enabled with nobody owning it; development mode is on
without anybody asking for it.

Out of scope: whether a store already set up keeps its first owner across
restarts. That is a rule about a sequence of starts, checked by the TLA+
model `NodeAcpStartupOwner.tla`.

Rust owners:
  crates/entry-points/defra-node/src/assemble.rs   nac_owner
  crates/entry-points/defra-node/src/node_builder.rs
    NodeBuilder::with_node_acp_owner, NodeBuilder::with_development
  crates/entry-points/ffi/src/node/options.rs      read
  crates/entry-points/cli/src/config/sections.rs
    AcpConfig::node_enabled_at_start, AcpConfig::node_owner_did
  crates/entry-points/cli/src/commands/start/server_acp.rs
    Node::setup_nac_manager
-/

namespace NodeAcpStartupOptions

-- A DID, as the text it is.
abbrev Did := String

-- The part of `NodeConfig` this proof is about.
structure Config where
  -- `node_acp_enabled`: turn NAC on at startup
  nacEnabled : Bool
  -- `node_acp_owner`: the DID named as the owner, if any
  nacOwner : Option Did
  -- `development`: development mode
  development : Bool

-- `NodeConfig::default()`: nothing asked for.
def Config.default : Config :=
  -- NAC off, no owner, development off
  { nacEnabled := false, nacOwner := none, development := false }

-- `NodeBuilder::with_node_acp_owner(owner)`: NAC on, owned by `owner`.
def withNodeAcpOwner (c : Config) (owner : Did) : Config :=
  -- both fields set together, the rest kept
  { c with nacEnabled := true, nacOwner := some owner }

-- `NodeBuilder::with_development(on)`: development mode as asked.
def withDevelopment (c : Config) (on : Bool) : Config :=
  -- only the development flag changes
  { c with development := on }

-- Why `nac_owner` refuses a configuration.
inductive Refusal where
  -- NAC asked for, no owner named and no node identity
  | needsIdentity
  -- NAC asked for, owned by the node identity, but no local key for it
  | needsLocalKey
  deriving DecidableEq

-- `nac_owner(enabled, explicit, node_identity_did, has_local_key)`: who owns
-- NAC at startup, `none` when NAC is not asked for.
def nacOwner (enabled : Bool) (explicit : Option Did) (nodeDid : Option Did)
    (hasLocalKey : Bool) : Except Refusal (Option Did) :=
  -- NAC not asked for: no owner
  if !enabled then .ok none
  else match explicit with
    -- a named owner is used as it is, key or no key
    | some owner => .ok (some owner)
    -- otherwise the node identity, which must exist and hold a local key
    | none => match nodeDid with
      | none => .error .needsIdentity
      | some did => if hasLocalKey then .ok (some did) else .error .needsLocalKey

-- The C options this proof is about, as the integers a C caller sets.
structure FfiOptions where
  -- `enable_node_acp`
  enableNodeAcp : Int
  -- `node_acp_owner`, already read as a non-empty string or none
  nodeAcpOwner : Option Did
  -- `enable_development`
  enableDevelopment : Int

-- `node::options::read`: the C options as the node's configuration.
def ffiConfig (o : FfiOptions) : Config :=
  -- an owner enables NAC, as `with_node_acp_owner` does
  { nacEnabled := o.enableNodeAcp != 0 || o.nodeAcpOwner.isSome
    nacOwner := o.nodeAcpOwner
    development := o.enableDevelopment != 0 }

-- The `defradb start` flags this proof is about.
structure CliFlags where
  -- `--node-acp-enable`
  nodeEnable : Bool
  -- `--node-acp-owner`, already checked to be a DID
  nodeOwner : Option Did
  -- the DID of `--identity`, if given
  userDid : Option Did
  -- `--development`
  development : Bool

-- `AcpConfig::node_enabled_at_start`: NAC is asked for by the flag or by an owner.
def cliNacEnabled (f : CliFlags) : Bool :=
  -- either one asks
  f.nodeEnable || f.nodeOwner.isSome

-- `Node::setup_nac_manager`'s owner: the named owner, else `--identity`.
def cliOwner (f : CliFlags) : Option Did :=
  -- the named owner first
  f.nodeOwner.orElse (fun _ => f.userDid)

-- Naming an owner through the builder turns NAC on and records that owner.
theorem builder_owner_enables (c : Config) (d : Did) :
    (withNodeAcpOwner c d).nacEnabled = true ∧ (withNodeAcpOwner c d).nacOwner = some d := by
  -- both fields are set by the definition
  exact ⟨rfl, rfl⟩

-- Turning development on or off through the builder does not touch NAC.
theorem development_leaves_nac (c : Config) (on : Bool) :
    (withDevelopment c on).nacEnabled = c.nacEnabled ∧
    (withDevelopment c on).nacOwner = c.nacOwner ∧
    (withDevelopment c on).development = on := by
  -- only the development field changes
  exact ⟨rfl, rfl, rfl⟩

-- A default configuration is not in development mode and asks for no NAC.
theorem default_is_off : Config.default.development = false ∧ Config.default.nacEnabled = false := by
  -- read off the default
  exact ⟨rfl, rfl⟩

-- A named owner owns NAC whatever the node's identity, and needs no key.
theorem named_owner_wins (d : Did) (nodeDid : Option Did) (hasLocalKey : Bool) :
    nacOwner true (some d) nodeDid hasLocalKey = .ok (some d) := by
  -- the explicit branch answers before the node identity is looked at
  rfl

-- NAC not asked for means no owner, whatever else is set.
theorem disabled_has_no_owner (explicit nodeDid : Option Did) (hasLocalKey : Bool) :
    nacOwner false explicit nodeDid hasLocalKey = .ok none := by
  -- the first branch answers
  rfl

-- NAC asked for never comes up with nobody owning it: either an owner, or a refusal.
theorem enabled_never_unowned (explicit nodeDid : Option Did) (hasLocalKey : Bool) :
    nacOwner true explicit nodeDid hasLocalKey ≠ .ok none := by
  -- look at every branch: each answers an owner or an error
  cases explicit <;> cases nodeDid <;> cases hasLocalKey <;> simp [nacOwner]

-- A C caller that names an owner gets NAC on, owned by that DID.
theorem ffi_owner_enables (o : FfiOptions) (d : Did) (h : o.nodeAcpOwner = some d) :
    (ffiConfig o).nacEnabled = true ∧ (ffiConfig o).nacOwner = some d := by
  -- the owner makes the `||` true, and is passed through
  simp [ffiConfig, h]

-- An all-zero C struct asks for nothing: NAC off, no owner, development off.
theorem ffi_zero_is_off :
    ffiConfig { enableNodeAcp := 0, nodeAcpOwner := none, enableDevelopment := 0 } =
      Config.default := by
  -- every field reads as its default
  rfl

-- `defradb start --node-acp-owner` turns NAC on.
theorem cli_owner_enables (f : CliFlags) (d : Did) (h : f.nodeOwner = some d) :
    cliNacEnabled f = true := by
  -- the owner makes the `||` true
  simp [cliNacEnabled, h]

-- `--node-acp-owner` takes precedence over `--identity` as the owner.
theorem cli_owner_over_identity (f : CliFlags) (d : Did) (h : f.nodeOwner = some d) :
    cliOwner f = some d := by
  -- `orElse` keeps a present first value
  simp [cliOwner, h, Option.orElse]

-- Without `--node-acp-owner` the owner is the `--identity` starting the node, as in Go.
theorem cli_identity_without_owner (f : CliFlags) (h : f.nodeOwner = none) :
    cliOwner f = f.userDid := by
  -- `orElse` falls through to the second value
  simp [cliOwner, h, Option.orElse]

end NodeAcpStartupOptions
