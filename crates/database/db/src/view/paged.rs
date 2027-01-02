//! An autocommit refresh as a paged build: each view's build starts in a new
//! generation, writes its output a page per transaction, and switches the
//! view to it in one last transaction with the refresh's action outcome.
//! Queries read the generation served before until that switch commits.

use std::sync::Arc;

use schema::CollectionVersion;
use storage::corekv::{OnCommit, Store};
use views::generation::{self, Generation};
use views::single::{single_pages, write_single_page, SourceGroup};
use views::sync::WrittenVersion;
use views::tree::{persisted_root, PersistedRoot};
use views::AbandonReason;

use super::output::BuildOutput;

use crate::database::action::ActionExecutionLease;
use crate::error::{Error, Result};

/// The key the view generation short IDs are allocated from.
const VIEW_GENERATION_SEQUENCE: &[u8] = b"s/seq/view-generation";

/// One view's build in progress: the view and the generation it fills.
#[derive(Clone)]
struct Build {
    view: CollectionVersion,
    generation: u64,
}

/// The action of `actions` that `view`'s build runs under.
fn owner<'actions>(
    actions: &'actions [ActionExecutionLease],
    view: &CollectionVersion,
) -> &'actions ActionExecutionLease {
    actions
        .iter()
        .find(|action| action.collection_id() == view.collection_id.as_str())
        .expect("claimed view has its action")
}

impl crate::database::DB {
    /// A new generation short ID; never reused.
    pub(crate) async fn allocate_view_generation(&self) -> Result<u64> {
        Ok(self
            .store()
            .allocate(VIEW_GENERATION_SEQUENCE, 1)
            .await
            .map_err(Error::Storage)?
            .start)
    }

    pub(super) async fn paged_refresh(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        targets: Arc<Vec<CollectionVersion>>,
        actions: Arc<Vec<ActionExecutionLease>>,
    ) -> Result<()> {
        let mut builds = Vec::with_capacity(targets.len());
        for view in targets.iter() {
            builds.push(Build {
                view: view.clone(),
                generation: self.allocate_view_generation().await?,
            });
        }
        let builds = Arc::new(builds);
        let built = Box::pin(self.run_builds(context, builds.clone(), actions)).await;
        match built {
            Ok(()) => Ok(()),
            Err(error) => {
                let error = self.why_abandoned(&builds, error);
                Box::pin(self.fail_builds(builds)).await;
                Err(error)
            }
        }
    }

    /// `error`, which ended the batch, naming the change of storage that
    /// abandoned a build where one did: the generation record says only that
    /// the build is gone (`defra.view.refresh`).
    fn why_abandoned(&self, builds: &[Build], error: Error) -> Error {
        let gone = match &error {
            Error::ViewAbandoned(abandoned) => match &**abandoned {
                views::Error::Abandoned {
                    view,
                    reason: AbandonReason::Activated(definition),
                } => builds.iter().find(|build| {
                    build.view.name == *view
                        && (definition.is_empty() || *definition == build.view.version_id)
                }),
                _ => None,
            },
            Error::CollectionVersionNotFound(version) => builds
                .iter()
                .find(|build| build.view.version_id == *version),
            _ => None,
        };
        let Some(gone) = gone else {
            return error;
        };
        match self.find_collection_by_id(&gone.view.collection_id) {
            Ok(Some(active))
                if active.schema().version_id == gone.view.version_id
                    && active.schema().view_storage != gone.view.view_storage =>
            {
                views::Error::Abandoned {
                    view: gone.view.name.clone(),
                    reason: AbandonReason::Storage(active.schema().view_storage),
                }
                .into()
            }
            _ => error,
        }
    }

    async fn run_builds(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        builds: Arc<Vec<Build>>,
        actions: Arc<Vec<ActionExecutionLease>>,
    ) -> Result<()> {
        Box::pin(self.start_builds(context, builds.clone(), actions.clone())).await?;
        let mut written = Vec::with_capacity(builds.len());
        for build in builds.iter() {
            written.push(Arc::new(Box::pin(self.fill_generation(build)).await?));
        }
        Box::pin(self.switch_builds(builds, written.into(), actions)).await
    }

