/-!
An operator starts a node with network settings from an earlier Rust release.
The loader discards the retired keys before checking the remaining settings.
It may discard the old iroh allowlist only when it contains no restrictions.
Current settings and unfamiliar keys must survive this step.

Rust owner: crates/entry-points/cli/src/config/removed_keys.rs, apply.
-/

namespace LegacyRustNetConfig

-- The retired settings accepted unconditionally by the loader.
def retiredKeys : List String := [
  "p2p_addresses", "pubsub_enabled", "relay_enabled", "max_msg_size",
  "max_car_size", "stream_timeout", "max_p2p_tasks", "connection_manager_low_water",
  "connection_manager_high_water", "connection_manager_grace_period_ms",
  "max_connections_per_peer", "transport", "iroh_relay_url", "iroh_relay_mode",
  "iroh_relay_urls", "iroh_discovery", "iroh_discovery_origin_domain",
  "iroh_pkarr_relay_url", "iroh_bind_port", "iroh_bind_addr", "iroh_relay_server",
  "iroh_max_concurrent_multipath_paths"
]

-- Decide whether to discard this entry. The flag means its value is an empty list.
def discard (key : String) (emptyList : Bool) : Bool :=
  -- A known retired key is removed, or the old allowlist if it is empty.
  retiredKeys.contains key || (key == "iroh_allowed_peers" && emptyList)

-- Every retired key in the table is discarded.
theorem retired_discarded (key : String) (emptyList : Bool)
    (retired : retiredKeys.contains key = true) : discard key emptyList = true := by
  -- The first branch is enough even when the value is not an empty list.
  unfold discard
  rw [retired]
  rfl

-- A key outside the table and the old allowlist is kept for strict parsing.
theorem other_keys_kept (key : String) (emptyList : Bool)
    (outside : retiredKeys.contains key = false) (different : key ≠ "iroh_allowed_peers") :
    discard key emptyList = false := by
  -- Neither branch is true.
  unfold discard
  rw [outside]
  simp [different]

-- Exactly the empty old allowlist can be discarded.
theorem allowlist_requires_empty (emptyList : Bool) :
    discard "iroh_allowed_peers" emptyList = emptyList := by
  -- The old allowlist is absent from the unconditional table.
  have outside : retiredKeys.contains "iroh_allowed_peers" = false := by decide
  -- The second branch decides the result.
  unfold discard
  rw [outside]
  rfl

end LegacyRustNetConfig
