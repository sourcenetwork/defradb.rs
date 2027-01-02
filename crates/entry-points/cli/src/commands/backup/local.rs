//! `defradb backup import --local`: a backup restored into the store on
//! this machine, with no node running
//! (`defra.backup.car.import.local_file`).
//!
//! The store is opened for this one command, the way an offline tool opens
//! it, on the worker pool the node would start. The import is the node's own:
//! the file is pushed a piece at a time into [`db::backup::import_backup_as`]
//! and merged as it arrives, so a run cut short leaves what it merged and
//! running the command again finishes it.

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use defra_core::RequestContext;
use identity::Identity as _;
use storage::{DynStore, Store as _};

use super::{open_backup, read_chunk};
use crate::commands::start::{compaction_options, embedding_api_key, regolith_options, Node};
use crate::config::{AcpDocumentType, Config, DatastoreType};
use crate::error::{Error, Result};

/// What a store a running node holds answers an open with.
const LOCKED: &str = "database directory is already locked for read-write access";

/// Restores the backups at `files` into the store `config` names, in order, as
/// the identity `identity` names (the ambient one when it is `None`), and with
/// the keys `key_identity` and `passphrase_file` name for an encrypted file
/// (`defra.backup.car.encrypt`).
pub(crate) async fn import(
    config: &Config,
    edge: &edge::Edge,
    files: &[std::path::PathBuf],
    identity: Option<&str>,
    key_identity: Option<&Path>,
    passphrase_file: Option<&Path>,
) -> Result<()> {
    if config.datastore.store == DatastoreType::Memory {
        return Err(Error::LocalImportNeedsDisk);
    }
    if config.acp.document_type.is_vera() {
        return Err(Error::LocalImportRemoteAcp(config.acp.document_type));
    }
    // `--identity` is the caller. The node's own identity, which the import's
    // own writes run as, is the one its keyring holds, as `defradb start` runs
    // the store with it. Node access control refuses a caller holding no
    // `backup-import`, as it refuses an anonymous import over HTTP.
    let caller = match identity {
        Some(flag) => {
            let bytes = crate::commands::stored_identity::from_hex(flag)?;
            let caller =
                crate::commands::client::raw_identity_from_key_bytes("--identity", &bytes)?;
            Some(
                caller
                    .did()
                    .map_err(|error| Error::InvalidIdentity(error.to_string()))?,
            )
        }
        None => None,
    };
    let node_identity = stored_node_identity(config)?;

    let pool = storage::start_pool(config.workers.pool_config()?, Some(edge.pool_monitor()))
        .map_err(|error| Error::InvalidConfig(format!("the worker pool did not start: {error}")))?;
    let database = match open(config, edge, &pool, node_identity).await {
        Ok(database) => database,
        Err(error) => {
            let _ = pool.stop().await;
            return Err(error);
        }
    };

    // The store, and so node access control, decides before a file or a key
    // file is read (`defra.backup.car.import.local_file`,
    // `defra.backup.car.access`): a caller without `backup-import` never has a
    // path it names read, and a missing file is reported only once the import
    // would have read it.
    let mut outcome = check_may_import(&database, config, &pool, &caller).await;
    // Then the file's keys, still before a byte of the backup is read
    // (`defra.backup.car.encrypt`).
    let identities = match outcome {
        Ok(()) => {
            match db::backup::identities_for(key_identity.map(Path::to_path_buf), passphrase_file) {
                Ok(identities) => identities,
                Err(error) => {
                    outcome = Err(Error::LocalImport(error));
                    None
                }
            }
        }
        Err(_) => None,
    };
    // A chain may mix encryption (`defra.backup.car.encrypt`): its files are
    // read with the key any member names, a lone file with the strict refusal
    // of a key it does not need.
    let chain = files.len() > 1;
    for file in files {
        if outcome.is_err() {
            break;
        }
        let backup = match open_backup(file).await {
            Ok(backup) => backup,
            Err(error) => {
                outcome = Err(error);
                break;
            }
        };
        outcome = restore_as(
            &database,
            &caller,
            &backup,
            file,
            identities.as_ref(),
            chain,
        )
        .await;
        if outcome.is_err() {
            break;
        }
        println!("Backup imported from: {}", file.display());
    }
    let closed = database.close().await.map_err(Error::LocalImport);
    if let Err(error) = &closed {
        tracing::error!(%error, "the store did not close cleanly");
    }
    outcome?;
    closed?;
    Ok(())
}