    async fn start_builds(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        builds: Arc<Vec<Build>>,
        actions: Arc<Vec<ActionExecutionLease>>,
    ) -> Result<()> {
        let db = self.clone();
        self.transact_db_with_txn(move |txn| {
            let db = db.clone();
            let context = context.clone();
            let builds = builds.clone();
            let actions = actions.clone();
            Box::pin(async move {
                if let Some(context) = &context {
                    db.check_node_access_in_txn(
                        context,
                        txn.acpstore()?,
                        acp::nac::NodePermission::ViewRefresh,
                    )
                    .await?;
                }
                let headstore = txn.headstore()?;
                let datastore = txn.datastore()?;
                let systemstore = txn.systemstore()?;
                let held = db.held_collections(txn).await?;
                for build in builds.iter() {
                    // Fenced since it registered, the build would record a
                    // generation its switch then refuses, in place of the one
                    // the fence owes.
                    if !owner(&actions, &build.view)
                        .owns_view_refresh(&systemstore, build.view.root_id, &build.view.version_id)
                        .await?
                    {
                        return Err(Error::CollectionVersionNotFound(
                            build.view.version_id.clone(),
                        ));
                    }
                    generation::start_build(
                        &headstore,
                        build.view.root_id,
                        Generation {
                            id: build.generation,
                            version_id: build.view.version_id.clone(),
                            role: views::role::ViewRole::Maintains,
                            sources: views::eligibility::sources(&build.view, &held)?,
                        },
                    )
                    .await?;
                    views::tree::start_active(
                        &headstore,
                        &systemstore,
                        &build.view,
                        build.generation,
                    )
                    .await?;
                }
                // A switch these builds replaced has no task left to end it.
                db.sweep_view_generations_on_commit(&datastore).await?;
                Ok::<_, Error>(())
            })
        })
        .await
    }

    /// Runs the view's query on one snapshot and writes its output into the
    /// build's generation, a page per transaction. A page whose build was
    /// abandoned fails with why. Returns the versions to send once the view
    /// serves them.
    async fn fill_generation(self: &Arc<Self>, build: &Build) -> Result<Vec<WrittenVersion>> {
        match Box::pin(self.view_output(build)).await? {
            BuildOutput::Rows(rows) => {
                self.fill_rows(build, Arc::new(rows)).await?;
                Ok(Vec::new())
            }
            BuildOutput::Groups(mut groups) => {
                // In the order of the position keys and of the view-level
                // tree, so each page writes one stretch of both.
                groups.sort_by_cached_key(|group| group.grouping_id().0);
                self.fill_groups(build, Arc::new(groups)).await
            }
        }
    }

    async fn fill_rows(self: &Arc<Self>, build: &Build, rows: Arc<Vec<Vec<u8>>>) -> Result<()> {
        for page in generation::pages(&rows) {
            let rows = rows.clone();
            let build = build.clone();
            self.transact_db_with_txn(move |txn| {
                let rows = rows.clone();
                let build = build.clone();
                let page = page.clone();
                Box::pin(async move {
                    generation::write_page(
                        &txn.headstore()?,
                        &txn.datastore()?,
                        build.view.root_id,
                        &build.view.name,
                        build.generation,
                        page.start as u64,
                        &rows[page],
                    )
                    .await?;
                    Ok::<_, Error>(())
                })
            })
            .await?;
        }
        Ok(())
    }

    /// A Single view's pages: each writes its groups' view blocks and
    /// position keys. Returns the versions the pages wrote, empty when nothing
    /// here sends any.
    async fn fill_groups(
        self: &Arc<Self>,
        build: &Build,
        groups: Arc<Vec<SourceGroup>>,
    ) -> Result<Vec<WrittenVersion>> {
        let sends = self.sends_view_versions();
        let mut versions = Vec::new();
        for page in single_pages(&groups) {
            let groups = groups.clone();
            let build = build.clone();
            let written = self
                .transact_db_with_txn(move |txn| {
                    let groups = groups.clone();
                    let build = build.clone();
                    let page = page.clone();
                    Box::pin(async move {
                        Ok::<_, Error>(
                            Box::pin(write_single_page(
                                &txn.headstore()?,
                                &txn.datastore()?,
                                build.view.root_id,
                                &build.view.name,
                                build.generation,
                                &groups[page],
                            ))
                            .await?,
                        )
                    })
                })
                .await?;
            if sends {
                versions.extend(written);
            }
        }
        Ok(versions)
    }

