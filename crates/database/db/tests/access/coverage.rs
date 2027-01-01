//! NAC coverage audit.
//!
//! Every `NodePermission` must have a deliberate enforcement decision. This
//! test partitions all permissions into exactly five categories and asserts
//! the partition is complete and disjoint. Adding a new permission breaks this
//! test until it is categorized here — forcing a conscious NAC-coverage choice
//! rather than a silent gap.
//!
//! This is a documentation/invariant test, not a code-coverage scan: the
//! actual enforcement is exercised end-to-end by `access/context_enforcement.rs`
//! (DB-layer allow/deny) and the `integration-test` `nac`/`acp` suites.

use acp::nac::NodePermission;
use acp::nac::NodePermission::*;

/// The operation's raw DB method(s) call `check_node_access`, so even a direct
/// `DB` handle holder is gated (no bypass). Verified locations:
/// - `CollectionPatch`: gated on the raw DB methods (`create_collection`/
///   `add_collection`/`delete_collection`/`delete_collections`/
///   `delete_collection_version`/`delete_collection_versions_batch`/
///   `set_active_collection_version`/`patch_collection` in `collection_ops/` +
///   `patch/mod.rs`); `add_collection_in_txn` also gates on the registry.
///   `create_view_collections_as` is not: AddView needs only `add-view`, as
///   in Go, and its callers check that.
/// - `CollectionCreate`: the same add sites as `CollectionPatch`, through
///   `check_any_node_access_as`/`check_any_node_permission_in_txn`.
/// - `CollectionTruncate`: `truncate_collection_as` (`collection_ops/truncate/`).
/// - `DacPolicyAdd`: `add_dac_policy_as` (`access/dac/`).
/// - `NacStatus`, `NacRelationAdd`, `NacRelationDelete`: the NAC operations in
///   `access/nac_ops/`.
/// - `ActionList`: `list_actions` (`action.rs`).
/// - `ViewList`: `list_views_as` (`view/listing.rs`), on the listing's own
///   snapshot.
/// - `MigrationSet`: raw `set_migration` (`crates/database/db/src/definition/migration/set.rs`) +
///   `set_migration_in_txn` (registry).
/// - `DocumentUpdate`: `doc_mutator` create/update, `auto_commit_mutator`
///   create/update/create_many/batch. (Go uses update-document for create too.)
/// - `DocumentDelete`: `doc_mutator` delete, `auto_commit_mutator` delete/batch.
/// - `CollectionGet`: the client-facing lookups (`get_collection_by_name_as`,
///   `get_collections_as`, `has_collection_as` in `collection/ops/lookup.rs`,
///   `select.rs`), the index operations, and every request the query runner
///   (`check_nac`) or REST reads (`check_read_access`) take to the core. The
///   internal getter stays ungated, as Go's internal fetch is.
/// - `DocumentRead`: `print_dump_as`, REST reads.
/// - `BackupExport`: `export_backup_as` (`backup/car_export/`), before
///   anything is read.
/// - `BackupImport`: `import_backup_as` (`backup/car_import/`), before
///   anything is read or written.
/// - `BackupStore`: `create_store_backup_as`, `list_store_backups_as` and
///   `purge_store_backups_as` (`crates/database/db/src/backup/store.rs`),
///   before the store or the backup directory is touched.
/// - `DacStatus`: the policy reads in `access/dac/`.
/// - `SignatureVerify`: `block/verify.rs` (`check_signature_access`), before
///   any block is read.
const DB_METHOD_GATED: &[NodePermission] = &[
    CollectionPatch,
    // Adding a collection checks `create-collection` or `patch-collection` in
    // one evaluation (`defra.acp.nac_collection_scope.create`); every site
    // that gates `CollectionPatch` on an add gates it too.
    CollectionCreate,
    CollectionTruncate,
    DacPolicyAdd,
    NacStatus,
    NacRelationAdd,
    NacRelationDelete,
    ActionList,
    ViewList,
    MigrationSet,
    DocumentUpdate, // Go uses update-document for both create and update
    DocumentDelete,
    CollectionGet,
    DocumentRead,
    DacStatus,
    SignatureVerify,
    BackupExport,
    BackupImport,
    BackupStore,
];

