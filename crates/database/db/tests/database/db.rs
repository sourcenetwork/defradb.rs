use async_trait::async_trait;
use db::database::*;
use std::sync::Arc;
use storage::RegolithStore;

struct StubKms;

#[async_trait]
impl kms::KmsService for StubKms {
    async fn get_keys(
        &self,
        _: &kms::RequestContext,
        _: &[kms::EncryptionCid],
    ) -> kms::Result<kms::KeyResults> {
        let (r, tx) = kms::KeyResults::new(1);
        drop(tx);
        Ok(r)
    }

    async fn generate_key(
        &self,
        _: &kms::RequestContext,
        _: kms::KeyScope,
    ) -> kms::Result<(kms::EncryptionCid, [u8; 32])> {
        Err(kms::Error::Unsupported("stub"))
    }

    async fn serve_request(
        &self,
        _: kms::PeerIdentity,
        _: kms::FetchEncryptionKeyRequest,
    ) -> kms::Result<kms::FetchEncryptionKeyReply> {
        Err(kms::Error::Unsupported("stub"))
    }
}

#[test]
fn db_kms_accessor_round_trips() {
    let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    assert!(db.kms().is_none());

    let first: Arc<dyn kms::KmsService> = Arc::new(StubKms);
    db.set_kms(first);
    assert!(db.kms().is_some());

    // OnceCell: second set is silently ignored.
    let second: Arc<dyn kms::KmsService> = Arc::new(StubKms);
    db.set_kms(second);
    assert!(db.kms().is_some());
}

/// Governs nothing, allows everything.
struct AllowsAll;

#[async_trait]
impl db::peer_read::PeerReadValidator for AllowsAll {
    fn governs(&self, _collection: &schema::CollectionVersion) -> bool {
        false
    }

    async fn may_receive(&self, _request: &db::peer_read::PeerReadRequest<'_>) -> db::Result<bool> {
        Ok(true)
    }
}

/// The peer-read validator is installed once, before the peer starts; a
/// second install and a late one are errors.
#[test]
#[mantra_macros::req_test("defra.peer_read_validator.install")]
fn a_peer_read_validator_is_installed_once_before_the_peer_starts() {
    let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    db.set_peer_read_validator(Arc::new(AllowsAll)).unwrap();
    let error = db
        .set_peer_read_validator(Arc::new(AllowsAll))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("install the peer-read validator before the peer starts"),
        "{error}"
    );
    assert!(
        db.peer_read_validator().is_some(),
        "a refused second install keeps the first"
    );

    let late = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    late.mark_peer_started();
    let error = late
        .set_peer_read_validator(Arc::new(AllowsAll))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("install the peer-read validator before the peer starts"),
        "{error}"
    );
    assert!(
        late.peer_read_validator().is_none(),
        "a refused late install leaves nothing installed"
    );
}
