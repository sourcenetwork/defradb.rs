//! PermissionFilterNode for ACP-based document filtering
//!
//! This node wraps a source node and filters out documents that the
//! identity context doesn't have permission to read.

use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;
use defra_core::thread_bounds::MaybeBoxFuture;
use futures::{stream::FuturesOrdered, FutureExt, StreamExt};
use identity::Did;
use schema::{CollectionVersion, CHUNK_HASH_FIELD, CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD};
use sync_wrapper::SyncWrapper;

use crate::access_hooks::read::app_allows;
use crate::access_hooks::AppReadCheck;
use crate::document::DocumentMapping;
use crate::error::Result;
use crate::plan::AuthorizedFunctionFieldsHandle;
use crate::planner::{index_selection::CursorSeek, Doc, ExecInfo, PlanNode};
use crate::prepared::PreparedInputMemo;
use crate::txn::AcpRegistrationProjection;

// Keep enough remote checks moving to hide latency without letting one query
// exhaust the ACP provider's connection pool.
pub(super) const MAX_IN_FLIGHT_PERMISSION_CHECKS: usize = 16;

type PermissionCheck = MaybeBoxFuture<'static, Result<(Doc, bool)>>;

/// Who reads, through which ACP, under which policy.
pub struct AcpRead {
    pub acp: Arc<dyn DocumentACP>,
    pub identity: Identity,
    /// The request's DAC bypass (`RequestContext::dac_bypass`).
    pub dac_bypass: bool,
    /// The request asked for strict access reads
    /// (`RequestContext::strict_access_reads`).
    pub strict: bool,
    pub policy_id: String,
    pub resource_name: String,
    pub collection_id: String,
    pub is_branchable: bool,
}

impl AcpRead {
    /// How `identity` reads `collection` through `acp`, or `None` when the
    /// collection has no access policy. The planner's permission filters and
    /// the scores that follow a relation (`ReadGate`) ask the question this
    /// way, so they cannot differ.
    pub fn bind(
        acp: &Arc<dyn DocumentACP>,
        identity: Option<Did>,
        dac_bypass: bool,
        strict: bool,
        collection: &CollectionVersion,
    ) -> Option<Self> {
        let policy = collection.policy.as_ref()?;
        Some(Self {
            acp: acp.clone(),
            identity: Identity::from(identity),
            dac_bypass,
            strict,
            policy_id: policy.id.clone(),
            resource_name: policy.resource_name.clone(),
            collection_id: collection.collection_id.clone(),
            is_branchable: collection.is_branchable,
        })
    }
}

#[derive(Clone)]
pub(crate) struct AcpReadCheck {
    acp: Arc<dyn DocumentACP>,
    identity: Arc<Identity>,
    dac_bypass: bool,
    strict: bool,
    policy_id: Arc<str>,
    resource_name: Arc<str>,
    collection_id: Arc<str>,
    is_branchable: bool,
    retry_inputs: Option<crate::prepared::PreparedInputMemo>,
    projection: Option<Arc<AcpRegistrationProjection>>,
}

impl AcpReadCheck {
    pub(crate) fn from_read(
        read: AcpRead,
        projection: Option<Arc<AcpRegistrationProjection>>,
        retry_inputs: Option<crate::prepared::PreparedInputMemo>,
    ) -> Self {
        Self {
            acp: read.acp,
            identity: Arc::new(read.identity),
            dac_bypass: read.dac_bypass,
            strict: read.strict,
            policy_id: Arc::from(read.policy_id),
            resource_name: Arc::from(read.resource_name),
            collection_id: Arc::from(read.collection_id),
            is_branchable: read.is_branchable,
            retry_inputs,
            projection,
        }
    }

    /// Whether the reader may read `doc_id`. A missing prepared input ends the
    /// attempt so the input can be fetched. Any other failed check is no
    /// answer: by default it denies, so the row is left out and the read goes
    /// on; a strict read fails with [`QueryError::AccessCheckUnavailable`],
    /// naming nothing about the document. A denial is an answer and only
    /// leaves the row out, in both modes (`proofs/lean/StrictAccessRule.lean`,
    /// `proofs/tla/StrictAccessRead.tla`).
    ///
    /// [`QueryError::AccessCheckUnavailable`]: crate::error::QueryError::AccessCheckUnavailable
    pub(crate) async fn allows(&self, doc_id: &str) -> Result<bool> {
        if self.identity.is_authenticated() && self.dac_bypass {
            return Ok(true);
        }
        let decision = if self.is_branchable {
            crate::txn::check_doc_read_access_with_prepared_inputs(
                self.acp.as_ref(),
                self.projection.as_deref(),
                self.identity.as_ref(),
                self.policy_id.as_ref(),
                self.resource_name.as_ref(),
                self.collection_id.as_ref(),
                true,
                doc_id,
                self.retry_inputs.as_ref(),
            )
            .await
        } else {
            crate::txn::check_doc_access_with_prepared_inputs(
                self.acp.as_ref(),
                self.projection.as_deref(),
                self.identity.as_ref(),
                DocumentPermission::Read,
                self.policy_id.as_ref(),
                self.resource_name.as_ref(),
                doc_id,
                false,
                self.retry_inputs.as_ref(),
            )
            .await
        };
        match decision {
            Ok(allowed) => Ok(allowed),
            Err(error @ crate::error::QueryError::NeedsInput(_)) => Err(error),
            Err(error) if self.strict => {
                tracing::warn!(
                    %doc_id,
                    policy_id = %self.policy_id,
                    resource_name = %self.resource_name,
                    identity = %self.identity,
                    %error,
                    "Permission check failed, failing the strict read"
                );
                Err(crate::error::QueryError::AccessCheckUnavailable {
                    retryable: matches!(error, crate::error::QueryError::AcpProviderUnavailable(_)),
                })
            }
            Err(error) => {
                tracing::warn!(
                    %doc_id,
                    policy_id = %self.policy_id,
                    resource_name = %self.resource_name,
                    identity = %self.identity,
                    %error,
                    "Permission check failed, denying access to document"
                );
                Ok(false)
            }
        }
    }
}

/// `doc` with the function fields this filter computes, if it computes any.
async fn with_computed_function_fields(
    fields: &Option<AuthorizedFunctionFieldsHandle>,
    doc: Doc,
) -> Result<Doc> {
    match fields {
        Some(fields) => fields.computed(&doc).await,
        None => Ok(doc),
    }
}