/// The database over the store `config` names, opened on `pool`: the store is
/// closed on a failed open, and the pool is the caller's to stop.
async fn open(
    config: &Config,
    edge: &edge::Edge,
    pool: &workers::Pool,
    node_identity: Option<Arc<identity::RawIdentity>>,
) -> Result<Arc<db::DB>> {
    let path = config.data_path();
    let options =
        Node::encryption_options(config, regolith_options(config)?.placed_on(pool), false)?;
    let store = match storage::RegolithStore::open_with_options(&path, options) {
        Ok(backend) => Arc::new(DynStore::new(Arc::new(backend))),
        Err(error) => return Err(store_refusal(&path, error)),
    };
    let mut db_options = compaction_options(db::DbOptions::new(), &config.datastore)
        .with_max_txn_retries(config.datastore.max_txn_retries)
        .with_vector_memory_budget(config.datastore.vector_memory_budget)
        .with_max_merge_depth(config.datastore.max_merge_depth)
        .with_pool(pool.clone())
        .with_development(config.development)
        .with_embedding_url(config.embedding.url.clone())
        .with_embedding_model(config.embedding.model.clone())
        .with_embedding_api_key(embedding_api_key(config));
    if let Some(identity) = node_identity {
        db_options = db_options.with_node_identity_arc(identity);
    }
    let mut database =
        match db::DB::open_from_arc_with_options(Arc::clone(&store), db_options).await {
            Ok(database) => database,
            Err(error) => {
                // The pool first, as `DB::close` does: its workers may still
                // be writing to the store, and both teardown failures are
                // logged rather than replacing the open's own.
                if let Err(error) = pool.stop().await {
                    tracing::error!(%error, "the worker pool did not stop after a failed open");
                }
                if let Err(error) = store.close().await {
                    tracing::error!(%error, "the store did not close after a failed open");
                }
                return Err(Error::LocalImport(error));
            }
        };
    database.set_event_bus(Arc::new(events::ChannelBus::new()));
    database.set_network(edge.clone());
    Ok(Arc::new(database))
}

/// The file `backup` restored as the identity `did` names, if any: document
/// ACP and NAC were set, and the caller decided, before it was opened.
async fn restore_as(
    database: &Arc<db::DB>,
    did: &Option<identity::Did>,
    backup: &nuclei::fs::File,
    file: &Path,
    identities: Option<&db::backup::Identities>,
    chain: bool,
) -> Result<()> {
    let context = RequestContext::default().with_identity(did.as_ref().map(ToString::to_string));
    restore(&context, database, backup, file, identities, chain).await
}

/// `database`'s document ACP as `config` decides it, before NAC, which decides
/// with it.
fn set_document_acp(database: &Arc<db::DB>, config: &Config) {
    if config.acp.document_type == AcpDocumentType::Local {
        let zanzibar: Arc<dyn acp::ZanzibarStore> = Arc::new(
            acp::PersistentZanzibarStore::from_store(database.store().clone()),
        );
        database.set_dac_policies(Arc::new(db::DacPolicies::local(Arc::clone(&zanzibar))));
        database.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(zanzibar)));
    }
}

/// `database`'s node access control, loaded whatever the flags, as `defradb
/// start` loads it: a store a previous run enabled NAC on keeps it enforced.
/// `None` when the store never enabled it, which decides nothing.
async fn node_access(
    database: &Arc<db::DB>,
    config: &Config,
    pool: &workers::Pool,
    did: &Option<identity::Did>,
) -> Result<Option<Arc<dyn db::NacManagerApi>>> {
    let enable = config.acp.node_enabled_at_start();
    let mut nac_config =
        db::NacConfig::new().with_max_txn_retries(config.datastore.max_txn_retries);
    nac_config.dev_mode = config.development;
    if enable {
        nac_config = nac_config.with_enabled();
    }
    // The owner is the configured one, or else the caller, as `defradb start`
    // owns NAC with the `--identity` it starts as.
    let owner = config.acp.node_owner_did()?.or_else(|| did.clone());
    let manager: Arc<dyn db::NacManagerApi> = Arc::new(db::NacManager::new_bound(
        Arc::new(acp::PersistentZanzibarStore::from_store(
            database.store().clone(),
        )),
        nac_config,
    ));
    let on_pool = Arc::clone(&manager);
    let initializing = workers::run_on(
        Some(pool),
        workers::Target::LeastLoaded,
        move || async move {
            on_pool.initialize(owner.as_ref()).await?;
            Ok::<_, db::Error>(on_pool.status().await)
        },
    )
    .await
    .map_err(|error| nac_failure(error.to_string()))?
    .map_err(|error| nac_failure(error.to_string()))?;
    let active = enable || initializing != acp::NacStatus::NotConfigured;
    if active {
        database.set_nac_manager(Arc::clone(&manager));
    }
    check_import_writes_allowed(database, &initializing, did).await?;
    Ok(active.then_some(manager))
}

