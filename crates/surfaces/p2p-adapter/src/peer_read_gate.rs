//! Connects the app's peer-read validator to the p2p serving paths.

use std::sync::Arc;

use async_trait::async_trait;
use p2p::access::{PeerReadGate, PeerReadVerdict};
use schema::CollectionVersion;

/// Answers the p2p crate's questions from the database's installed
/// [`db::peer_read::PeerReadValidator`]. With no validator installed, or for a
/// collection it does not govern, it governs nothing and allows everything, so
/// what a peer receives is exactly what the other checks already allow.
pub struct DbPeerReadGate {
    db: Arc<db::DB>,
}

impl DbPeerReadGate {
    pub fn new(db: Arc<db::DB>) -> Self {
        Self { db }
    }

    /// The gate for `db`, or `None` when no validator is installed: the
    /// serving paths then make no extra call and no extra read.
    pub fn new_arc(db: Arc<db::DB>) -> Option<Arc<dyn PeerReadGate>> {
        db.peer_read_validator()?;
        Some(Arc::new(Self::new(db)))
    }

    fn validator(&self) -> Option<Arc<dyn db::peer_read::PeerReadValidator>> {
        self.db.peer_read_validator().cloned()
    }

    /// The collection of its active version, whichever of the collection's
    /// version ids or its stable collection id `id` is, so a document written
    /// under an older version of a collection is governed by that collection.
    async fn collection(&self, id: &str) -> db::Result<Option<Arc<CollectionVersion>>> {
        if let Some(collection) = self.db.find_collection_by_id(id)? {
            return Ok(Some(collection.schema_arc()));
        }
        // A block names the version that wrote it, which may have been
        // superseded since.
        let version = match self.db.get_collection_by_version_id(id)? {
            Some(collection) if collection.version_id() == id => Some(collection),
            _ => self.db.get_collection_by_version_id_full(id).await?,
        };
        let Some(version) = version else {
            return Ok(None);
        };
        Ok(Some(
            match self.db.find_collection_by_id(version.collection_id())? {
                Some(active) => active.schema_arc(),
                None => version.schema_arc(),
            },
        ))
    }

    /// The collection whose validator decides a chunk collection's answers: a
    /// chunk's blocks and keys follow its parent collection. `Err` when there is
    /// no parent collection, or it does not chunk the field the chunks name.
    async fn parent_of_chunk(
        &self,
        chunks: &CollectionVersion,
    ) -> std::result::Result<Arc<CollectionVersion>, ()> {
        let parent = db::chunk::access::parent_collection(&self.db, chunks).map_err(|_| ())?;
        Ok(parent.ok_or(())?.schema_arc())
    }

    /// The documents to ask about: the parents of a chunk that this node has
    /// merged, or `doc_id` itself. `Err` when no parent of the chunk has
    /// merged here, so the chunk has no owner.
    async fn deciding_docs(
        &self,
        collection: &CollectionVersion,
        doc_id: Option<&str>,
    ) -> std::result::Result<Option<Vec<String>>, ()> {
        let Some(doc_id) = doc_id else {
            return Ok(None);
        };
        if collection.chunk_of.is_none() {
            return Ok(Some(vec![doc_id.to_string()]));
        }
        let txn = self.db.new_txn(true).await.map_err(|_| ())?;
        let parents =
            db::chunk::access::history_parents(&self.db, &txn, collection, &[doc_id.to_string()])
                .await;
        let _ = txn.discard();
        match parents {
            Ok(parents) if !parents.is_empty() => Ok(Some(parents)),
            Ok(_) | Err(_) => Err(()),
        }
    }

    /// The verdict for one document, or for the collection when `doc_id` is
    /// `None`.
    async fn verdict(
        &self,
        validator: &Arc<dyn db::peer_read::PeerReadValidator>,
        peer_id: &str,
        collection: &CollectionVersion,
        doc_id: Option<&str>,
    ) -> PeerReadVerdict {
        match db::peer_read::may_receive(&self.db, validator, peer_id, collection, doc_id).await {
            Ok(true) => PeerReadVerdict::Allowed,
            Ok(false) => PeerReadVerdict::Refused,
            Err(error) => {
                tracing::debug!(
                    %peer_id,
                    doc_id = ?doc_id,
                    %error,
                    "peer read: validator failed, refusing"
                );
                PeerReadVerdict::Refused
            }
        }
    }

