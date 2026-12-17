/-!
The story. A node opens its pinc endpoint on a UDP port. Two kinds of host
start nodes: the `defradb start` command line, and an embedder (the
`defra-node` library or the FFI) that may run several nodes in one process.
The operator may name a port, or say nothing. Naming a port always wins,
`0` included, which asks the OS to pick one. Saying nothing gives the
command line 9171, Go DefraDB's port, so a restarted node is found where its
peers last saw it; an embedder gets `0`, so its nodes never fight over one
port.
What must never happen: a named port being replaced, or the two hosts
swapping defaults.

Rust owner: crates/entry-points/cli/src/config/sections.rs NetConfig::pinc_bind
(the command line's rule), crates/entry-points/defra-node/src/config.rs
PincConfig::default and crates/entry-points/ffi/src/node/transport.rs pinc
(the embedders' default).
-/
namespace PincBindPort

-- Who is starting the node.
inductive Host where
  -- The `defradb start` command line.
  | cli
  -- A program embedding the node: `defra-node` or the FFI.
  | embedder

-- The port Go DefraDB listens on by default.
def goPort : Nat := 9171

-- The port each host binds when the operator names none.
def defaultPort : Host → Nat
  -- The command line keeps a stable address across restarts.
  | .cli => goPort
  -- An embedder lets the OS pick, as one process may run many nodes.
  | .embedder => 0

-- The port a node binds: the named one if there is one, else the host's default.
def resolve (host : Host) (named : Option Nat) : Nat :=
  -- `getD` reads the named port, falling back to the default when none.
  named.getD (defaultPort host)

-- A port the operator names is the port bound, on either host.
theorem named_wins (host : Host) (p : Nat) : resolve host (some p) = p := by
  -- Unfold the rule: a present value is returned as it is.
  simp [resolve]

-- Naming Go's port explicitly binds it, even where the default is 0.
theorem named_go_port_kept (host : Host) : resolve host (some goPort) = 9171 := by
  -- It is `named_wins` at 9171.
  simp [resolve, goPort]

-- Naming 0 lets the OS pick, even on the command line whose default is 9171.
theorem named_zero_kept : resolve .cli (some 0) = 0 := by
  -- A named 0 is still a named port.
  simp [resolve]

-- The command line with no port binds 9171.
theorem cli_omitted : resolve .cli none = 9171 := by
  -- With nothing named, the command line's default applies.
  simp [resolve, defaultPort, goPort]

-- An embedder with no port lets the OS pick.
theorem embedder_omitted : resolve .embedder none = 0 := by
  -- With nothing named, the embedder's default applies.
  simp [resolve, defaultPort]

end PincBindPort