/// PermissionFilterNode filters documents based on ACP permissions.
///
/// This node wraps a source node and only yields documents that the
/// identity has read permission for. Documents created without ACP
/// (public/unregistered) pass through.
pub struct PermissionFilterNode {
    /// Source node to filter
    source: Box<dyn PlanNode>,

    /// ACP read check, when the collection has a policy.
    acp: Option<AcpReadCheck>,

    /// App read check, when an app read validator governs the collection.
    app: Option<AppReadCheck>,

    /// Set for a `@chunk` collection, whose chunks are as readable as their parent.
    chunk: Option<super::chunk_read::ChunkReadCheck>,

    /// Where a row holds a chunk's parent, text and hash, when the scan carries them.
    chunk_row: Option<[usize; 3]>,

    /// Current document
    current_doc: Doc,

    /// Document mapping from source
    document_mapping: DocumentMapping,

    /// The function fields computed for each admitted document, and where the
    /// scan put the stored fields their transforms read. None on a read that
    /// computes none, which is every collection without a policy.
    function_fields: Option<AuthorizedFunctionFieldsHandle>,

    /// Ordered checks retain source order while allowing bounded concurrency.
    /// The wrapper only supplies the `Sync` bound required by `PlanNode`;
    /// access is exclusive through `&mut self`.
    pending: SyncWrapper<FuturesOrdered<PermissionCheck>>,

    /// Whether the wrapped source has no more documents to enqueue.
    source_exhausted: bool,

    /// Documents the request may read, and the fields they carried.
    visible_docs: u64,
    visible_fields: u64,

    /// Documents the permission filter removed. Their reads are not reported.
    hidden_docs: u64,
    hidden_fields: u64,

    /// The rows this check let through, when a routed scan below it fills a
    /// page of rows that cleared the check rather than of candidates it
    /// emitted. `None` when nothing below is routed.
    accepted: Option<crate::planner::vector_routing::AcceptedRows>,
}

impl PermissionFilterNode {
    /// Create a new permission filter node, with the DAC bypass of
    /// [`defra_core::RequestContext::ambient`] until
    /// [`PermissionFilterNode::with_dac_bypass`] sets the request's.
    ///
    /// # Arguments
    /// * `source` - The source node to filter
    /// * `acp` - Document ACP for permission checks
    /// * `identity` - The identity requesting access
    /// * `policy_id` - Policy ID from the collection
    /// * `resource_name` - Resource name from the policy
    pub fn new(
        source: Box<dyn PlanNode>,
        acp: Arc<dyn DocumentACP>,
        identity: Identity,
        policy_id: impl Into<String>,
        resource_name: impl Into<String>,
    ) -> Self {
        let document_mapping = source.document_map().clone();
        Self {
            source,
            acp: Some(AcpReadCheck {
                acp,
                identity: Arc::new(identity),
                dac_bypass: defra_core::RequestContext::ambient().dac_bypass(),
                strict: false,
                policy_id: Arc::from(policy_id.into()),
                resource_name: Arc::from(resource_name.into()),
                collection_id: Arc::from(""),
                is_branchable: false,
                retry_inputs: None,
                projection: None,
            }),
            app: None,
            chunk: None,
            chunk_row: None,
            current_doc: Doc::default(),
            document_mapping,
            function_fields: None,
            pending: SyncWrapper::new(FuturesOrdered::new()),
            source_exhausted: false,
            visible_docs: 0,
            visible_fields: 0,
            hidden_docs: 0,
            hidden_fields: 0,
            accepted: None,
        }
    }

    /// Create from an optional DID for backward compatibility.
    pub fn from_optional_did(
        source: Box<dyn PlanNode>,
        acp: Arc<dyn DocumentACP>,
        did: Option<Did>,
        policy_id: impl Into<String>,
        resource_name: impl Into<String>,
    ) -> Self {
        Self::new(source, acp, Identity::from(did), policy_id, resource_name)
    }

    /// Let an authenticated reader see every document when the request's node
    /// access grants it `bypass-dac` (`RequestContext::dac_bypass`).
    pub fn with_dac_bypass(mut self, bypass: bool) -> Self {
        if let Some(acp) = &mut self.acp {
            acp.dac_bypass = bypass;
        }
        self
    }

    /// Fail the read on a document whose access check could not be answered,
    /// instead of leaving the row out (`RequestContext::strict_access_reads`).
    pub fn with_strict_access(mut self, strict: bool) -> Self {
        if let Some(acp) = &mut self.acp {
            acp.strict = strict;
        }
        self
    }

    /// A filter that applies only an app read check.
    pub fn app_only(source: Box<dyn PlanNode>, app: AppReadCheck) -> Self {
        Self::without_acp(source, Some(app))
    }

    fn without_acp(source: Box<dyn PlanNode>, app: Option<AppReadCheck>) -> Self {
        let document_mapping = source.document_map().clone();
        Self {
            source,
            acp: None,
            app,
            chunk: None,
            chunk_row: None,
            current_doc: Doc::default(),
            document_mapping,
            function_fields: None,
            pending: SyncWrapper::new(FuturesOrdered::new()),
            source_exhausted: false,
            visible_docs: 0,
            visible_fields: 0,
            hidden_docs: 0,
            hidden_fields: 0,
            accepted: None,
        }
    }

    /// A filter for a `@chunk` collection, which checks each chunk against its parent.
    pub(crate) fn inherited(
        source: Box<dyn PlanNode>,
        check: super::chunk_read::ChunkReadCheck,
    ) -> Self {
        let document_mapping = source.document_map().clone();
        let index = |name| document_mapping.first_index_of_name(name);
        let chunk_row = index(CHUNK_SOURCE_ID_FIELD)
            .zip(index(CHUNK_TEXT_FIELD))
            .zip(index(CHUNK_HASH_FIELD))
            .map(|((parent, text), hash)| [parent, text, hash]);
        Self {
            source,
            acp: None,
            app: None,
            chunk: Some(check),
            chunk_row,
            current_doc: Doc::default(),
            document_mapping,
            function_fields: None,
            pending: SyncWrapper::new(FuturesOrdered::new()),
            source_exhausted: false,
            visible_docs: 0,
            visible_fields: 0,
            hidden_docs: 0,
            hidden_fields: 0,
            accepted: None,
        }
    }

    /// Also require the app read check, when there is one.
    pub fn with_app_check(mut self, app: Option<AppReadCheck>) -> Self {
        self.app = app;
        self
    }

    /// Report the rows this check lets through to a routed scan below it, so
    /// that scan fills a page of readable rows rather than of candidates.
    pub fn with_accepted_rows(
        mut self,
        accepted: Option<crate::planner::vector_routing::AcceptedRows>,
    ) -> Self {
        self.accepted = accepted;
        self
    }