/// Gated at a boundary that holds a DB handle (cli adapter, `TxnRegistry` txn
/// entry, or via the type-erased `db::NodeAccessChecker`), NOT on the raw DB
/// method. The underlying raw DB write may be ungated because it has an
/// internal/startup/commit/scheduler caller that must not be gated — e.g.
/// `DB::add_lens` (commit callback from `add_lens_in_txn`), `refresh_views`
/// (view-refresh scheduler), `gc_downsample_histories` (GC).
///
/// `ViewAdd`, `ViewRefresh` and `ViewGc` are gated by the db transaction
/// registry methods. The raw DB helpers remain ungated for startup and
/// scheduler callers, and every surface forwards through the gated registry.
const ADAPTER_GATED: &[NodePermission] = &[
    LensCreate, // add_lens_in_txn gates (registry); raw DB::add_lens ungated (commit caller)
    LensList,
    ViewAdd,
    ViewRefresh, // raw refresh_views ungated (scheduler caller); adapter gates
    ViewGc,      // registry gc_downsample_views_as gates; every surface forwards
    IndexCreate,
    IndexDelete,
    IndexList,
    EncryptedIndexAdd,
    EncryptedIndexDelete,
    EncryptedIndexList,
    EncryptedIndexListAll,
    DacRelationAdd,
    DacRelationDelete,
    P2pPeerConnect,
    P2pPeerDisconnect,
    P2pPeerActive,
    P2pReplicatorAdd,
    P2pReplicatorDelete,
    P2pReplicatorList,
    P2pCollectionAdd,
    P2pCollectionDelete,
    P2pCollectionList,
    P2pDocumentAdd,
    P2pDocumentDelete,
    P2pDocumentList,
    P2pPeerInfo, // the P2P adapter's `check_nac` (`p2p-adapter/src/pinc.rs`) for the peer-info reads
];

/// Authorization enforced inside `NacManager` itself, in the write it guards:
/// purge checks `is_admin`, and `disable_as`/`re_enable_as` (`nac/toggle.rs`)
/// check `NacDisable` live and `NacReEnable` in the stored relationships, as
/// Go does. A DB-layer `check_node_access` here would decide outside that
/// write, so a revocation committing first would not stop it.
const NAC_MANAGER_ENFORCED: &[NodePermission] = &[NacPurge, NacDisable, NacReEnable];

/// Asked by no operation's refusal. `DacBypass` only decides whether a read
/// skips document access control (`dac_bypass`, `canDACBypass` in Go); it
/// never refuses. `DacEnable`, `DacDisable` and `DacPurge` are named in Go's
/// NAC policy, but no operation in Go or here asks for them.
const NOT_AN_OPERATION: &[NodePermission] = &[DacBypass, DacEnable, DacDisable, DacPurge];

/// Ungated by design, mirroring Go: the merge/replication apply path and the
/// peer-driven sync ops are not `checkNodeAccess`-gated in Go (`Merge()` even
/// clears identity). Only document-level DAC applies during merge.
///
const UNGATED_BY_DESIGN: &[NodePermission] = &[
    P2pSyncDocuments,
    P2pSyncCollectionVersions,
    P2pSyncBranchableCollection,
];

fn category_of(perm: NodePermission) -> Vec<&'static str> {
    let mut found = Vec::new();
    if DB_METHOD_GATED.contains(&perm) {
        found.push("DB_METHOD_GATED");
    }
    if ADAPTER_GATED.contains(&perm) {
        found.push("ADAPTER_GATED");
    }
    if NAC_MANAGER_ENFORCED.contains(&perm) {
        found.push("NAC_MANAGER_ENFORCED");
    }
    if NOT_AN_OPERATION.contains(&perm) {
        found.push("NOT_AN_OPERATION");
    }
    if UNGATED_BY_DESIGN.contains(&perm) {
        found.push("UNGATED_BY_DESIGN");
    }
    found
}

#[test]
fn every_permission_has_exactly_one_enforcement_decision() {
    for &perm in NodePermission::all() {
        let cats = category_of(perm);
        assert_eq!(
            cats.len(),
            1,
            "permission `{perm}` must be in exactly one NAC-coverage category, found {cats:?}. \
             Add it to the appropriate list in crates/database/db/tests/access/coverage.rs."
        );
    }
}

#[test]
fn categories_account_for_all_permissions() {
    let total = DB_METHOD_GATED.len()
        + ADAPTER_GATED.len()
        + NAC_MANAGER_ENFORCED.len()
        + NOT_AN_OPERATION.len()
        + UNGATED_BY_DESIGN.len();
    assert_eq!(
        total,
        NodePermission::all().len(),
        "NAC-coverage categories must partition every NodePermission with no overlap"
    );
}
