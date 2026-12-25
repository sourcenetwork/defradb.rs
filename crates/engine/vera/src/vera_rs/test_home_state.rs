//! The state a [`TestHome`](super::test_home::TestHome) certifies a term
//! change against: an operator policy of one key and a device list holding
//! the home's one device, with the proofs a light client reads them through.

use alloy_primitives::B256;
use commonware_glue::stateful::db::DatabaseSet as _;
use commonware_runtime::{buffer::paged::CacheRef, tokio, Runner as _, Supervisor as _};
use commonware_utils::{NZUsize, NZU16};
use vera_backend::native::{self, NativeStateSet};
use vera_modules::vera::administration::{AdministrationState, OperatorPolicy, STATE_KEY};
use vera_modules::vera::devices::{device_key, DeviceRecord, DEVICE_RECORDS_PREFIX};
use vera_permission::{ModuleId, PrefixProof, RecordProof};

pub(crate) struct HomeState {
    /// The module state root every block of a certified history carries.
    pub(crate) root: B256,
    pub(crate) policy: RecordProof,
    pub(crate) devices: PrefixProof,
    /// The operator policy's one key, which approves term changes.
    pub(crate) operator: k256::ecdsa::SigningKey,
}

impl HomeState {
    /// The state of a home whose one device is `device`.
    pub(crate) fn new(device: [u8; 32]) -> Self {
        // Commonware's storage runs on its own runtime, not the test's.
        std::thread::spawn(move || {
            let directory = tempfile::tempdir().expect("directory");
            tokio::Runner::new(tokio::Config::new().with_storage_directory(directory.path())).start(
                |context| async move {
                    let operator = k256::ecdsa::SigningKey::from_slice(&[51; 32]).expect("key");
                    let administration = AdministrationState {
                        policy: OperatorPolicy {
                            threshold: 1,
                            keys: vec![hex::encode(operator.verifying_key().to_sec1_bytes())],
                        },
                        sequence: 0,
                        membership_policy: None,
                    };
                    let record = DeviceRecord {
                        admission: 0,
                        admitted: 0,
                        removed: None,
                    };
                    let mut entries = vec![
                        (
                            STATE_KEY.to_vec(),
                            Some(borsh::to_vec(&administration).expect("policy")),
                        ),
                        (
                            device_key(&device),
                            Some(borsh::to_vec(&record).expect("device")),
                        ),
                    ];
                    entries.sort();
                    let set = NativeStateSet::init(
                        context.child("home"),
                        native::state_config("home", CacheRef::new(NZU16!(4084), NZUsize!(64))),
                        None,
                    )
                    .await;
                    let readers = set.readers();
                    let _set = set
                        .apply(
                            native::prepare(
                                NativeStateSet::new_batches(&readers)
                                    .await
                                    .expect("batches"),
                                [vec![], vec![], entries, vec![]],
                            )
                            .await
                            .expect("prepared"),
                        )
                        .await;
                    let (a, b, v, n) = futures::try_join!(
                        readers.0.read(),
                        readers.1.read(),
                        readers.2.read(),
                        readers.3.read()
                    )
                    .expect("readers");
                    let db = [&*a, &*b, &*v, &*n];
                    let root = vera_modules::module_state::combine_module_roots(&[
                        a.root().0,
                        b.root().0,
                        v.root().0,
                        n.root().0,
                    ]);
                    Self {
                        root,
                        policy: native::record_proof_at(db, root, ModuleId::Vera, STATE_KEY)
                            .await
                            .expect("policy proof"),
                        devices: native::prefix_proof_at(
                            db,
                            root,
                            ModuleId::Vera,
                            DEVICE_RECORDS_PREFIX,
                        )
                        .await
                        .expect("device proof"),
                        operator,
                    }
                },
            )
        })
        .join()
        .expect("state thread")
    }
}
