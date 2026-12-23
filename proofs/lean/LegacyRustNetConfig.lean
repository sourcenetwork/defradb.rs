/-!
An operator starts a node with network settings from an earlier Rust release.
The loader discards the retired keys before checking the remaining settings.
On a successful load, legacy bind and allowlist keys are removed after their
values have been checked and, when needed, migrated to the current settings.
Current settings and unfamiliar keys must survive this step.

Rust owner: crates/entry-points/cli/src/config/removed_keys.rs, apply.
-/

namespace LegacyRustNetConfig

-- The retired settings accepted unconditionally by the loader.
def retiredKeys : List String := [
  "p2p_addresses", "pubsub_enabled", "relay_enabled", "max_msg_size",
  "max_car_size", "stream_timeout", "max_p2p_tasks", "connection_manager_low_water",
  "connection_manager_high_water", "connection_manager_grace_period_ms",
  "max_connections_per_peer", "resource_memory_mib", "resource_file_descriptors",
  "max_streams_per_peer", "transport", "iroh_relay_url", "iroh_relay_mode",
  "iroh_relay_urls", "iroh_discovery", "iroh_discovery_origin_domain",
  "iroh_pkarr_relay_url", "iroh_relay_server",
  "iroh_max_concurrent_multipath_paths", "iroh_network_secret",
  "iroh_public_collections", "iroh_service_role", "iroh_replicator",
  "iroh_custom_services"
]

-- These settings are removed after validation and migration, never ignored.
def migratedKeys : List String :=
  ["iroh_allowed_peers", "iroh_bind_addr", "iroh_bind_port"]

-- Which old keys are absent after normalization succeeds.
def discard (key : String) : Bool :=
  -- Ignored settings and successfully migrated settings both leave the map.
  retiredKeys.contains key || migratedKeys.contains key

-- Every retired key in the table is discarded.
theorem retired_discarded (key : String)
    (retired : retiredKeys.contains key = true) : discard key = true := by
  -- The first branch is enough, independently of migration.
  unfold discard
  rw [retired]
  rfl

-- A key in neither table survives normalization for strict parsing.
theorem other_keys_kept (key : String)
    (outside : retiredKeys.contains key = false) (unmigrated : migratedKeys.contains key = false) :
    discard key = false := by
  -- Neither branch is true.
  unfold discard
  rw [outside, unmigrated]
  rfl

-- Every successfully migrated key is absent from strict parsing's input.
theorem migrated_removed (key : String)
    (migrated : migratedKeys.contains key = true) : discard key = true := by
  -- The second branch is enough for every validated legacy value.
  unfold discard
  rw [migrated]
  cases retiredKeys.contains key <;> rfl

-- Promise: a successfully processed legacy allowlist is always removed.
theorem allowlist_removed : discard "iroh_allowed_peers" = true := by decide

-- Promise: successfully processed legacy bind address and port are removed.
theorem binds_removed :
    discard "iroh_bind_addr" = true ∧ discard "iroh_bind_port" = true := by decide

end LegacyRustNetConfig