    pub(crate) fn with_projection(
        mut self,
        projection: Option<Arc<AcpRegistrationProjection>>,
    ) -> Self {
        if let Some(acp) = &mut self.acp {
            acp.projection = projection;
        }
        self
    }

    pub(crate) fn with_retry_inputs(
        mut self,
        inputs: Option<crate::prepared::PreparedInputMemo>,
    ) -> Self {
        if let Some(acp) = &mut self.acp {
            acp.retry_inputs = inputs;
        }
        self
    }

    /// Set the function fields computed for every document this filter
    /// admits, if it computes any.
    fn with_function_fields(mut self, fields: Option<AuthorizedFunctionFieldsHandle>) -> Self {
        self.function_fields = fields;
        self
    }

    fn with_collection(mut self, collection_id: impl Into<Arc<str>>, is_branchable: bool) -> Self {
        if let Some(acp) = &mut self.acp {
            acp.collection_id = collection_id.into();
            acp.is_branchable = is_branchable;
        }
        self
    }

    /// Wrap `source` in whichever of the ACP and app checks apply, or return
    /// it unchanged when neither does.
    pub fn wrap(
        source: Box<dyn PlanNode>,
        acp: Option<AcpRead>,
        app: Option<AppReadCheck>,
        retry_inputs: Option<crate::prepared::PreparedInputMemo>,
    ) -> Box<dyn PlanNode> {
        Self::wrap_with_projection_and_inputs(source, acp, app, None, retry_inputs)
    }

    pub fn wrap_with_projection(
        source: Box<dyn PlanNode>,
        acp: Option<AcpRead>,
        app: Option<AppReadCheck>,
        projection: Option<Arc<AcpRegistrationProjection>>,
    ) -> Box<dyn PlanNode> {
        Self::wrap_with_projection_and_inputs(source, acp, app, projection, None)
    }

    pub fn wrap_with_projection_and_inputs(
        source: Box<dyn PlanNode>,
        acp: Option<AcpRead>,
        app: Option<AppReadCheck>,
        projection: Option<Arc<AcpRegistrationProjection>>,
        retry_inputs: Option<PreparedInputMemo>,
    ) -> Box<dyn PlanNode> {
        Self::wrap_with_accepted_rows(source, acp, app, projection, retry_inputs, None)
    }

    /// Report admitted rows to the routed scan that counts them toward its page.
    pub fn wrap_with_accepted_rows(
        source: Box<dyn PlanNode>,
        acp: Option<AcpRead>,
        app: Option<AppReadCheck>,
        projection: Option<Arc<AcpRegistrationProjection>>,
        retry_inputs: Option<PreparedInputMemo>,
        accepted: Option<crate::planner::vector_routing::AcceptedRows>,
    ) -> Box<dyn PlanNode> {
        Self::wrap_computing(source, acp, app, projection, retry_inputs, None, accepted)
    }

    /// [`Self::wrap_with_projection_and_inputs`], also computing `fields` on
    /// each document the filter admits: a `@policy` collection's scan reads
    /// documents before the caller's read is decided, so its function fields
    /// are computed here, on the rows the check let through, and never for a
    /// hidden document.
    pub(crate) fn wrap_computing(
        source: Box<dyn PlanNode>,
        acp: Option<AcpRead>,
        app: Option<AppReadCheck>,
        projection: Option<Arc<AcpRegistrationProjection>>,
        retry_inputs: Option<PreparedInputMemo>,
        fields: Option<AuthorizedFunctionFieldsHandle>,
        accepted: Option<crate::planner::vector_routing::AcceptedRows>,
    ) -> Box<dyn PlanNode> {
        match (acp, app) {
            (Some(read), app) => Box::new(
                Self::new(
                    source,
                    read.acp,
                    read.identity,
                    read.policy_id,
                    read.resource_name,
                )
                .with_collection(read.collection_id, read.is_branchable)
                .with_dac_bypass(read.dac_bypass)
                .with_strict_access(read.strict)
                .with_app_check(app)
                .with_projection(projection)
                .with_retry_inputs(retry_inputs)
                .with_function_fields(fields)
                .with_accepted_rows(accepted),
            ),
            (None, Some(app)) => Box::new(
                Self::app_only(source, app)
                    .with_function_fields(fields)
                    .with_accepted_rows(accepted),
            ),
            (None, None) => {
                debug_assert!(
                    accepted.is_none(),
                    "a routed scan's page is counted by no read check above it"
                );
                match fields {
                    Some(fields) => {
                        Box::new(Self::without_acp(source, None).with_function_fields(Some(fields)))
                    }
                    None => source,
                }
            }
        }
    }

