use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, db, integration-test";

const SELECTION: &str = "crates/engine/query/src/runner/version.rs QueryRunner::execute_cid_query_with_version; crates/engine/query/src/fetcher.rs DocFetcher::get_documents_at_cid; crates/database/db/src/read/versioned.rs VersionedFetcher::get_documents_at_cid, VersionedFetcher::read_at_cid, VersionedFetcher::canonical_doc_id, VersionedFetcher::get_documents_at_collection_cid";
const SCENARIOS: &str = "tools/integration-test/tests/testo/query/simple/with_cid_owners.rs a_document_cid_matches_any_listed_owner_once, each_cid_uses_the_whole_list_in_a_transaction, a_shared_field_cid_returns_only_listed_owners, a_collection_cid_keeps_each_listed_document_once, listed_owners_do_not_admit_foreign_or_missing_blocks; crates/database/db/tests/read/versioned.rs collection_cid_doc_id_filter_accepts_an_alias";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Version CID owners",
        name: "membership / permutation / once / empty_and_omitted",
        axis: Lean,
        anchor: SELECTION,
        model_ref: "VersionCidOwners.membership / permutation / once / empty_and_omitted",
        tiers: &[Contract],
        bound_by: SCENARIOS,
    },
    Property {
        family: "Version CID owners",
        name: "INV_Pending / INV_Owners",
        axis: Tla,
        anchor: SELECTION,
        model_ref: "MC_VersionCidOwners_{Green,Red_Stall,Red_FirstOnly,Red_DropOmitted,Red_EmptyAll,Red_RawAlias,Red_Foreign,Red_Unfiltered,Red_WholeBranch,Red_FirstBranch,Red_OneShared,Red_AllShared,Red_Repeated}.cfg",
        tiers: &[Behavioral],
        bound_by: SCENARIOS,
    },
    Property {
        family: "Version CID owners",
        name: "INV_Target / INV_Commits",
        axis: Tla,
        anchor: "crates/database/db/src/read/versioned.rs VersionedFetcher::pruned_target, VersionedFetcher::is_member; crates/engine/query/src/query_parse/parser.rs parse_field_to_select",
        model_ref: "MC_VersionCidOwners_{Green,Red_ForeignPruned,Red_FirstPruned,Red_AnyPruned,Red_RawPruned,Red_NoPrunedScan,Red_HideMissing,Red_AssumePruned,Red_AllowCommits,Red_RefuseOne}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/collection/retention.rs a_pruned_target_checks_every_listed_owner; tools/integration-test/tests/testo/query/commits/with_doc_id.rs query_commits_doc_id_list_of_many, query_commits_doc_id_list_of_one; tools/integration-test/tests/testo/query/simple/with_cid_owners.rs listed_owners_do_not_admit_foreign_or_missing_blocks",
    },
];