    /// The build's output, in the form its generation was started in, whatever
    /// the view's storage was when the build was asked for
    /// (`ViewBuildStorage`'s `Write`).
    async fn view_output(self: &Arc<Self>, build: &Build) -> Result<BuildOutput> {
        let view = &build.view;
        let txn = Arc::new(self.new_txn(true).await?);
        let output = async {
            let root = persisted_root(&txn.headstore()?, view.root_id, build.generation).await?;
            let collections = self.get_all_collection_versions_with_txn(&txn).await?;
            let registered = super::ops::registered_version_ids(&txn).await?;
            Box::pin(self.build_output(
                &txn,
                view,
                &collections,
                &registered,
                self.lens_store().clone(),
                root != PersistedRoot::None,
            ))
            .await
        }
        .await;
        if let Some(txn) = Arc::into_inner(txn) {
            let _ = txn.discard();
        }
        output
    }

    /// Ends every build of a batch one of whose builds failed, since the batch
    /// switches together or not at all: each view keeps serving what it
    /// served, and none is left building with nothing running it
    /// (`proofs/tla/ViewBuildBatch.tla`). A build already switched or replaced
    /// is left as it is. A failure to record that leaves each build to be
    /// replaced by the view's next.
    async fn fail_builds(self: &Arc<Self>, builds: Arc<Vec<Build>>) {
        let result: Result<()> = self
            .transact_db_with_txn(move |txn| {
                let builds = builds.clone();
                Box::pin(async move {
                    let headstore = txn.headstore()?;
                    for build in builds.iter() {
                        generation::fail_build(&headstore, build.view.root_id, build.generation)
                            .await?;
                    }
                    Ok::<_, Error>(())
                })
            })
            .await;
        if let Err(error) = result {
            tracing::warn!(%error, "the builds of a failed view build batch could not be ended");
        }
        self.sweep_view_generations();
    }

    /// Switches every view to its built generation, fenced to the action
    /// that selected it, and settles the refresh's actions in the same commit.
    /// Once it lands, the versions each build wrote, `written` in the order of
    /// `builds`, are sent (`defra.view.sync.push.build`).
    async fn switch_builds(
        self: &Arc<Self>,
        builds: Arc<Vec<Build>>,
        written: Arc<[Arc<Vec<WrittenVersion>>]>,
        actions: Arc<Vec<ActionExecutionLease>>,
    ) -> Result<()> {
        let db = self.clone();
        let switched = self
            .transact_db_with_txn(move |txn| {
                let db = db.clone();
                let builds = builds.clone();
                let written = written.clone();
                let actions = actions.clone();
                Box::pin(async move {
                    let headstore = txn.headstore()?;
                    for build in builds.iter() {
                        let view = &build.view;
                        if !owner(&actions, view)
                            .owns_view_refresh(&txn.systemstore()?, view.root_id, &view.version_id)
                            .await?
                        {
                            return Err(Error::CollectionVersionNotFound(view.version_id.clone()));
                        }
                        generation::complete_build(
                            &headstore,
                            view.root_id,
                            &view.name,
                            build.generation,
                        )
                        .await?;
                    }
                    for action in actions.iter() {
                        db.stage_action_completion(&txn.systemstore()?, action)
                            .await?;
                    }
                    if written.iter().any(|versions| !versions.is_empty()) {
                        let db = db.clone();
                        txn.on_commit(OnCommit::Ordered(Box::new(move || {
                            for (build, versions) in builds.iter().zip(written.iter()) {
                                db.queue_view_versions(&build.view, versions.clone());
                            }
                        })))?;
                    }
                    if !actions.is_empty() {
                        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                            for action in actions.iter() {
                                db.publish_completed_action(action);
                            }
                        })))?;
                    }
                    Ok::<_, Error>(())
                })
            })
            .await;
        // Switched or abandoned, a generation is left that nothing serves.
        self.sweep_view_generations();
        switched
    }
}