    /// One answer from one lookup: ungoverned, allowed or refused.
    async fn answer(
        &self,
        collection: db::Result<Option<Arc<CollectionVersion>>>,
        validator: Option<Arc<dyn db::peer_read::PeerReadValidator>>,
        peer_id: &str,
        doc_id: Option<&str>,
    ) -> PeerReadVerdict {
        let Some(validator) = validator else {
            return PeerReadVerdict::Ungoverned;
        };
        let collection = match collection {
            Ok(Some(collection)) => collection,
            Ok(None) => {
                tracing::debug!(
                    %peer_id,
                    doc_id = ?doc_id,
                    "peer read: collection not named here, refusing"
                );
                return PeerReadVerdict::Refused;
            }
            Err(error) => {
                tracing::debug!(
                    %peer_id,
                    doc_id = ?doc_id,
                    %error,
                    "peer read: collection lookup failed, refusing"
                );
                return PeerReadVerdict::Refused;
            }
        };
        let (collection, doc_ids) = if collection.chunk_of.is_some() {
            let parent = match self.parent_of_chunk(&collection).await {
                Ok(parent) => parent,
                Err(()) => {
                    tracing::debug!(
                        %peer_id,
                        doc_id = ?doc_id,
                        "peer read: chunk collection has no deciding parent, refusing"
                    );
                    return PeerReadVerdict::Refused;
                }
            };
            if !db::peer_read::governs(&validator, &parent) {
                return PeerReadVerdict::Ungoverned;
            }
            match self.deciding_docs(&collection, doc_id).await {
                Ok(doc_ids) => (parent, doc_ids),
                Err(()) => {
                    tracing::debug!(
                        %peer_id,
                        doc_id = ?doc_id,
                        "peer read: chunk has no merged parent, refusing"
                    );
                    return PeerReadVerdict::Refused;
                }
            }
        } else {
            if !db::peer_read::governs(&validator, &collection) {
                return PeerReadVerdict::Ungoverned;
            }
            (collection, doc_id.map(|id| vec![id.to_string()]))
        };
        let Some(doc_ids) = doc_ids else {
            return self.verdict(&validator, peer_id, &collection, None).await;
        };
        for doc_id in &doc_ids {
            if self
                .verdict(&validator, peer_id, &collection, Some(doc_id))
                .await
                == PeerReadVerdict::Allowed
            {
                return PeerReadVerdict::Allowed;
            }
        }
        PeerReadVerdict::Refused
    }
}

#[async_trait]
impl PeerReadGate for DbPeerReadGate {
    async fn governs(&self, collection_id: &str) -> bool {
        let Some(validator) = self.validator() else {
            return false;
        };
        let collection = match self.collection(collection_id).await {
            Ok(Some(collection)) => collection,
            Ok(None) | Err(_) => return true,
        };
        let collection = match collection.chunk_of.is_some() {
            true => match self.parent_of_chunk(&collection).await {
                Ok(parent) => parent,
                Err(()) => return true,
            },
            false => collection,
        };
        db::peer_read::governs(&validator, &collection)
    }

    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
    ) -> PeerReadVerdict {
        let collection = self.collection(collection_id).await;
        let validator = self.validator();
        self.answer(collection, validator, peer_id, doc_id).await
    }
}

