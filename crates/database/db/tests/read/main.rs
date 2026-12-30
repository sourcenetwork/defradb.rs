//! The read path: fetchers, seeks, lens-applied reads and vector routing.
#[path = "../common/mod.rs"]
mod common;

mod autocommit_suite;
mod commits_depth_walk;
mod commits_suite;
mod counting;
mod float32_reopen;
mod historical_relation;
mod history_read;
mod index_composite_in_order;
mod index_entries_outside;
mod index_exact_match_partial;
mod index_scan_budget;
mod index_selectivity;
mod index_string_timestamp;
mod lensed_autocommit_stream_suite;
mod lensed_autocommit_suite;
mod lensed_fetcher_suite;
mod limit_pushdown;
mod lookup;
mod plan_close;
mod probe_budget;
mod routing;
mod seek;
mod snapshot_read;
mod vector;
mod versioned;

mod arrivals;

mod owner_observation;

mod update_filter_index;
mod update_page;
mod update_visibility;