/// Refuses an import whose own writes would be refused part way, decided
/// before the import starts (`defra.backup.car.import.local_file`): with node
/// access control deciding and neither the store nor the caller holding an
/// identity, the writes run as no one; and on a store that holds no node
/// identity they run as the caller, so a caller that may import but may not
/// make the writes a file needs would be refused after its definitions were
/// merged. `initializing` is the NAC status the store settled on.
async fn check_import_writes_allowed(
    database: &Arc<db::DB>,
    initializing: &acp::NacStatus,
    did: &Option<identity::Did>,
) -> Result<()> {
    // The import's own writes run as the node, or, on a store that holds no
    // node identity, as the caller. With node access control deciding and
    // neither, they would run as no one and be refused part way, after what
    // came before them was written: refused here, before the import starts.
    if *initializing == acp::NacStatus::Enabled && database.node_did().is_none() && did.is_none() {
        return Err(Error::LocalImportNeedsIdentity);
    }
    let caller = RequestContext::default().with_identity(did.as_ref().map(ToString::to_string));
    // Who may import is the shared import's decision, the same over HTTP and
    // here: `backup-import` with node access control deciding, development
    // mode without it. Decided here so a caller lacking both that and the
    // writer's permissions is told of `backup-import`, the one the import
    // refuses it for first, rather than of a `patch-collection` it would
    // never be asked for. Without node access control deciding this allows,
    // and the import decides development mode itself.
    database
        .check_node_permissions_as(&caller, &[acp::nac::NodePermission::BackupImport])
        .await
        .map_err(Error::LocalImport)?;
    // The import's own writes are checked as `patch-collection` (a
    // collection version's activation, the collections a file adds), and, as
    // the file's records need them, `new-index`, `new-encrypted-index` and
    // `set-migration`. On a store that holds no node identity they run as the
    // caller, so a caller that may import but may not make them would be
    // refused part way, after its definitions were merged: decided here, and
    // refused before the import starts. The node's own identity holds every
    // permission, so a store that holds one decides nothing here.
    if database.node_did().is_none() {
        database
            .check_node_permissions_as(
                &caller,
                &[
                    acp::nac::NodePermission::CollectionPatch,
                    acp::nac::NodePermission::IndexCreate,
                    acp::nac::NodePermission::EncryptedIndexAdd,
                    acp::nac::NodePermission::MigrationSet,
                ],
            )
            .await
            .map_err(Error::LocalImport)?;
    }
    Ok(())
}

fn nac_failure(reason: String) -> Error {
    Error::InvalidConfig(format!("failed to initialize NAC: {reason}"))
}

/// The node identity `defradb start` would run the store with: the identity
/// the keyring holds, read and never created, since nothing but that start
/// may mint one.
fn stored_node_identity(config: &Config) -> Result<Option<Arc<identity::RawIdentity>>> {
    if config.keyring.disabled {
        return Ok(None);
    }
    let keyring = crate::commands::open_keyring(config)?;
    match keyring.get(crate::commands::start::node_identity::NODE_IDENTITY_KEY) {
        Ok(encoded) => Ok(Some(Arc::new(
            crate::commands::start::node_identity::decode(&encoded)?,
        ))),
        Err(keyring::Error::NotFound(_)) => Ok(None),
        Err(error) => Err(Error::Keyring(error.to_string())),
    }
}

/// Whether the identity `did` may import into `database`: the same decision an
/// import's first byte makes, taken before this command opens a file
/// (`defra.backup.car.import.local_file`).
async fn check_may_import(
    database: &Arc<db::DB>,
    config: &Config,
    pool: &workers::Pool,
    did: &Option<identity::Did>,
) -> Result<()> {
    set_document_acp(database, config);
    // Node access control is loaded whatever the flags, as `defradb start`
    // loads it, and the permission is decided next: the caller's
    // `backup-import` with it, and development mode without it, both before any
    // key file is opened (`defra.backup.car.access`).
    let _ = node_access(database, config, pool, did).await?;
    let context = RequestContext::default().with_identity(did.as_ref().map(ToString::to_string));
    db::backup::may(
        &context,
        database,
        acp::nac::NodePermission::BackupImport,
        db::DevelopmentOperation::BackupImport,
    )
    .await
    .map_err(Error::LocalImport)
}

