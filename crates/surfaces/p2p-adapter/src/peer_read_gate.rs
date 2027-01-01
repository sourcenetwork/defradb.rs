//! Connects the app's peer-read validator to the p2p serving paths.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use p2p::access::{Asked, PeerReadGate, PeerReadVerdict, ReplyBudget};
use schema::CollectionVersion;

/// Answers the p2p crate's questions from the database's installed
/// [`db::peer_read::PeerReadValidator`]. With no validator installed, or for a
/// collection it does not govern, it governs nothing and allows everything, so
/// what a peer receives is exactly what the other checks already allow.
pub struct DbPeerReadGate {
    db: Arc<db::DB>,
    limit: Duration,
}

/// The asking peer gives up after 30 s, so a refusal has to reach it before
/// that.
const PEER_READ_LIMIT: Duration = Duration::from_secs(10);

impl DbPeerReadGate {
    pub fn new(db: Arc<db::DB>) -> Self {
        Self {
            db,
            limit: PEER_READ_LIMIT,
        }
    }

    #[cfg(test)]
    fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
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
    /// chunk's blocks and keys follow its parent collection. `None` when there is
    /// no parent collection, or it does not chunk the field the chunks name.
    async fn parent_of_chunk(
        &self,
        chunks: &CollectionVersion,
    ) -> db::Result<Option<Arc<CollectionVersion>>> {
        let parent = db::chunk::access::parent_collection(&self.db, chunks)?;
        Ok(parent.map(|parent| parent.schema_arc()))
    }

    /// The parents of a chunk that this node has merged: the documents to ask
    /// about. None merged here means the chunk has no owner.
    async fn parents_of_chunk_doc(
        &self,
        chunks: &CollectionVersion,
        chunk_id: &str,
    ) -> db::Result<Vec<String>> {
        let txn = self.db.new_txn(true).await?;
        let parents =
            db::chunk::access::history_parents(&self.db, &txn, chunks, &[chunk_id.to_string()])
                .await;
        let _ = txn.discard();
        parents
    }

    /// The verdict for one document, or for the collection when `doc_id` is
    /// `None`, asked at most once per reply.
    async fn verdict(
        &self,
        validator: &Arc<dyn db::peer_read::PeerReadValidator>,
        peer_id: &str,
        collection: &CollectionVersion,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        // The question is keyed by the document the validator is asked about,
        // so an old id and the current one share one answer.
        let canonical = match doc_id {
            Some(id) => match db::peer_read::canonical_doc_id(&self.db, collection, id).await {
                Ok(canonical) => canonical,
                Err(error) => {
                    tracing::debug!(
                        %peer_id,
                        doc_id = %id,
                        %error,
                        "peer read: document id lookup failed, refusing"
                    );
                    return PeerReadVerdict::Refused;
                }
            },
            None => None,
        };
        let doc = canonical.as_deref();
        let allowed = match budget.ask(peer_id, &collection.collection_id, doc) {
            Asked::Answered(allowed) => allowed,
            Asked::Within(left) => {
                let began = p2p::rt::time::Instant::now();
                let answer = workers::timeout(
                    self.limit.min(left),
                    db::peer_read::may_receive(&self.db, validator, peer_id, collection, doc),
                )
                .await;
                let allowed = match answer {
                    Ok(Ok(allowed)) => allowed,
                    Ok(Err(error)) => {
                        tracing::debug!(
                            %peer_id,
                            doc_id = ?doc,
                            %error,
                            "peer read: validator failed, refusing"
                        );
                        false
                    }
                    Err(error) => {
                        tracing::debug!(
                            %peer_id,
                            doc_id = ?doc,
                            %error,
                            "peer read: no answer from the validator, refusing"
                        );
                        false
                    }
                };
                budget.answered(&collection.collection_id, doc, began.elapsed(), allowed);
                allowed
            }
        };
        match allowed {
            true => PeerReadVerdict::Allowed,
            false => PeerReadVerdict::Refused,
        }
    }

