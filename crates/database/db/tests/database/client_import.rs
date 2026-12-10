//! The client API sends every write of an import through the host it is
//! given, never through a runner of its own.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use db::backup::{BackupError, DbJob, ImportHost, RunnerHost};
use db::{Client, DbClient, DbTransactionRegistry, DB};
use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryLimits, QueryRequest, QueryResponse, QueryRunner};
use storage::RegolithStore;

const USERS_SDL: &str = "type User { name: String }";

/// A database in development mode, the only one that imports, with the
/// `User` collection and a runner writing to it.
async fn users() -> (Arc<DB<RegolithStore>>, Arc<dyn QueryExecutor>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let options = db::DbOptions::new().with_development(true);
    let database = Arc::new(
        DB::open_from_arc_with_options(store, options)
            .await
            .unwrap(),
    );
    let users = database
        .add_collection(&RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();
    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(
        database.clone(),
    ));
    let runner: Arc<dyn QueryExecutor> = Arc::new(
        QueryRunner::new(db::AutoCommitFetcher::new(database.clone()), users)
            .with_mutator(mutator as Arc<dyn DocMutator>),
    );
    (database, runner)
}

/// A host that counts what it is sent and runs it on `inner`.
struct Counting {
    inner: RunnerHost,
    writes: AtomicUsize,
    jobs: AtomicUsize,
}

impl ImportHost for Counting {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.run(request)
    }

    fn on_db(&self, job: DbJob) -> MaybeBoxFuture<'_, db::Result<()>> {
        self.jobs.fetch_add(1, Ordering::SeqCst);
        self.inner.on_db(job)
    }
}

async fn user_count(runner: &Arc<dyn QueryExecutor>) -> Option<usize> {
    let names = runner
        .execute(QueryRequest::new("{ User { name } }"))
        .await
        .data
        .unwrap();
    names["User"].as_array().map(Vec::len)
}

#[test]
fn every_write_of_an_import_goes_through_the_given_host() {
    workers::block_on(async {
        let (database, runner) = users().await;
        // The client's own runner writes to another database: only the host
        // reaches this one.
        let (_, elsewhere) = users().await;
        let acp_store = Arc::new(RegolithStore::in_memory().unwrap());
        let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
            Arc::new(acp::PersistentZanzibarStore::from_store(acp_store)),
        ));
        let client = DbClient::new(
            Arc::new(DbTransactionRegistry::new(database)),
            Arc::clone(&elsewhere),
            document_acp,
            QueryLimits::default(),
        );
        let host = Counting {
            inner: RunnerHost::new(Arc::clone(&runner)),
            writes: AtomicUsize::new(0),
            jobs: AtomicUsize::new(0),
        };

        let result = client
            .import_backup(
                &RequestContext::ambient(),
                &host,
                r#"{"User": [{"name": "John"}, {"name": "Bob"}]}"#,
            )
            .await
            .unwrap();

        assert_eq!(result.documents_imported, 2);
        assert_eq!(
            host.writes.load(Ordering::SeqCst),
            1,
            "one save holds both documents"
        );
        assert_eq!(
            host.jobs.load(Ordering::SeqCst),
            2,
            "the access check and the alias registration"
        );
        assert_eq!(user_count(&runner).await, Some(2));
        assert_eq!(user_count(&elsewhere).await, Some(0));
    })
    .unwrap();
}

const FIRST: &str = "bae-11111111-1111-5111-8111-111111111111";
const SECOND: &str = "bae-22222222-2222-5222-8222-222222222222";

/// A host on `inner` that, right after the import's first save, lets another
/// writer import a document under the file ID [`SECOND`].
struct ClaimingAfterSave {
    inner: RunnerHost,
    database: Arc<DB<RegolithStore>>,
    claimed: AtomicUsize,
}

impl ImportHost for ClaimingAfterSave {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        Box::pin(async move {
            let response = self.inner.run(request).await;
            if self.claimed.fetch_add(1, Ordering::SeqCst) == 0 {
                let other = format!(r#"{{"User": [{{"_docID": "{SECOND}", "name": "Other"}}]}}"#);
                db::backup::import_database_as(
                    &RequestContext::ambient(),
                    &self.database,
                    &self.inner,
                    &other,
                )
                .await
                .unwrap();
            }
            response
        })
    }

    fn on_db(&self, job: DbJob) -> MaybeBoxFuture<'_, db::Result<()>> {
        self.inner.on_db(job)
    }
}

#[test]
fn an_id_taken_after_its_check_leaves_every_other_saved_document_its_id() {
    workers::block_on(async {
        let (database, runner) = users().await;
        let host = ClaimingAfterSave {
            inner: RunnerHost::new(Arc::clone(&runner)),
            database: database.clone(),
            claimed: AtomicUsize::new(0),
        };
        let file = format!(
            r#"{{"User": [{{"_docID": "{FIRST}", "name": "John"}}, {{"_docID": "{SECOND}", "name": "Bob"}}]}}"#
        );

        let raced =
            db::backup::import_database_as(&RequestContext::ambient(), &database, &host, &file)
                .await;
        assert!(matches!(
            raced,
            Err(db::Error::Backup(BackupError::Import(message)))
                if message == "a document with the given ID already exists"
        ));

        let again = format!(r#"{{"User": [{{"_docID": "{FIRST}", "name": "Again"}}]}}"#);
        let refused = db::backup::import_database_as(
            &RequestContext::ambient(),
            &database,
            &RunnerHost::new(Arc::clone(&runner)),
            &again,
        )
        .await;
        assert!(
            matches!(
                refused,
                Err(db::Error::Backup(BackupError::Import(message)))
                    if message == "a document with the given ID already exists"
            ),
            "John, saved in the batch whose registration lost SECOND, still answers to FIRST"
        );
    })
    .unwrap();
}