    fn permission_check(&self, doc_id: String, doc: Doc) -> PermissionCheck {
        let acp = self.acp.clone();
        let app = self.app.clone();
        let chunk = self.chunk.clone();
        let row = self.chunk_row.and_then(|[parent, text, hash]| {
            let field = |index| doc.get(index).and_then(|value| value.as_str());
            Some(super::chunk_parent::ChunkFields::new(
                field(parent)?,
                field(text)?,
                field(hash)?,
            ))
        });

        Box::pin(async move {
            if let Some(chunk) = chunk {
                let allowed = chunk.allows(&doc_id, row).await?;
                return Ok((doc, allowed));
            }
            let allowed = match &acp {
                Some(acp) => acp.allows(&doc_id).await?,
                None => true,
            };
            let allowed = allowed && app_allows(app.as_ref(), &doc_id).await?;

            Ok((doc, allowed))
        })
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PlanNode for PermissionFilterNode {
    async fn init(&mut self) -> Result<()> {
        *self.pending.get_mut() = FuturesOrdered::new();
        self.source_exhausted = false;
        self.current_doc = Doc::default();
        self.visible_docs = 0;
        self.visible_fields = 0;
        self.hidden_docs = 0;
        self.hidden_fields = 0;
        if let Some(accepted) = &self.accepted {
            accepted.reset();
        }
        self.source.init().await
    }

    async fn start(&mut self) -> Result<()> {
        self.source.start().await
    }

    async fn next(&mut self) -> Result<bool> {
        // Cloned out of the node: it holds a plan, which is not shareable, so
        // it is not borrowed across the awaits below.
        let computing = self.function_fields.clone();
        loop {
            while !self.source_exhausted
                && self.pending.get_mut().len() < MAX_IN_FLIGHT_PERMISSION_CHECKS
                && self.may_pull()
            {
                if !self.source.next().await? {
                    self.source_exhausted = true;
                    break;
                }

                let doc = self.source.take_value();

                // Child join mappings may place `_docID` at a non-zero index.
                let Some(doc_id) = self
                    .document_mapping
                    .first_index_of_name("_docID")
                    .and_then(|index| doc.get(index))
                    .and_then(|value| value.as_str())
                    .map(str::to_owned)
                else {
                    continue;
                };

                let check = self.permission_check(doc_id, doc);
                self.pending.get_mut().push_back(check);

                // Start queued I/O before pulling another source row. A
                // non-blocking poll avoids racing (and potentially cancelling)
                // `source.next()` while still letting immediately available
                // decisions preserve single-row streaming latency.
                if let Some(Some(result)) = self.pending.get_mut().next().now_or_never() {
                    let (doc, allowed) = result?;
                    if allowed {
                        let doc = with_computed_function_fields(&computing, doc).await?;
                        self.yield_allowed(doc);
                        return Ok(true);
                    }
                    self.record_hidden(&doc);
                }
            }

            match self.pending.get_mut().next().await {
                Some(Ok((doc, true))) => {
                    let doc = with_computed_function_fields(&computing, doc).await?;
                    self.yield_allowed(doc);
                    return Ok(true);
                }
                Some(Ok((doc, false))) => {
                    self.record_hidden(&doc);
                    continue;
                }
                Some(Err(error)) => return Err(error),
                None => return Ok(false),
            }
        }
    }

    fn value(&self) -> &Doc {
        &self.current_doc
    }

    fn take_value(&mut self) -> Doc {
        std::mem::take(&mut self.current_doc)
    }

    async fn close(&mut self) -> Result<()> {
        *self.pending.get_mut() = FuturesOrdered::new();
        self.source_exhausted = true;
        self.source.close().await
    }

    fn source(&self) -> Option<&dyn PlanNode> {
        Some(self.source.as_ref())
    }

    fn document_map(&self) -> &DocumentMapping {
        &self.document_mapping
    }

    // Rows this node drops would come out of a bounded scan's page, so the
    // scan may seek but must read until the cursor has its page.
    fn set_parent_drain(&mut self, draining: bool) {
        self.source.set_parent_drain(draining);
    }

    fn set_cursor_seek(&mut self, seek: CursorSeek) -> bool {
        self.source.set_cursor_seek(CursorSeek {
            fetch_limit: None,
            ..seek
        })
    }

    fn set_cursor_fetch_limit(&mut self, _limit: u64) -> bool {
        false
    }

    fn page_info(&self) -> Option<crate::plan::CursorPageInfo> {
        self.source.page_info()
    }

    fn kind(&self) -> &'static str {
        "permissionFilterNode"
    }

    fn explain_execute_inner(&self) -> serde_json::Value {
        let mut explanation = self.source.explain_execute();
        if self.hidden_docs > 0 || self.accepted.is_some() {
            subtract_scan_metrics(
                &mut explanation,
                self.hidden_docs,
                self.hidden_fields,
                self.visible_docs,
                self.accepted.is_some(),
            );
        }
        explanation
    }

    // A join reads its child plan's counters from here rather than from the
    // explanation, so it gets the same counts: the source's reads less the
    // hidden rows'.
    fn exec_info(&self) -> ExecInfo {
        let mut info = self.source.exec_info();
        info.iterations = info.iterations.saturating_sub(self.hidden_docs);
        info.docs_fetched = info.docs_fetched.saturating_sub(self.hidden_docs);
        info.fields_fetched = info.fields_fetched.saturating_sub(self.hidden_fields);
        info.indexes_fetched = if self.accepted.is_some() {
            info.indexes_fetched.min(self.visible_docs)
        } else {
            info.indexes_fetched.saturating_sub(self.hidden_docs)
        };
        info
    }
}

impl PermissionFilterNode {
    /// Whether pulling one more source row can still fill the page below.
    ///
    /// Without a routed page every row this source emits counts, so pulling
    /// until the window is full is what keeps the index search cheap. With one,
    /// the page is `k` rows that cleared these checks: if the rows already in
    /// flight would fill it even when every one of them passes, one more row is
    /// past the page, and the scan below would widen or read the collection for
    /// nothing. So that row is not pulled until a decision lands, and in
    /// between the window still pipelines.
    fn may_pull(&mut self) -> bool {
        let Some(page) = &self.accepted else {
            return true;
        };
        let Some(target) = page.target() else {
            return true;
        };
        let pending = self.pending.get_mut().len();
        pending == 0 || page.count() + pending < target
    }

    /// Hand `doc` up as this node's next row, counting it for a routed scan
    /// below that fills its page with what got through.
    fn yield_allowed(&mut self, doc: Doc) {
        self.visible_docs += 1;
        self.visible_fields += doc.stored_field_count as u64;
        if let Some(accepted) = &self.accepted {
            accepted.accept();
        }
        self.current_doc = doc;
    }

    fn record_hidden(&mut self, doc: &Doc) {
        self.hidden_docs += 1;
        self.hidden_fields += doc.stored_field_count as u64;
    }
}

/// Remove the hidden rows' reads from the root scan's counters, so an explain
/// tells nothing about documents the caller may not read.
///
/// The explain this walks is the select the filter wraps: its own counters, and
/// under a relation join the join's, count every row the filter saw, hidden
/// ones included, so they are reduced by the hidden rows too. The root scan
/// sits in the select (no join) or under a join's `root`, and several joins
/// repeat the shared root under every `parallelNode` entry, so each copy is
/// redacted. The join's child side (`subType`) reads other collections and is
/// left alone.
///
/// A routed scan reports every index entry it read across widened searches, so
/// that count says how many candidates were hidden. For it, `indexFetches` is
/// redacted the way `docFetches` is: it becomes the entries for the rows that
/// survived, `visible`, leaving `indexFetches == docFetches` as an unprotected
/// routed page reports. This holds even when no returned candidate was denied:
/// a Flat search reads every indexed vector, so a raw count would still say how
/// many documents are hidden beyond the page. An unrouted scan's `indexFetches`
/// is one read per document, so the hidden rows are simply subtracted.
fn subtract_scan_metrics(
    value: &mut serde_json::Value,
    docs: u64,
    fields: u64,
    visible: u64,
    routed: bool,
) -> bool {
    Redaction {
        docs,
        fields,
        visible,
        routed,
    }
    .value(value, true)
}

/// What the filter hid, and how its explain reports the scan it wraps.
struct Redaction {
    docs: u64,
    fields: u64,
    visible: u64,
    routed: bool,
}

impl Redaction {
    /// Redact every root scan under `value`; whether it found one. `top` is
    /// whether `value` is the explain the filter wraps itself, not something
    /// below it.
    fn value(&self, value: &mut serde_json::Value, top: bool) -> bool {
        match value {
            serde_json::Value::Object(object) => self.object(object, top),
            // Every entry, not the first that has a scan: each parallel join
            // holds its own copy of the shared root.
            serde_json::Value::Array(items) => items
                .iter_mut()
                .fold(false, |found, item| self.value(item, top) | found),
            _ => false,
        }
    }

