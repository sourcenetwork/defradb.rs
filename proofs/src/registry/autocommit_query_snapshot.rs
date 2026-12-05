use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Autocommit query snapshot",
        name: "INV_OneSnapshot",
        axis: Tla,
        anchor: "crates/database/db/src/txn/registry/lifecycle.rs DbTransactionRegistry::read_as; crates/engine/query/src/runner/turn.rs QueryRunner::lent; crates/database/db/src/collection/provider.rs TxnCollectionProvider::get_collection, TxnCollectionProvider::list_collections, TxnCollectionProvider::get_collection_by_version_id; crates/database/db/src/collection/loader.rs load_query_schema_by_version_id, exact_schema_wire_matches",
        model_ref: "MC_AutocommitQuerySnapshot_{Green,Red_LivePlan,Red_LiveFetch}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/txn/query_snapshot.rs a_commit_after_planning_is_invisible_to_every_scan; tools/integration-test/tests/testo/txn/query_snapshot.rs read_only_transactions_hide_later_collection_definitions, read_only_catalog_enumeration_and_version_lookup_use_the_snapshot",
    },
    Property {
        family: "Autocommit query snapshot",
        name: "INV_ValidationSnapshot",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/executor.rs QueryRunner::run_prepared",
        model_ref: "MC_AutocommitQuerySnapshot_{Green,Red_LiveValidation}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/txn/query_snapshot.rs autocommit_validates_against_its_read_turn",
    },
    Property {
        family: "Autocommit query snapshot",
        name: "readOnly_inline_definition",
        axis: Lean,
        anchor: "crates/database/db/src/collection/loader.rs load_collection_from_systemstore_impl",
        model_ref: "AutocommitQuerySnapshot (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/txn/query_snapshot.rs autocommit_reads_inline_collection_definitions",
    },
    Property {
        family: "Autocommit query snapshot",
        name: "readOnly_missing_name",
        axis: Lean,
        anchor: "crates/database/db/src/collection/provider.rs TxnCollectionProvider::get_collection",
        model_ref: "AutocommitQuerySnapshot (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/txn/query_snapshot.rs read_only_transactions_hide_later_collection_definitions",
    },
];
