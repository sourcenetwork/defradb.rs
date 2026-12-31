use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/definition/migration/document_parts.rs check_document_format, migrate_document_parts; crates/database/db/src/database/mod.rs finish_open; crates/database/db/src/collection/ops/mod.rs load_collections, load_compatible_collections; crates/database/db/src/definition/migration/format.rs check_index_format";
// Exercise the live storage contract with an injected future stamp. The
// public binary cannot create a newer layout or inspect its raw keys.
const CASE: &str = "tools/integration-test/tests/testo/node/document_format.rs a_newer_document_stamp_survives_refused_startup; crates/database/db/tests/definition/document_parts.rs newer_documents_refuse_open_before_recovery, a_newer_index_refuses_catalog_loading_before_document_repair";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Refuse newer document layouts before the first startup write",
        name: "Refuse newer document layouts before the first startup write",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "DocumentFormatGuard.future / current / older / unstamped / indexFirst",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Refuse newer document layouts before the first startup write",
        name: "INV_Open",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_DocumentFormatGuard_{Green,Red_Future,Red_Shared,Red_Empty,Red_Late,Red_Skip,Red_Current,Red_Missing,Red_Reload,Red_IndexReload,Red_Order}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