#[cfg(test)]
#[path = "peer_read_gate_chunk_tests.rs"]
mod chunk_tests;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use regolith::sync::Atom;

    use async_trait::async_trait;
    use db::peer_read::{PeerReadRequest, PeerReadValidator};
    use p2p::access::{PeerReadGate, PeerReadVerdict};
    use schema::CollectionVersion;
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    use super::DbPeerReadGate;

    /// Answers every collection the same way and counts what it was asked.
    struct Fixed {
        governed: bool,
        allow: bool,
        governs_asked: AtomicUsize,
        may_receive_asked: AtomicUsize,
        versions: Atom<Vec<String>>,
    }

    impl Fixed {
        fn new(governed: bool, allow: bool) -> Arc<Self> {
            Arc::new(Self {
                governed,
                allow,
                governs_asked: AtomicUsize::new(0),
                may_receive_asked: AtomicUsize::new(0),
                versions: Atom::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl PeerReadValidator for Fixed {
        fn governs(&self, collection: &CollectionVersion) -> bool {
            self.governs_asked.fetch_add(1, Ordering::AcqRel);
            self.versions.rcu(|versions| {
                let mut versions = versions.clone();
                versions.push(collection.version_id.clone());
                versions
            });
            self.governed
        }

        async fn may_receive(&self, _request: &PeerReadRequest<'_>) -> db::Result<bool> {
            self.may_receive_asked.fetch_add(1, Ordering::AcqRel);
            Ok(self.allow)
        }
    }

    /// The debug lines this crate's peer-read gate emitted.
    #[derive(Clone, Default)]
    struct Lines(Arc<Atom<Vec<String>>>);

    impl Lines {
        fn all(&self) -> Vec<String> {
            self.0.load_clone()
        }
    }

    struct Recorder<'a>(&'a mut Vec<String>);

    impl Visit for Recorder<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={:?}", field.name(), value));
        }
    }

    impl Subscriber for Lines {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            *metadata.level() == Level::DEBUG && metadata.target().contains("peer_read_gate")
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut line = Vec::new();
            event.record(&mut Recorder(&mut line));
            let line = line.join(" ");
            self.0.rcu(|lines| {
                let mut lines = lines.clone();
                lines.push(line.clone());
                lines
            });
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    fn empty_db() -> Arc<db::DB> {
        Arc::new(db::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap())
    }

    /// A database holding `Users`, its first and its patched version.
    async fn patched_users() -> (Arc<db::DB>, CollectionVersion, CollectionVersion) {
        let db = empty_db();
        let context = defra_core::RequestContext::ambient();
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let first = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema_arc()
            .as_ref()
            .clone();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let second = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema_arc()
            .as_ref()
            .clone();
        assert_ne!(first.version_id, second.version_id);
        assert_eq!(first.collection_id, second.collection_id);
        (db, first, second)
    }

    #[nuclei::test]
    async fn an_unnamed_collection_refuses_when_a_validator_is_installed() {
        let db = empty_db();
        db.set_peer_read_validator(Fixed::new(true, true));
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide("peer", "no-such-collection", Some("bae-doc"))
                .await,
            PeerReadVerdict::Refused
        );
    }

    #[nuclei::test]
    async fn a_failed_lookup_refuses_and_is_traced() {
        let db = empty_db();
        db.set_peer_read_validator(Fixed::new(true, true));
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        for missing in [
            Ok(None),
            Err(db::Error::Other("storage unavailable".into())),
        ] {
            let lines = Lines::default();
            let _recording = tracing::subscriber::set_default(lines.clone());
            let verdict = gate
                .answer(missing, gate.validator(), "peer", Some("bae-doc"))
                .await;
            assert_eq!(verdict, PeerReadVerdict::Refused);
            assert!(
                lines.all().iter().any(|line| line.contains("refusing")),
                "{:?}",
                lines.all()
            );
        }
    }

    #[nuclei::test]
    async fn an_older_version_id_is_governed_by_its_collection() {
        let (db, first, second) = patched_users().await;
        let validator = Fixed::new(true, false);
        db.set_peer_read_validator(validator.clone());
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        for id in [
            first.version_id.as_str(),
            second.version_id.as_str(),
            first.collection_id.as_str(),
        ] {
            assert_eq!(
                gate.decide("peer", id, Some("bae-doc")).await,
                PeerReadVerdict::Refused,
                "{id} is governed and refused"
            );
        }
        assert_eq!(validator.governs_asked.load(Ordering::Acquire), 3);
        assert_eq!(
            validator.versions.load_clone(),
            vec![second.version_id.clone(); 3],
            "every version id resolves to the collection's active version"
        );
    }

    #[nuclei::test]
    async fn an_older_version_id_is_allowed_by_an_allowing_validator() {
        let (db, first, _second) = patched_users().await;
        db.set_peer_read_validator(Fixed::new(true, true));
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide("peer", &first.version_id, Some("bae-doc"))
                .await,
            PeerReadVerdict::Allowed
        );
    }

    #[nuclei::test]
    async fn one_lookup_gives_one_answer() {
        let (db, first, _second) = patched_users().await;
        let validator = Fixed::new(true, true);
        db.set_peer_read_validator(validator.clone());
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide("peer", &first.collection_id, Some("bae-doc"))
                .await,
            PeerReadVerdict::Allowed
        );
        assert_eq!(validator.governs_asked.load(Ordering::Acquire), 1);
        assert_eq!(validator.may_receive_asked.load(Ordering::Acquire), 1);
    }

    #[nuclei::test]
    async fn an_ungoverned_collection_is_not_asked_about_documents() {
        let (db, first, _second) = patched_users().await;
        let validator = Fixed::new(false, true);
        db.set_peer_read_validator(validator.clone());
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide("peer", &first.collection_id, Some("bae-doc"))
                .await,
            PeerReadVerdict::Ungoverned
        );
        assert_eq!(validator.governs_asked.load(Ordering::Acquire), 1);
        assert_eq!(validator.may_receive_asked.load(Ordering::Acquire), 0);
    }

    #[nuclei::test]
    async fn without_a_validator_nothing_is_governed() {
        let (db, first, _second) = patched_users().await;
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide("peer", &first.collection_id, Some("bae-doc"))
                .await,
            PeerReadVerdict::Ungoverned
        );
        assert_eq!(
            gate.decide("peer", "no-such-collection", Some("bae-doc"))
                .await,
            PeerReadVerdict::Ungoverned
        );
        assert!(DbPeerReadGate::new_arc(Arc::clone(&db)).is_none());
    }
}