    fn object(&self, object: &mut serde_json::Map<String, serde_json::Value>, top: bool) -> bool {
        if let Some(scan) = object
            .get_mut("scanNode")
            .and_then(serde_json::Value::as_object_mut)
        {
            self.scan(scan);
            // A filter wrapping a bare scan reports the scan's counters in its
            // own explain, so that explain gains them. Anything lower reports
            // its own counters or none.
            if top {
                subtract_count(object, "iterations", self.docs);
                subtract_count(object, "filterMatches", self.docs);
            } else {
                subtract_present_count(object, "iterations", self.docs);
                subtract_present_count(object, "filterMatches", self.docs);
            }
            return true;
        }
        let mut found = false;
        for (key, child) in object.iter_mut() {
            // The child side reads other collections: its scans are not the
            // root's, and the filter hid none of their rows.
            if key != "subType" {
                found |= self.value(child, false);
            }
        }
        // A node on the way to the root scan (a select, a relation join of any
        // kind, a wrapper) counts the rows the filter saw, hidden ones
        // included. A counter it carries is reduced; one it does not carry
        // stays absent. A sibling that leads to no root scan is not the root's
        // and is left as it is.
        if found {
            subtract_present_count(object, "iterations", self.docs);
            subtract_present_count(object, "filterMatches", self.docs);
        }
        found
    }

    fn scan(&self, scan: &mut serde_json::Map<String, serde_json::Value>) {
        subtract_count(scan, "iterations", self.docs);
        subtract_count(scan, "docFetches", self.docs);
        subtract_count(scan, "fieldFetches", self.fields);
        if self.routed {
            // A routed scan reports the index entries for the rows that
            // survived, even when every candidate was readable: a Flat search
            // reads every indexed vector, so its raw count would reveal how
            // many hidden documents sit beyond the page.
            scan.insert(
                "indexFetches".to_string(),
                serde_json::json!(self.visible.min(
                    scan.get("indexFetches")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0)
                )),
            );
        } else {
            subtract_count(scan, "indexFetches", self.docs);
        }
    }
}

/// [`subtract_count`] for a counter the object may not carry: absent stays
/// absent.
fn subtract_present_count(
    object: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    amount: u64,
) {
    if object.get(key).is_some_and(serde_json::Value::is_u64) {
        subtract_count(object, key, amount);
    }
}

fn subtract_count(object: &mut serde_json::Map<String, serde_json::Value>, key: &str, amount: u64) {
    let value = object.get(key).and_then(serde_json::Value::as_u64);
    object.insert(
        key.to_string(),
        serde_json::json!(value.unwrap_or(0).saturating_sub(amount)),
    );
}

#[cfg(test)]
mod tests {
    use rapidhash::{HashMapExt, RapidHashMap};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use regolith::sync::Barrier;

    use super::*;

    struct MockSource {
        docs: Vec<Doc>,
        position: usize,
        current: Doc,
        mapping: DocumentMapping,
        yielded: Arc<AtomicUsize>,
    }

    impl MockSource {
        fn new(doc_ids: &[String], yielded: Arc<AtomicUsize>) -> Self {
            let docs = doc_ids
                .iter()
                .map(|doc_id| {
                    let mut doc = Doc::new(1);
                    doc.set_doc_id(doc_id);
                    doc
                })
                .collect();
            let mut mapping = DocumentMapping::new();
            mapping.add(0, "_docID");

            Self {
                docs,
                position: 0,
                current: Doc::default(),
                mapping,
                yielded,
            }
        }
    }

    #[async_trait]
    impl PlanNode for MockSource {
        async fn init(&mut self) -> Result<()> {
            self.position = 0;
            Ok(())
        }

        async fn start(&mut self) -> Result<()> {
            Ok(())
        }

        async fn next(&mut self) -> Result<bool> {
            let Some(doc) = self.docs.get(self.position) else {
                return Ok(false);
            };
            self.position += 1;
            self.yielded.fetch_add(1, Ordering::SeqCst);
            self.current = doc.deep_clone();
            Ok(true)
        }

        fn value(&self) -> &Doc {
            &self.current
        }

        async fn close(&mut self) -> Result<()> {
            Ok(())
        }

        fn source(&self) -> Option<&dyn PlanNode> {
            None
        }

        fn document_map(&self) -> &DocumentMapping {
            &self.mapping
        }

        fn kind(&self) -> &'static str {
            "mockSource"
        }

