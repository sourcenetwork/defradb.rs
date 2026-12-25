//! Node access control, NAC coverage and enforcement.
#[path = "../common/mod.rs"]
mod common;

mod context_enforcement;
mod coverage;
mod dac_bypass_writes;
mod dac_policy;
mod external_archive;
mod external_counts;
mod external_drainer;
mod external_genesis_reader;
mod external_observation;
mod external_observation_wait;
mod external_outbox;
mod external_outbox_gate;
mod external_overlay;
mod external_owed;
mod external_prepared;
mod external_registration;
mod external_settlement;
mod external_staging;
mod external_view_cleanup;
mod external_view_generations;
mod external_view_outcome;
mod external_view_retry;
mod external_view_snapshot;
mod external_view_stale_cleanup;
mod foreign_create;
mod nac_toggle_race;
mod owed_parent;
mod registration_batch;
mod store_backup_turn;
mod view_checkpoint_failure;
mod view_outcome_delivery;