/// The store a node holds is the refusal it is; any other open failure keeps
/// its own text.
fn store_refusal(path: &Path, error: storage::Error) -> Error {
    match &error {
        storage::Error::Backend(message) if message.contains(LOCKED) => {
            Error::LocalImportStoreInUse(path.to_path_buf())
        }
        storage::Error::Io(cause)
            if cause.kind() == std::io::ErrorKind::AlreadyExists
                && cause.to_string().contains(LOCKED) =>
        {
            Error::LocalImportStoreInUse(path.to_path_buf())
        }
        _ => Error::Storage(error),
    }
}

/// Pushes the open file `backup` at `file` into an import the identity acting
/// in `context` may start, and waits for it to finish.
async fn restore(
    context: &RequestContext,
    database: &Arc<db::DB>,
    backup: &nuclei::fs::File,
    file: &Path,
    identities: Option<&db::backup::Identities>,
    chain: bool,
) -> Result<()> {
    let (read, head) = backup
        .read_at_owned(Vec::with_capacity(db::backup::AGE_MAGIC.len()), 0)
        .await;
    read.map_err(|error| super::open_error(file, error))?;
    let head = &head[..head.len().min(db::backup::AGE_MAGIC.len())];
    let reading = match chain {
        true => db::backup::choose_chain(head, identities.cloned()),
        false => db::backup::choose(head, identities.cloned()),
    }?;
    // An encrypted file's key is accepted before the import turn is taken:
    // opening the decryptor unwraps the file's header, so a readable identity
    // that does not open the file is refused before anything is written to
    // the store (`defra.backup.car.encrypt`).
    let mut decrypted = match reading {
        db::backup::Reading::Plaintext => None,
        db::backup::Reading::Encrypted(identities) => {
            let mut plain = db::backup::decrypt(database.pool(), file.to_path_buf(), identities);
            plain.open().await.map_err(Error::LocalImport)?;
            Some(plain)
        }
    };
    let mut upload = db::backup::import_backup_as(context, database)
        .await
        .map_err(Error::LocalImport)?;
    match &mut decrypted {
        None => {
            let mut offset = 0u64;
            loop {
                let piece = match read_chunk(backup, &mut offset, file).await {
                    Ok(piece) => piece,
                    Err(error) => {
                        upload.abort().await;
                        return Err(error);
                    }
                };
                let Some(piece) = piece else {
                    break;
                };
                if let Err(error) = upload.push(Bytes::from(piece)).await {
                    upload.abort().await;
                    return Err(Error::LocalImport(error));
                }
            }
        }
        Some(plain) => loop {
            let next = match plain.next().await {
                Ok(next) => next,
                Err(error) => {
                    upload.abort().await;
                    return Err(Error::LocalImport(error));
                }
            };
            let Some(piece) = next else { break };
            if let Err(error) = upload.push(Bytes::from(piece)).await {
                upload.abort().await;
                return Err(Error::LocalImport(error));
            }
        },
    }
    upload.finish().await.map_err(Error::LocalImport)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.local_file")]
    fn local_import_recognizes_only_a_held_store_lock() {
        use std::io::{self, ErrorKind};

        let path = Path::new("store");
        let locked = format!("failed to open regolith: {LOCKED}: store");
        let refusal = |kind, message: &str| {
            store_refusal(path, io::Error::new(kind, message.to_owned()).into())
        };
        assert!(matches!(
            refusal(ErrorKind::AlreadyExists, &locked),
            Error::LocalImportStoreInUse(held) if held == path
        ));
        for (kind, message) in [
            (ErrorKind::AlreadyExists, "unrelated file exists"),
            (ErrorKind::PermissionDenied, locked.as_str()),
        ] {
            assert!(matches!(
                refusal(kind, message),
                Error::Storage(storage::Error::Io(cause)) if cause.kind() == kind
            ));
        }
    }

    /// Inspect the import's own providers. Opening a node after import would
    /// install fresh providers and hide a missing install in the import.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.local_file")]
    fn a_local_import_installs_the_configured_document_acp() {
        use acp::ZanzibarStore as _;
        use futures::FutureExt as _;

        workers::block_on(async {
            let edge = edge::testing::edge();
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("not-a-backup.car");
            std::fs::write(&path, b"not a backup").unwrap();
            let backup = open_backup(&path).await.unwrap();
            let mut config = Config {
                rootdir: directory.path().to_owned(),
                development: true,
                ..Config::default()
            };
            config.keyring.disabled = true;
            config.acp.document_type = AcpDocumentType::Local;
            let pool = storage::start_pool(
                config.workers.pool_config().unwrap(),
                Some(edge.pool_monitor()),
            )
            .unwrap();
            let opened = open(&config, &edge, &pool, None).await;
            if opened.is_err() {
                pool.stop().await.unwrap();
            }
            let database = opened.unwrap();
            let checked = std::panic::AssertUnwindSafe(async {
                let store = acp::PersistentZanzibarStore::from_store(database.store().clone());
                let policy = acp::Policy::new("local", "Notes").with_resource(
                    acp::Resource::new("note").with_relation(acp::Relation::direct("owner")),
                );
                let owner =
                    identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
                        .unwrap();
                store.store_policy(&policy).await.unwrap();
                store
                    .store_relationship(
                        &policy.id,
                        &acp::Relationship::with_entity("note", "one", "owner", owner.clone()),
                    )
                    .await
                    .unwrap();

                check_may_import(&database, &config, &pool, &None)
                    .await
                    .expect("a development store may import");
                let refusal = restore_as(&database, &None, &backup, &path, None, false)
                    .await
                    .expect_err("accepted a malformed backup");
                assert_eq!(refusal.to_string(), "the file is not a DefraDB backup");
                let policies = database.dac_policies().expect("local DAC policies");
                assert_eq!(
                    policies.get_local(&policy.id).await.unwrap().as_ref(),
                    Some(&policy)
                );
                let provider = database.document_acp().expect("local document ACP");
                assert!(provider.supports_transactions());
                assert_eq!(
                    provider
                        .get_doc_owner(&policy.id, "note", "one")
                        .await
                        .unwrap(),
                    Some(owner)
                );
            })
            .catch_unwind()
            .await;
            let closed = database.close().await;
            if let Err(panic) = checked {
                std::panic::resume_unwind(panic);
            }
            closed.unwrap();
        })
        .expect("the test runs");
    }

    /// A config as `defradb backup import --local` loads it, with document
    /// ACP of `document_type`: only a build with a remote provider has one.
    #[cfg(any(feature = "vera", feature = "embedded-vera"))]
    fn config(document_type: &str) -> Config {
        let mut config = Config::default();
        config.acp.document_type = document_type.parse().expect("a document ACP type");
        config
    }

    /// A store this machine keeps in memory has nothing to import into, and
    /// the refusal names it.
    #[test]
    fn a_memory_store_is_refused() {
        let mut config = Config::default();
        config.datastore.store = DatastoreType::Memory;
        let refusal = workers::block_on(import(
            &config,
            &edge::testing::edge(),
            &[std::path::PathBuf::from("x")],
            None,
            None,
            None,
        ))
        .expect("the import runs on this thread")
        .expect_err("a memory store imported");
        assert_eq!(
            refusal.to_string(),
            "a local import needs a store on disk, and this node keeps its store in memory"
        );
    }

    /// A node whose document ACP is remote refuses before anything is read:
    /// the provider the store's merges would decide by is not running.
    #[cfg(feature = "vera")]
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.local_file")]
    fn a_remote_document_acp_is_refused() {
        let refusal = workers::block_on(import(
            &config("vera"),
            &edge::testing::edge(),
            &[std::path::PathBuf::from("x")],
            None,
            None,
            None,
        ))
        .expect("the import runs on this thread")
        .expect_err("a node on remote document ACP imported");
        assert_eq!(
            refusal.to_string(),
            "a local import needs the node's document ACP to be local or none: this node's document ACP is vera"
        );
    }

    /// The embedded provider is remote too.
    #[cfg(feature = "embedded-vera")]
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.local_file")]
    fn an_embedded_remote_document_acp_is_refused() {
        let refusal = workers::block_on(import(
            &config("vera-embedded"),
            &edge::testing::edge(),
            &[std::path::PathBuf::from("x")],
            None,
            None,
            None,
        ))
        .expect("the import runs on this thread")
        .expect_err("a node on embedded remote document ACP imported");
        assert_eq!(
            refusal.to_string(),
            "a local import needs the node's document ACP to be local or none: this node's document ACP is vera-embedded"
        );
    }
}