        fn explain_execute_inner(&self) -> serde_json::Value {
            let iterations = self.docs.len() as u64 + 1;
            serde_json::json!({
                "iterations": iterations,
                "filterMatches": self.docs.len(),
                "scanNode": {
                    "iterations": iterations,
                    "docFetches": self.docs.len(),
                    "fieldFetches": 0,
                    "indexFetches": self.docs.len(),
                },
            })
        }
    }

    struct MockAcp {
        barrier: Option<Arc<Barrier>>,
        delays: RapidHashMap<String, Duration>,
        active: AtomicUsize,
        max_active: AtomicUsize,
        calls: AtomicUsize,
    }

    impl MockAcp {
        fn new(barrier: Option<Arc<Barrier>>, delays: RapidHashMap<String, Duration>) -> Self {
            Self {
                barrier,
                delays,
                active: AtomicUsize::new(0),
                max_active: AtomicUsize::new(0),
                calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl DocumentACP for MockAcp {
        async fn register_doc_object(
            &self,
            _identity: &Did,
            _policy_id: &str,
            _resource_name: &str,
            _doc_id: &str,
            _relationships: &[acp::DerivedRelationship],
        ) -> acp::Result<()> {
            Ok(())
        }

        async fn is_doc_registered(
            &self,
            _policy_id: &str,
            _resource_name: &str,
            _doc_id: &str,
        ) -> acp::Result<bool> {
            Ok(true)
        }

        async fn check_doc_access(
            &self,
            _identity: &Identity,
            _permission: DocumentPermission,
            _policy_id: &str,
            _resource_name: &str,
            doc_id: &str,
        ) -> acp::Result<bool> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(active, Ordering::SeqCst);

            if let Some(barrier) = &self.barrier {
                barrier.wait().await;
            }
            if let Some(delay) = self.delays.get(doc_id) {
                workers::delay(*delay).unwrap().await.unwrap();
            }

            self.active.fetch_sub(1, Ordering::SeqCst);
            match doc_id {
                "error" => Err(acp::Error::Storage("injected failure".to_string())),
                "late" => Err(acp::Error::ProviderUnavailable(
                    "injected delay".to_string(),
                )),
                "denied" => Ok(false),
                _ => Ok(true),
            }
        }

        async fn add_actor_relationship(
            &self,
            _requestor: &Did,
            _target: &Did,
            _policy_id: &str,
            _collection_id: &str,
            _doc_id: &str,
            _relation: &str,
            _managing_relations: &[String],
        ) -> acp::Result<bool> {
            Ok(true)
        }

        async fn delete_actor_relationship(
            &self,
            _requestor: &Did,
            _target: &Did,
            _policy_id: &str,
            _collection_id: &str,
            _doc_id: &str,
            _relation: &str,
            _managing_relations: &[String],
        ) -> acp::Result<bool> {
            Ok(true)
        }

        async fn unregister_doc_object(
            &self,
            _policy_id: &str,
            _resource_name: &str,
            _doc_id: &str,
        ) -> acp::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn prepared_permission_check_exits_for_external_input_without_calling_provider() {
        workers::block_on(async {
            let yielded = Arc::new(AtomicUsize::new(0));
            let acp = Arc::new(MockAcp::new(None, RapidHashMap::new()));
            let memo = crate::prepared::PreparedInputMemo::default();
            let node = PermissionFilterNode::new(
                Box::new(MockSource::new(&["doc-1".to_string()], yielded)),
                acp.clone(),
                Identity::Anonymous,
                "policy",
                "User",
            )
            .with_retry_inputs(Some(memo.clone()));
            let doc = Doc::default();
            let error = node
                .permission_check("doc-1".to_string(), doc.deep_clone())
                .await
                .unwrap_err();
            let crate::error::QueryError::NeedsInput(request) = error else {
                panic!("expected typed ACP input request");
            };
            assert_eq!(acp.calls.load(Ordering::SeqCst), 0);

            memo.insert(request, b"true".as_slice());
            let (_, allowed) = node
                .permission_check("doc-1".to_string(), doc)
                .await
                .expect("memoized decision succeeds");
            assert!(allowed);
            assert_eq!(acp.calls.load(Ordering::SeqCst), 0);
        })
        .unwrap()
    }

    fn permission_filter(
        doc_ids: &[String],
        yielded: Arc<AtomicUsize>,
        acp: Arc<MockAcp>,
    ) -> PermissionFilterNode {
        PermissionFilterNode::new(
            Box::new(MockSource::new(doc_ids, yielded)),
            acp,
            Identity::Anonymous,
            "policy",
            "User",
        )
    }

    #[test]
    fn dispatches_a_bounded_window_concurrently() {
        workers::block_on(async {
            let doc_ids: Vec<_> = (0..=MAX_IN_FLIGHT_PERMISSION_CHECKS)
                .map(|index| format!("doc-{index}"))
                .collect();
            let yielded = Arc::new(AtomicUsize::new(0));
            let acp = Arc::new(MockAcp::new(
                Some(Arc::new(Barrier::new(MAX_IN_FLIGHT_PERMISSION_CHECKS))),
                RapidHashMap::new(),
            ));
            let mut node = permission_filter(&doc_ids, Arc::clone(&yielded), Arc::clone(&acp));

            node.init().await.unwrap();
            node.start().await.unwrap();
            let has_row = workers::timeout(Duration::from_secs(1), node.next())
                .await
                .expect("permission checks did not run concurrently")
                .unwrap();

            assert!(has_row);
            assert_eq!(node.value().doc_id(), Some("doc-0"));
            assert_eq!(
                yielded.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_PERMISSION_CHECKS
            );
            assert_eq!(
                acp.max_active.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_PERMISSION_CHECKS
            );
        })
        .unwrap()
    }

    #[test]
    fn preserves_source_order_when_checks_finish_out_of_order() {
        workers::block_on(async {
            let doc_ids = vec!["slow".to_string(), "fast".to_string(), "medium".to_string()];
            let delays = RapidHashMap::from_iter([
                ("slow".to_string(), Duration::from_millis(30)),
                ("fast".to_string(), Duration::from_millis(1)),
                ("medium".to_string(), Duration::from_millis(10)),
            ]);
            let yielded = Arc::new(AtomicUsize::new(0));
            let acp = Arc::new(MockAcp::new(None, delays));
            let mut node = permission_filter(&doc_ids, yielded, Arc::clone(&acp));

            node.init().await.unwrap();
            node.start().await.unwrap();

            let mut actual = Vec::new();
            while node.next().await.unwrap() {
                actual.push(node.value().doc_id().unwrap().to_string());
            }

            assert_eq!(actual, doc_ids);
            assert_eq!(acp.max_active.load(Ordering::SeqCst), 3);
        })
        .unwrap()
    }

    #[test]
    fn permission_errors_fail_closed_without_stopping_the_scan() {
        workers::block_on(async {
            let doc_ids = vec!["error".to_string(), "allowed".to_string()];
            let acp = Arc::new(MockAcp::new(None, RapidHashMap::new()));
            let mut node = permission_filter(&doc_ids, Arc::new(AtomicUsize::new(0)), acp);

            node.init().await.unwrap();
            node.start().await.unwrap();

            assert!(node.next().await.unwrap());
            assert_eq!(node.value().doc_id(), Some("allowed"));
            assert!(!node.next().await.unwrap());
        })
        .unwrap()
    }

    #[test]
    fn execute_explain_does_not_count_rows_the_caller_cannot_read() {
        workers::block_on(async {
            let doc_ids = vec!["denied".to_string(), "allowed".to_string()];
            let acp = Arc::new(MockAcp::new(None, RapidHashMap::new()));
            let mut node = permission_filter(&doc_ids, Arc::new(AtomicUsize::new(0)), acp);
            node.init().await.unwrap();
            node.start().await.unwrap();
            while node.next().await.unwrap() {}

            let explain = node.explain_execute();
            let inner = &explain["permissionFilterNode"]["mockSource"];
            assert_eq!(inner["filterMatches"], serde_json::json!(1));
            assert_eq!(inner["iterations"], serde_json::json!(2));
            assert_eq!(inner["scanNode"]["docFetches"], serde_json::json!(1));
            assert_eq!(inner["scanNode"]["iterations"], serde_json::json!(2));
            assert_eq!(inner["scanNode"]["indexFetches"], serde_json::json!(1));
        })
        .unwrap();
    }

    #[test]
    fn execute_explain_reports_an_empty_scan_when_every_row_is_hidden() {
        workers::block_on(async {
            let doc_ids = vec!["denied".to_string()];
            let acp = Arc::new(MockAcp::new(None, RapidHashMap::new()));
            let mut node = permission_filter(&doc_ids, Arc::new(AtomicUsize::new(0)), acp);
            node.init().await.unwrap();
            node.start().await.unwrap();
            assert!(!node.next().await.unwrap());

            let explain = node.explain_execute();
            let inner = &explain["permissionFilterNode"]["mockSource"];
            assert_eq!(inner["filterMatches"], serde_json::json!(0));
            assert_eq!(inner["scanNode"]["docFetches"], serde_json::json!(0));
            assert_eq!(inner["scanNode"]["iterations"], serde_json::json!(1));
        })
        .unwrap();
    }

    #[test]
    fn execute_explain_keeps_ordinary_counters_when_nothing_is_hidden() {
        workers::block_on(async {
            let doc_ids = vec!["first".to_string(), "second".to_string()];
            let acp = Arc::new(MockAcp::new(None, RapidHashMap::new()));
            let mut node = permission_filter(&doc_ids, Arc::new(AtomicUsize::new(0)), acp);
            node.init().await.unwrap();
            node.start().await.unwrap();
            while node.next().await.unwrap() {}

            let explain = node.explain_execute();
            let inner = &explain["permissionFilterNode"]["mockSource"];
            assert_eq!(inner["filterMatches"], serde_json::json!(2));
            assert_eq!(inner["iterations"], serde_json::json!(3));
            assert_eq!(inner["scanNode"]["docFetches"], serde_json::json!(2));
            assert_eq!(inner["scanNode"]["fieldFetches"], serde_json::json!(0));
            assert_eq!(inner["scanNode"]["indexFetches"], serde_json::json!(2));
        })
        .unwrap();
    }

    /// The rows a strict permission filter over `doc_ids` yields, or the
    /// error that ends it.
    fn strict_rows(doc_ids: &[&str]) -> crate::error::Result<Vec<String>> {
        workers::block_on(async {
            let doc_ids: Vec<String> = doc_ids.iter().map(|id| id.to_string()).collect();
            let acp = Arc::new(MockAcp::new(None, RapidHashMap::new()));
            let mut node = permission_filter(&doc_ids, Arc::new(AtomicUsize::new(0)), acp)
                .with_strict_access(true);
            node.init().await?;
            node.start().await?;
            let mut rows = Vec::new();
            while node.next().await? {
                rows.push(node.value().doc_id().unwrap().to_owned());
            }
            Ok(rows)
        })
        .unwrap()
    }

    #[test]
    fn execute_explain_redacts_the_root_scan_not_an_orphan_scan() {
        let mut explanation = serde_json::json!({
            "selectNode": {
                "iterations": 6,
                "filterMatches": 5,
                "scanNode": {
                    "iterations": 6,
                    "docFetches": 5,
                    "fieldFetches": 7,
                    "indexFetches": 5,
                },
                "typeIndexJoin": {
                    "typeJoinMany": {
                        "subType": {
                            "selectNode": {
                                "iterations": 3,
                                "filterMatches": 2,
                                "scanNode": {
                                    "iterations": 3,
                                    "docFetches": 2,
                                    "fieldFetches": 4,
                                    "indexFetches": 2,
                                },
                            },
                        },
                    },
                },
            },
        });

        assert!(subtract_scan_metrics(&mut explanation, 4, 5, 1, false));
        assert_eq!(explanation["selectNode"]["filterMatches"], 1);
        assert_eq!(explanation["selectNode"]["scanNode"]["docFetches"], 1);
        assert_eq!(explanation["selectNode"]["scanNode"]["fieldFetches"], 2);
        assert_eq!(explanation["selectNode"]["scanNode"]["indexFetches"], 1);
        assert_eq!(
            explanation["selectNode"]["typeIndexJoin"]["typeJoinMany"]["subType"]["selectNode"]
                ["scanNode"]["docFetches"],
            2
        );
    }

    /// A routed scan reports every index entry it read across widened searches,
    /// which would say how many candidates the reader may not see. Its
    /// `indexFetches` is redacted to the rows that survived, like `docFetches`.
    #[test]
    fn a_routed_scan_reports_only_the_index_entries_of_visible_rows() {
        let mut explanation = serde_json::json!({
            "selectNode": {
                "iterations": 6,
                "filterMatches": 5,
                "scanNode": {
                    "iterations": 6,
                    "docFetches": 5,
                    "fieldFetches": 7,
                    "indexFetches": 17,
                },
            },
        });

        // Four of five rows were hidden, so the visible page kept one.
        assert!(subtract_scan_metrics(&mut explanation, 4, 5, 1, true));
        assert_eq!(explanation["selectNode"]["filterMatches"], 1);
        assert_eq!(explanation["selectNode"]["scanNode"]["docFetches"], 1);
        assert_eq!(explanation["selectNode"]["scanNode"]["fieldFetches"], 2);
        assert_eq!(
            explanation["selectNode"]["scanNode"]["indexFetches"], 1,
            "a routed scan reports the index entries of the rows that survived"
        );
    }

    /// Even when every returned candidate was readable, a routed Flat search
    /// reads every indexed vector: its raw index count would reveal how many
    /// hidden documents exist beyond the page, so it is redacted too.
    #[test]
    fn a_routed_scan_redacts_index_entries_when_no_returned_row_was_hidden() {
        let mut explanation = serde_json::json!({
            "selectNode": {
                "iterations": 3,
                "filterMatches": 3,
                "scanNode": {
                    "iterations": 3,
                    "docFetches": 3,
                    "fieldFetches": 6,
                    "indexFetches": 17,
                },
            },
        });

        assert!(subtract_scan_metrics(&mut explanation, 0, 0, 3, true));
        assert_eq!(explanation["selectNode"]["filterMatches"], 3);
        assert_eq!(explanation["selectNode"]["scanNode"]["docFetches"], 3);
        assert_eq!(
            explanation["selectNode"]["scanNode"]["indexFetches"], 3,
            "a routed scan hides hidden vectors even when all its rows survived"
        );
    }

    /// Under a relation join the object holding the root scan is the join's
    /// `root`, not the select: the select's own counters, the join's and the
    /// root scan's all count the hidden rows and are redacted together, and
    /// `root` gains no counters of its own. The child side (`subType`) reads
    /// other collections and is left alone.
    #[test]
    fn a_joined_execute_explain_redacts_the_select_the_join_and_the_root_scan() {
        let mut explanation = serde_json::json!({
            "selectNode": {
                "iterations": 6,
                "filterMatches": 5,
                "typeIndexJoin": {
                    "iterations": 6,
                    "typeJoinMany": {
                        "root": {
                            "scanNode": {
                                "iterations": 6,
                                "docFetches": 5,
                                "fieldFetches": 7,
                                "indexFetches": 17,
                            },
                        },
                        "subType": {
                            "selectTopNode": {
                                "selectNode": {
                                    "iterations": 3,
                                    "filterMatches": 2,
                                    "scanNode": {
                                        "iterations": 3,
                                        "docFetches": 2,
                                        "fieldFetches": 4,
                                        "indexFetches": 2,
                                    },
                                },
                            },
                        },
                    },
                },
            },
        });

        // Four of five rows were hidden, so the visible page kept one.
        assert!(subtract_scan_metrics(&mut explanation, 4, 5, 1, true));
        let select = &explanation["selectNode"];
        assert_eq!(select["iterations"], 2, "the select counts the hidden rows");
        assert_eq!(select["filterMatches"], 1);
        assert_eq!(select["typeIndexJoin"]["iterations"], 2);
        let join = &select["typeIndexJoin"]["typeJoinMany"];
        let root = join["root"].as_object().unwrap();
        assert_eq!(
            root.keys().collect::<Vec<_>>(),
            ["scanNode"],
            "the join root gains no counters of its own"
        );
        assert_eq!(root["scanNode"]["iterations"], 2);
        assert_eq!(root["scanNode"]["docFetches"], 1);
        assert_eq!(root["scanNode"]["fieldFetches"], 2);
        assert_eq!(root["scanNode"]["indexFetches"], 1);
        let child = &join["subType"]["selectTopNode"]["selectNode"];
        assert_eq!(child["iterations"], 3);
        assert_eq!(child["scanNode"]["docFetches"], 2);
    }

    /// Several joined relations share one root scan, which the execute explain
    /// repeats under every `parallelNode` entry: each copy is redacted, not
    /// only the first.
    #[test]
    fn every_parallel_join_root_copy_is_redacted() {
        let join = || {
            serde_json::json!({
                "typeIndexJoin": {
                    "iterations": 6,
                    "typeJoinMany": {
                        "root": {
                            "scanNode": {
                                "iterations": 6,
                                "docFetches": 5,
                                "fieldFetches": 7,
                                "indexFetches": 17,
                            },
                        },
                    },
                },
            })
        };
        let mut explanation = serde_json::json!({
            "selectNode": {
                "iterations": 6,
                "filterMatches": 5,
                "parallelNode": [join(), join()],
            },
        });

        assert!(subtract_scan_metrics(&mut explanation, 4, 5, 1, true));
        for copy in explanation["selectNode"]["parallelNode"]
            .as_array()
            .unwrap()
        {
            let scan = &copy["typeIndexJoin"]["typeJoinMany"]["root"]["scanNode"];
            assert_eq!(scan["docFetches"], 1, "{copy}");
            assert_eq!(scan["indexFetches"], 1, "{copy}");
            assert_eq!(copy["typeIndexJoin"]["iterations"], 2, "{copy}");
        }
    }

    /// A `_join` selection reads the root through a general join, which has no
    /// counters of its own: the select above it is redacted like any other, and
    /// the join, which carries none, gains none.
    #[test]
    fn a_general_join_explain_redacts_the_select_and_invents_no_counters() {
        let mut explanation = serde_json::json!({
            "selectNode": {
                "iterations": 6,
                "filterMatches": 5,
                "generalJoin": {
                    "scanNode": {
                        "iterations": 6,
                        "docFetches": 5,
                        "fieldFetches": 7,
                        "indexFetches": 17,
                    },
                },
            },
        });

        assert!(subtract_scan_metrics(&mut explanation, 4, 5, 1, true));
        let select = &explanation["selectNode"];
        assert_eq!(select["iterations"], 2, "{explanation}");
        assert_eq!(select["filterMatches"], 1, "{explanation}");
        let join = select["generalJoin"].as_object().unwrap();
        assert_eq!(
            join.keys().collect::<Vec<_>>(),
            ["scanNode"],
            "the join carried no counters and gains none"
        );
        assert_eq!(join["scanNode"]["iterations"], 2);
        assert_eq!(join["scanNode"]["docFetches"], 1);
        assert_eq!(join["scanNode"]["indexFetches"], 1);
    }

    /// A node beside the root path that leads to no root scan is not the
    /// root's: it is left whole, not half-redacted.
    #[test]
    fn a_sibling_off_the_root_path_is_left_alone() {
        let orphan = serde_json::json!({
            "iterations": 6,
            "docFetches": 5,
            "fieldFetches": 7,
            "indexFetches": 5,
        });
        let mut explanation = serde_json::json!({
            "selectNode": {
                "iterations": 6,
                "filterMatches": 5,
                "generalJoin": {
                    "scanNode": {
                        "iterations": 6,
                        "docFetches": 5,
                        "fieldFetches": 7,
                        "indexFetches": 17,
                    },
                },
                "orphanNode": orphan.clone(),
            },
        });

        assert!(subtract_scan_metrics(&mut explanation, 4, 5, 1, true));
        assert_eq!(explanation["selectNode"]["iterations"], 2);
        assert_eq!(explanation["selectNode"]["orphanNode"], orphan);
    }

    #[test]
    fn a_strict_read_fails_on_an_unanswered_check_and_only_filters_a_denial() {
        assert_eq!(
            strict_rows(&["allowed", "denied"]).unwrap(),
            ["allowed"],
            "a denial is an answer: it filters the row, it is no error"
        );
        assert!(matches!(
            strict_rows(&["allowed", "late", "denied"]),
            Err(crate::error::QueryError::AccessCheckUnavailable { retryable: true })
        ));
        assert!(matches!(
            strict_rows(&["error", "allowed"]),
            Err(crate::error::QueryError::AccessCheckUnavailable { retryable: false })
        ));
        let error = strict_rows(&["late"]).unwrap_err().to_string();
        assert!(
            !error.contains("late"),
            "the error names the document: {error}"
        );
    }
}