    /// `None` when no answer came in time or no pool could be had. The inner
    /// limit ends the question itself: a job on a worker goes on after its
    /// caller has left. The outer limit leaves room for the lookups around the
    /// validator's own question.
    async fn ask<Q, T>(&self, question: Q) -> Option<T>
    where
        Q: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let limit = self.limit;
        let pool = match self.db.pool_or_default() {
            Ok(pool) => pool,
            Err(error) => {
                tracing::debug!(
                    %error,
                    "peer read: the worker pool was refused, refusing"
                );
                return None;
            }
        };
        workers::timeout_on(
            Some(&pool),
            limit * 2,
            workers::run_on(
                Some(&pool),
                workers::Target::LeastLoaded,
                move || async move { workers::timeout(limit, question).await },
            ),
        )
        .await
        .ok()
        .and_then(|inner| inner.ok())
        .and_then(|inner| inner.ok())
    }

    /// One answer from one lookup: ungoverned, allowed or refused.
    async fn answer(
        &self,
        collection: db::Result<Option<Arc<CollectionVersion>>>,
        validator: Option<Arc<dyn db::peer_read::PeerReadValidator>>,
        peer_id: &str,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        let Some(validator) = validator else {
            return PeerReadVerdict::Ungoverned;
        };
        let collection = match collection {
            Ok(Some(collection)) => collection,
            Ok(None) => {
                // A collection this node does not name is refused when a
                // validator is installed.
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
                Ok(Some(parent)) => parent,
                Ok(None) => {
                    tracing::debug!(
                        %peer_id,
                        doc_id = ?doc_id,
                        "peer read: chunk collection has no deciding parent, refusing"
                    );
                    return PeerReadVerdict::Refused;
                }
                Err(error) => {
                    tracing::debug!(
                        %peer_id,
                        doc_id = ?doc_id,
                        %error,
                        "peer read: parent collection lookup failed, refusing"
                    );
                    return PeerReadVerdict::Refused;
                }
            };
            if !db::peer_read::governs(&validator, &parent) {
                return PeerReadVerdict::Ungoverned;
            }
            let Some(chunk_id) = doc_id else {
                return self
                    .verdict(&validator, peer_id, &parent, None, budget)
                    .await;
            };
            match self.parents_of_chunk_doc(&collection, chunk_id).await {
                Ok(parents) if !parents.is_empty() => (parent, Some(parents)),
                Ok(_) => {
                    tracing::debug!(
                        %peer_id,
                        %chunk_id,
                        "peer read: chunk has no merged parent, refusing"
                    );
                    return PeerReadVerdict::Refused;
                }
                Err(error) => {
                    tracing::debug!(
                        %peer_id,
                        %chunk_id,
                        %error,
                        "peer read: parent document lookup failed, refusing"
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
            return self
                .verdict(&validator, peer_id, &collection, None, budget)
                .await;
        };
        for doc_id in &doc_ids {
            if self
                .verdict(&validator, peer_id, &collection, Some(doc_id), budget)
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
        if self.validator().is_none() {
            return false;
        }
        let gate = Self {
            db: Arc::clone(&self.db),
            limit: self.limit,
        };
        let id = collection_id.to_string();
        match self
            .ask(async move {
                let Some(validator) = gate.validator() else {
                    return false;
                };
                let collection = match gate.collection(&id).await {
                    Ok(Some(collection)) => collection,
                    Ok(None) | Err(_) => return true,
                };
                let collection = match collection.chunk_of.is_some() {
                    true => match gate.parent_of_chunk(&collection).await {
                        Ok(Some(parent)) => parent,
                        Ok(None) | Err(_) => return true,
                    },
                    false => collection,
                };
                db::peer_read::governs(&validator, &collection)
            })
            .await
        {
            Some(governed) => governed,
            None => {
                tracing::debug!(
                    collection_id = %collection_id,
                    "peer read: no answer from the validator, governed"
                );
                true
            }
        }
    }

    async fn decide(
        &self,
        peer_id: &str,
        collection_id: &str,
        doc_id: Option<&str>,
        budget: &ReplyBudget,
    ) -> PeerReadVerdict {
        if self.validator().is_none() {
            return PeerReadVerdict::Ungoverned;
        }
        let gate = Self {
            db: Arc::clone(&self.db),
            limit: self.limit,
        };
        let peer = peer_id.to_string();
        let id = collection_id.to_string();
        let doc = doc_id.map(str::to_string);
        let budget = budget.clone();
        match self
            .ask(async move {
                let collection = gate.collection(&id).await;
                let validator = gate.validator();
                gate.answer(collection, validator, &peer, doc.as_deref(), &budget)
                    .await
            })
            .await
        {
            Some(verdict) => verdict,
            None => {
                tracing::debug!(
                    %peer_id,
                    collection_id = %collection_id,
                    "peer read: no answer from the validator, refusing"
                );
                PeerReadVerdict::Refused
            }
        }
    }
}

#[cfg(test)]
#[path = "peer_read_gate_chunk_tests.rs"]
mod chunk_tests;

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread::ThreadId;
    use std::time::Duration;

    use regolith::sync::Atom;

    use async_trait::async_trait;
    use db::peer_read::{PeerReadRequest, PeerReadValidator};
    use p2p::access::{PeerReadGate, PeerReadVerdict, ReplyBudget};
    use schema::CollectionVersion;
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    use super::DbPeerReadGate;

    const DEADLINE: Duration = Duration::from_secs(30);

    /// The one-worker pool a database is placed on: a hop to a busy worker
    /// would show here as a wait that never ends.
    fn one_worker_pool() -> workers::Pool {
        workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap()
    }

    /// A database on `pool`, holding `Users`.
    fn pooled_db(pool: &workers::Pool) -> Arc<db::DB> {
        pooled_db_named(pool, "peer-read-gate-pool")
    }

    /// A database named `name` on `pool`.
    fn pooled_db_named(pool: &workers::Pool, name: &str) -> Arc<db::DB> {
        let store = storage::RegolithStore::open_with_options(
            name,
            storage::RegolithStoreOptions::memory().placed_on(pool),
        )
        .unwrap();
        Arc::new(
            db::DB::with_options(store, db::DbOptions::default().with_pool(pool.clone())).unwrap(),
        )
    }

    /// Allows everything, reads the database through the pool while it
    /// answers, and records where it was called.
    struct ReadsThroughPool {
        db: Arc<db::DB>,
        on_worker: Atom<Option<bool>>,
        thread: Atom<Option<ThreadId>>,
    }

    impl ReadsThroughPool {
        fn new(db: Arc<db::DB>) -> Arc<Self> {
            Arc::new(Self {
                db,
                on_worker: Atom::new(None),
                thread: Atom::new(None),
            })
        }

        fn on_worker(&self) -> Option<bool> {
            self.on_worker.load_clone()
        }

        fn thread(&self) -> Option<ThreadId> {
            self.thread.load_clone()
        }
    }

    #[async_trait]
    impl PeerReadValidator for ReadsThroughPool {
        fn governs(&self, _collection: &CollectionVersion) -> bool {
            true
        }

        async fn may_receive(&self, _request: &PeerReadRequest<'_>) -> db::Result<bool> {
            self.on_worker
                .rcu(|seen| seen.or(Some(workers::on_worker())));
            self.thread
                .rcu(|seen| seen.or(Some(std::thread::current().id())));
            let db = Arc::clone(&self.db);
            let pool = db.pool().cloned();
            workers::run_on(
                pool.as_ref(),
                workers::Target::LeastLoaded,
                move || async move {
                    let txn = db.new_txn(true).await?;
                    let _ = txn.discard();
                    Ok(true)
                },
            )
            .await
            .map_err(|error| db::Error::Other(error.report("peer read validator").to_string()))?
        }
    }

    /// Governs everything and never answers `may_receive`, recording when the
    /// question was asked and when the question was dropped.
    struct NeverAnswers {
        asked: Arc<AtomicBool>,
        dropped: Arc<AtomicBool>,
    }

    impl NeverAnswers {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                asked: Arc::new(AtomicBool::new(false)),
                dropped: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    /// Sets `NeverAnswers::dropped` when the question it was made in is dropped.
    struct MarkDropped(Arc<AtomicBool>);

    impl Drop for MarkDropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[async_trait]
    impl PeerReadValidator for NeverAnswers {
        fn governs(&self, _collection: &CollectionVersion) -> bool {
            true
        }

        async fn may_receive(&self, _request: &PeerReadRequest<'_>) -> db::Result<bool> {
            self.asked.store(true, Ordering::Release);
            let _dropped = MarkDropped(Arc::clone(&self.dropped));
            std::future::pending().await
        }
    }

    /// Waits, in short worker timer steps, until `flag` is set, up to `DEADLINE`.
    async fn until(flag: &AtomicBool) {
        let start = std::time::Instant::now();
        while !flag.load(Ordering::Acquire) {
            assert!(start.elapsed() < DEADLINE, "flag was never set");
            workers::delay(Duration::from_millis(1))
                .unwrap()
                .await
                .unwrap();
        }
    }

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

    /// Refuses the one document it was told to and records every document id
    /// it was asked about.
    struct RefusesDoc {
        refused: String,
        asked: Atom<Vec<Option<String>>>,
        views: Atom<Vec<bool>>,
    }

    impl RefusesDoc {
        fn new(refused: &str) -> Arc<Self> {
            Arc::new(Self {
                refused: refused.to_string(),
                asked: Atom::new(Vec::new()),
                views: Atom::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl PeerReadValidator for RefusesDoc {
        fn governs(&self, _collection: &CollectionVersion) -> bool {
            true
        }

        async fn may_receive(&self, request: &PeerReadRequest<'_>) -> db::Result<bool> {
            let doc_id = request.doc_id.map(str::to_string);
            self.asked.rcu(|asked| {
                let mut asked = asked.clone();
                asked.push(doc_id.clone());
                asked
            });
            let view = request.view.fields(&[]).await?.is_some();
            self.views.rcu(|views| {
                let mut views = views.clone();
                views.push(view);
                views
            });
            Ok(doc_id.as_deref() != Some(self.refused.as_str()))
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
    #[mantra_macros::req_test("defra.peer_read_validator.failure")]
    async fn an_unnamed_collection_refuses_when_a_validator_is_installed() {
        let db = empty_db();
        db.set_peer_read_validator(Fixed::new(true, true)).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide(
                "peer",
                "no-such-collection",
                Some("bae-doc"),
                &ReplyBudget::start()
            )
            .await,
            PeerReadVerdict::Refused
        );
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.peer_read_validator.failure")]
    async fn a_failed_lookup_refuses_and_is_traced() {
        let db = empty_db();
        db.set_peer_read_validator(Fixed::new(true, true)).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        for missing in [
            Ok(None),
            Err(db::Error::Other("storage unavailable".into())),
        ] {
            let lines = Lines::default();
            let _recording = tracing::subscriber::set_default(lines.clone());
            let verdict = gate
                .answer(
                    missing,
                    gate.validator(),
                    "peer",
                    Some("bae-doc"),
                    &ReplyBudget::start(),
                )
                .await;
            assert_eq!(verdict, PeerReadVerdict::Refused);
            assert!(
                lines.all().iter().any(|line| line.contains("refusing")),
                "{:?}",
                lines.all()
            );
        }
    }

    /// A document asked for by an old id is judged by its current id: the
    /// validator sees only the current id and refuses both questions.
    #[nuclei::test]
    #[mantra_macros::req_test("defra.peer_read_validator.old_id")]
    async fn an_old_document_id_is_judged_by_the_current_one() {
        use query::DocMutator;

        let db = empty_db();
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String }",
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let mut doc = document::Document::new(collection.schema_arc());
        doc.set("name", "migrated").unwrap();
        let created = db::AutoCommitMutator::new(Arc::clone(&db))
            .create("Users", doc)
            .await
            .unwrap();
        let current = created.doc_id.to_string();
        let alias = document::DocID::new_v0_from_seed("imported-alias").to_string();
        let txn = db.new_txn(false).await.unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            let doc_ref = db::docid::map::get_doc_ref(&systemstore, &current)
                .await
                .unwrap()
                .unwrap();
            db::docid::map::set_doc_id_alias(
                &systemstore,
                doc_ref.collection_short_id,
                doc_ref.doc_short_id,
                &alias,
            )
            .await
            .unwrap();
        }
        txn.commit().await.unwrap();

        let validator = RefusesDoc::new(&current);
        db.set_peer_read_validator(validator.clone()).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        for asked in [alias.as_str(), current.as_str()] {
            assert_eq!(
                gate.decide(
                    "peer",
                    collection.collection_id(),
                    Some(asked),
                    &ReplyBudget::start()
                )
                .await,
                PeerReadVerdict::Refused,
                "{asked} names a document its current id is refused for"
            );
        }
        assert_eq!(
            validator.asked.load_clone(),
            vec![Some(current.clone()), Some(current.clone())],
            "the validator sees only the current id"
        );
        assert_eq!(
            validator.views.load_clone(),
            vec![true, true],
            "the view finds the document for both questions"
        );
    }

    #[nuclei::test]
    async fn an_older_version_id_is_governed_by_its_collection() {
        let (db, first, second) = patched_users().await;
        let validator = Fixed::new(true, false);
        db.set_peer_read_validator(validator.clone()).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        for id in [
            first.version_id.as_str(),
            second.version_id.as_str(),
            first.collection_id.as_str(),
        ] {
            assert_eq!(
                gate.decide("peer", id, Some("bae-doc"), &ReplyBudget::start())
                    .await,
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
        db.set_peer_read_validator(Fixed::new(true, true)).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide(
                "peer",
                &first.version_id,
                Some("bae-doc"),
                &ReplyBudget::start()
            )
            .await,
            PeerReadVerdict::Allowed
        );
    }

    #[nuclei::test]
    async fn one_lookup_gives_one_answer() {
        let (db, first, _second) = patched_users().await;
        let validator = Fixed::new(true, true);
        db.set_peer_read_validator(validator.clone()).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide(
                "peer",
                &first.collection_id,
                Some("bae-doc"),
                &ReplyBudget::start()
            )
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
        db.set_peer_read_validator(validator.clone()).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide(
                "peer",
                &first.collection_id,
                Some("bae-doc"),
                &ReplyBudget::start()
            )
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
            gate.decide(
                "peer",
                &first.collection_id,
                Some("bae-doc"),
                &ReplyBudget::start()
            )
            .await,
            PeerReadVerdict::Ungoverned
        );
        assert_eq!(
            gate.decide(
                "peer",
                "no-such-collection",
                Some("bae-doc"),
                &ReplyBudget::start()
            )
            .await,
            PeerReadVerdict::Ungoverned
        );
        assert!(DbPeerReadGate::new_arc(Arc::clone(&db)).is_none());
    }

    /// Cannot decide, as when its own rules cannot be read.
    struct Fails;

    #[async_trait]
    impl PeerReadValidator for Fails {
        fn governs(&self, _collection: &CollectionVersion) -> bool {
            true
        }

        async fn may_receive(&self, _request: &PeerReadRequest<'_>) -> db::Result<bool> {
            Err(db::Error::Other("no rules".into()))
        }
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.peer_read_validator.failure")]
    async fn a_validator_that_returns_an_error_refuses() {
        let (db, first, _second) = patched_users().await;
        db.set_peer_read_validator(Arc::new(Fails)).unwrap();
        let gate = DbPeerReadGate::new(Arc::clone(&db));

        assert_eq!(
            gate.decide(
                "peer",
                &first.version_id,
                Some("bae-doc"),
                &ReplyBudget::start()
            )
            .await,
            PeerReadVerdict::Refused
        );
    }

    /// Refuses nothing, panics on every question.
    struct Panics;

    #[async_trait]
    impl PeerReadValidator for Panics {
        fn governs(&self, _collection: &CollectionVersion) -> bool {
            true
        }

        async fn may_receive(&self, _request: &PeerReadRequest<'_>) -> db::Result<bool> {
            panic!("the validator panicked");
        }
    }

    /// A database given no pool runs its validator on the process pool: one
    /// that never answers and one that panics are both refused.
    #[test]
    #[mantra_macros::req_test("defra.peer_read_validator.failure")]
    fn a_database_without_a_pool_refuses_a_silent_and_a_panicking_validator() {
        let (silent, panicking) = workers::block_on_timeout(
            async {
                let context = defra_core::RequestContext::ambient();

                let slow = empty_db();
                slow.add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = slow.get_collection("Users").unwrap().unwrap();
                slow.set_peer_read_validator(NeverAnswers::new()).unwrap();
                let gate =
                    DbPeerReadGate::new(Arc::clone(&slow)).with_limit(Duration::from_millis(50));
                let silent = gate
                    .decide(
                        "peer",
                        collection.collection_id(),
                        Some("bae-doc"),
                        &ReplyBudget::start(),
                    )
                    .await;

                let panics = empty_db();
                panics
                    .add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = panics.get_collection("Users").unwrap().unwrap();
                panics.set_peer_read_validator(Arc::new(Panics)).unwrap();
                let gate = DbPeerReadGate::new(Arc::clone(&panics));
                let panicking = gate
                    .decide(
                        "peer",
                        collection.collection_id(),
                        Some("bae-doc"),
                        &ReplyBudget::start(),
                    )
                    .await;
                (silent, panicking)
            },
            DEADLINE,
        )
        .unwrap();
        assert_eq!(silent, PeerReadVerdict::Refused);
        assert_eq!(panicking, PeerReadVerdict::Refused);
    }

    /// A validator that never answers is refused, its place on the pool freed
    /// for the next question.
    #[test]
    #[mantra_macros::req_test("defra.peer_read_validator.failure")]
    fn a_validator_that_never_answers_is_refused_and_frees_its_worker() {
        let pool = one_worker_pool();
        let (refused, allowed) = workers::block_on_timeout(
            async {
                let context = defra_core::RequestContext::ambient();
                let slow = pooled_db_named(&pool, "peer-read-gate-slow");
                slow.add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = slow.get_collection("Users").unwrap().unwrap();
                let never = NeverAnswers::new();
                slow.set_peer_read_validator(never.clone()).unwrap();
                let gate =
                    DbPeerReadGate::new(Arc::clone(&slow)).with_limit(Duration::from_millis(50));
                let refused = gate
                    .decide(
                        "peer",
                        collection.collection_id(),
                        Some("bae-doc"),
                        &ReplyBudget::start(),
                    )
                    .await;
                until(&never.dropped).await;
                assert!(
                    never.dropped.load(Ordering::Acquire),
                    "the slow question was dropped"
                );

                let allows = pooled_db_named(&pool, "peer-read-gate-allows");
                allows
                    .add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = allows.get_collection("Users").unwrap().unwrap();
                allows
                    .set_peer_read_validator(Fixed::new(true, true))
                    .unwrap();
                let gate =
                    DbPeerReadGate::new(Arc::clone(&allows)).with_limit(Duration::from_millis(50));
                let allowed = gate
                    .decide(
                        "peer",
                        collection.collection_id(),
                        Some("bae-doc"),
                        &ReplyBudget::start(),
                    )
                    .await;
                (refused, allowed)
            },
            DEADLINE,
        )
        .unwrap();
        assert_eq!(refused, PeerReadVerdict::Refused);
        assert_eq!(allowed, PeerReadVerdict::Allowed);
        pool.shutdown_blocking().unwrap();
    }

    /// A caller that goes away leaves the pool able to answer another question.
    #[test]
    fn a_caller_that_goes_away_leaves_the_pool_answering() {
        let pool = one_worker_pool();
        let allowed = workers::block_on_timeout(
            async {
                let context = defra_core::RequestContext::ambient();
                let slow = pooled_db_named(&pool, "peer-read-gate-gone");
                slow.add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = slow.get_collection("Users").unwrap().unwrap();
                let never = NeverAnswers::new();
                slow.set_peer_read_validator(never.clone()).unwrap();
                let gate =
                    DbPeerReadGate::new(Arc::clone(&slow)).with_limit(Duration::from_millis(50));
                let budget = ReplyBudget::start();
                let mut gone = Box::pin(workers::timeout_on(
                    Some(&pool),
                    Duration::from_millis(5),
                    gate.decide("peer", collection.collection_id(), Some("bae-doc"), &budget),
                ));
                let _ =
                    std::future::poll_fn(|cx| std::task::Poll::Ready(gone.as_mut().poll(cx))).await;
                until(&never.asked).await;
                drop(gone);
                until(&never.dropped).await;
                assert!(
                    never.dropped.load(Ordering::Acquire),
                    "the slow question was dropped"
                );

                let allows = pooled_db_named(&pool, "peer-read-gate-after-gone");
                allows
                    .add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = allows.get_collection("Users").unwrap().unwrap();
                allows
                    .set_peer_read_validator(Fixed::new(true, true))
                    .unwrap();
                let gate =
                    DbPeerReadGate::new(Arc::clone(&allows)).with_limit(Duration::from_millis(50));
                gate.decide(
                    "peer",
                    collection.collection_id(),
                    Some("bae-doc"),
                    &ReplyBudget::start(),
                )
                .await
            },
            DEADLINE,
        )
        .unwrap();
        assert_eq!(allowed, PeerReadVerdict::Allowed);
        pool.shutdown_blocking().unwrap();
    }

    /// The validator is app code that may run a query on the node: on a pool
    /// of one worker the question still gets its answer.
    #[test]
    fn a_validator_that_reads_through_the_pool_gets_its_answer() {
        let pool = one_worker_pool();
        let answered = workers::block_on_timeout(
            async {
                let db = pooled_db(&pool);
                let context = defra_core::RequestContext::ambient();
                db.add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = db.get_collection("Users").unwrap().unwrap();
                db.set_peer_read_validator(ReadsThroughPool::new(Arc::clone(&db)))
                    .unwrap();
                let gate = DbPeerReadGate::new(Arc::clone(&db));
                gate.decide(
                    "peer",
                    collection.collection_id(),
                    Some("bae-doc"),
                    &ReplyBudget::start(),
                )
                .await
            },
            DEADLINE,
        )
        .unwrap();
        assert_eq!(answered, PeerReadVerdict::Allowed);
        pool.shutdown_blocking().unwrap();
    }

    /// The validator is called on a database worker, not on the thread that
    /// asked.
    #[test]
    fn the_validator_runs_on_a_worker_and_not_the_callers_thread() {
        let pool = one_worker_pool();
        let caller = std::thread::current().id();
        let (answered, on_worker, ran_on) = workers::block_on_timeout(
            async {
                let db = pooled_db(&pool);
                let context = defra_core::RequestContext::ambient();
                db.add_collection(&context, "type Users { name: String }")
                    .await
                    .unwrap();
                let collection = db.get_collection("Users").unwrap().unwrap();
                let validator = ReadsThroughPool::new(Arc::clone(&db));
                db.set_peer_read_validator(validator.clone()).unwrap();
                let gate = DbPeerReadGate::new(Arc::clone(&db));
                let answered = gate
                    .decide(
                        "peer",
                        collection.collection_id(),
                        Some("bae-doc"),
                        &ReplyBudget::start(),
                    )
                    .await;
                (answered, validator.on_worker(), validator.thread())
            },
            DEADLINE,
        )
        .unwrap();
        assert_eq!(answered, PeerReadVerdict::Allowed);
        assert_eq!(on_worker, Some(true), "the validator ran on a worker");
        assert_ne!(ran_on, Some(caller), "not on the caller's thread");
        pool.shutdown_blocking().unwrap();
    }
}
