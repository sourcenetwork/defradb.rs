//! HTTP client for communicating with DefraDB server

use regolith::sync::OnceCell;
use std::time::Duration;

use net::http::{Client, Method, RequestBuilder, Response, StatusCode};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value as JsonValue;
use url::Url;

use query::txn::WriteOutcome;

use crate::error::{Error, Result};

/// Refuse endpoints the HTTP connector cannot safely interpret before credentials exist.
pub fn validate_endpoint(endpoint: &str) -> Result<()> {
    if let Some((scheme, _)) = endpoint.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err(Error::InvalidUrl(
                endpoint.to_owned(),
                format!("unsupported URL scheme '{scheme}': expected http or https"),
            ));
        }
    }
    let parsed = Url::parse(endpoint)
        .map_err(|error| Error::InvalidUrl(endpoint.to_owned(), error.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::InvalidUrl(
            endpoint.to_owned(),
            format!(
                "unsupported URL scheme '{}': expected http or https",
                parsed.scheme()
            ),
        ));
    }
    if parsed.host_str().is_none() {
        return Err(Error::InvalidUrl(
            endpoint.to_owned(),
            "missing host".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(Error::InvalidUrl(
            endpoint.to_owned(),
            "query and fragment are not allowed in the endpoint".into(),
        ));
    }
    Ok(())
}

pub use defra_http::go_paths::{
    ACP_POLICY as GO_ACP_POLICY, VIEW_ADD as GO_VIEW_ADD, VIEW_REFRESH as GO_VIEW_REFRESH,
};

mod acp;
mod backup;
mod block;
mod collection;
mod definitions;
mod documents;
mod dump;
mod encrypted_index;
mod graphql;
mod index;
mod p2p;
mod peer;
mod server_error;
mod transaction;
mod types;
mod view;

pub use acp::{AcpAddPolicyRequest, AcpAddPolicyResponse, AcpPolicy, NacRelationshipRequest};
pub use encrypted_index::EncryptedIndexInfo;
pub use index::{IndexFieldInfo, IndexInfo};
pub use p2p::{
    mint_manage_token, ManageQueryResultResponse, P2pReplicatorInfo, P2pReplicatorRequest,
};
pub use types::{ErrorResponse, GraphQLError, GraphQLRequest, GraphQLResponse, TxBeginResponse};
pub use view::{AddViewRequest, ViewRefreshSelectors};

/// Default timeout for HTTP requests (30 seconds)
const DEFAULT_TIMEOUT_SECS: u64 = 30;

/// Default connection timeout (10 seconds)
const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 10;

/// Maximum number of retry attempts for transient failures
pub const MAX_RETRIES: u32 = 3;

/// Initial backoff delay in milliseconds
pub const INITIAL_BACKOFF_MS: u64 = 100;

/// HTTP status codes that are considered retryable
pub const RETRYABLE_STATUS_CODES: &[u16] = &[408, 429, 500, 502, 503, 504];

/// Global shared HTTP client for connection reuse across commands
static SHARED_CLIENT: OnceCell<std::result::Result<Client, String>> = OnceCell::new();

fn get_shared_client(edge: &edge::Edge) -> Result<&'static Client> {
    let result = SHARED_CLIENT.get_or_init_racy(|| build_client(edge).map_err(|e| e.to_string()));

    match result {
        Ok(client) => Ok(client),
        Err(msg) => Err(Error::HttpClientInit(msg.clone())),
    }
}

fn build_client(edge: &edge::Edge) -> net::Result<Client> {
    Client::builder(edge.clone())
        .timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS))
        .connect_timeout(Duration::from_secs(DEFAULT_CONNECT_TIMEOUT_SECS))
        .pool_max_idle_per_host(5)
        .build()
}

/// Declares a simple endpoint method with no parameters.
macro_rules! endpoint {
    ($name:ident, GET $path:expr => $ret:ty) => {
        pub async fn $name(&self) -> Result<$ret> {
            let url = format!("{}{}", self.base_url, $path);
            self.request_json("GET", &url, None).await
        }
    };
    ($name:ident, POST $path:expr => $ret:ty) => {
        pub async fn $name(&self) -> Result<$ret> {
            let url = format!("{}{}", self.base_url, $path);
            self.request_json("POST", &url, None).await
        }
    };
    ($name:ident, POST $path:expr) => {
        pub async fn $name(&self) -> Result<()> {
            let url = format!("{}{}", self.base_url, $path);
            self.request_void("POST", &url, None).await
        }
    };
}

/// HTTP client for DefraDB server communication
pub struct HttpClient {
    client: Client,
    base_url: String,
    auth_token: Option<String>,
    origin: Option<String>,
    verbose: bool,
}

/// An answer to a request, still tied to whether that request may commit:
/// its status and its body are read under the same rule, so a request that
/// commits and whose answer is cut off mid-body is `indeterminate`, as a lost
/// answer is (`defra.txn.commit_outcome.indeterminate`).
struct Answer {
    response: Response,
    commits: bool,
}

impl Answer {
    fn status(&self) -> StatusCode {
        self.response.status()
    }

    async fn json<T>(self) -> Result<T>
    where
        T: DeserializeOwned,
    {
        let Self { response, commits } = self;
        response
            .json()
            .await
            .map_err(|error| HttpClient::body_error(commits, error))
    }

    async fn text(self) -> Result<String> {
        let Self { response, commits } = self;
        response
            .text()
            .await
            .map_err(|error| HttpClient::body_error(commits, error))
    }
}

impl HttpClient {
    /// Create a new HTTP client with the given base URL, its connections on
    /// `edge`.
    ///
    /// Uses a shared connection pool with configured timeouts for efficiency.
    /// Returns an error if the URL is invalid or the HTTP client fails to initialize.
    pub fn new(base_url: &str, edge: &edge::Edge) -> Result<Self> {
        let normalized_url = base_url.trim_end_matches('/');

        validate_endpoint(base_url)?;

        Ok(Self {
            client: get_shared_client(edge)?.clone(),
            base_url: normalized_url.to_string(),
            auth_token: None,
            origin: None,
            verbose: false,
        })
    }

    pub fn with_fresh_connection_pool(mut self, edge: &edge::Edge) -> Result<Self> {
        self.client =
            build_client(edge).map_err(|error| Error::HttpClientInit(error.to_string()))?;
        Ok(self)
    }

    /// Set the authentication token (JWT Bearer token) for ACP-protected operations
    pub fn with_auth_token(mut self, token: Option<String>) -> Self {
        self.auth_token = token;
        self
    }

    /// Tag every request with `origin` (the `x-defradb-origin` header): the
    /// events its writes publish carry the tag, and a subscription sent with
    /// it skips them.
    pub fn with_origin(mut self, origin: Option<String>) -> Self {
        self.origin = origin;
        self
    }

    /// Enable verbose mode to print request/response details
    pub fn with_verbose(mut self, verbose: bool) -> Self {
        self.verbose = verbose;
        self
    }

    /// Add the authorization header if auth_token is set, and the origin
    /// header if origin is.
    fn add_auth_header(&self, request: RequestBuilder) -> RequestBuilder {
        let request = match &self.auth_token {
            Some(token) => request.header("Authorization", format!("Bearer {}", token)),
            None => request,
        };
        match &self.origin {
            Some(origin) => request.header(
                defra_http::auth_middleware::ORIGIN_HEADER_NAME,
                origin.as_str(),
            ),
            None => request,
        }
    }

    /// Check if a status code is retryable
    pub fn is_retryable_status(status: StatusCode) -> bool {
        RETRYABLE_STATUS_CODES.contains(&status.as_u16())
    }

    /// Get the base URL for the client
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The Go wire path for a policy registration, under the default API
    /// version. Defined by the server crate so the client cannot drift from
    /// the routes it calls.
    pub fn acp_policy_url(&self) -> String {
        format!(
            "{}{}",
            self.base_url,
            defra_http::go_paths::v0(GO_ACP_POLICY)
        )
    }

    /// The Go wire path for adding a view.
    pub fn view_add_url(&self) -> String {
        format!("{}{}", self.base_url, defra_http::go_paths::v0(GO_VIEW_ADD))
    }

    /// The Go wire path for refreshing views.
    pub fn view_refresh_url(&self) -> String {
        format!(
            "{}{}",
            self.base_url,
            defra_http::go_paths::v0(GO_VIEW_REFRESH)
        )
    }

    /// Check if an error is retryable (connection errors, timeouts)
    fn is_retryable_error(error: &net::Error) -> bool {
        error.is_connect() || error.is_timeout()
    }

    /// Whether an error body says the server refused a write before it could
    /// land. A missing or different outcome is not safe to resend.
    fn outcome_allows_retry(body: &str) -> bool {
        serde_json::from_str::<types::ErrorResponse>(body)
            .ok()
            .and_then(|response| response.outcome)
            == Some(WriteOutcome::Aborted)
    }

    /// The error a request that got no answer ends in: a write that reached
    /// the server may have committed (`defra.txn.commit_outcome.indeterminate`).
    /// A request that never connected, or that the client could not build,
    /// never reached it.
    fn send_error(is_write: bool, error: net::Error) -> Error {
        match !is_write || error.is_connect() || error.is_builder() {
            true => Error::HttpRequest(error),
            false => Error::Unanswered(error),
        }
    }

    /// The error reading an answer's body ends in: a body cut off after a
    /// request that commits was sent is a lost answer, as in
    /// [`Self::send_error`]; a body that arrived whole but does not decode
    /// says nothing of the commit.
    fn body_error(commits: bool, error: net::Error) -> Error {
        if matches!(error.http(), Some(net::http::Error::Decode { .. })) {
            Error::HttpRequest(error)
        } else {
            Self::send_error(commits, error)
        }
    }

    /// Whether a request sent with `method` alone, outside a transaction,
    /// may change data: anything but a read.
    fn is_write_method(method: &str) -> bool {
        !matches!(method, "GET" | "HEAD")
    }

    /// Execute a request with retry logic for transient failures
    async fn send_with_retry(&self, method: &str, url: &str, body: Option<&str>) -> Result<Answer> {
        let is_write = Self::is_write_method(method);
        self.send_with_retries(method, url, body, MAX_RETRIES, is_write, is_write)
            .await
    }

    /// Execute a request, retrying a transient failure at most `max_retries`
    /// times. `is_write` sends it under the write resend rule; `commits` says
    /// whether it may commit, so that a failure after it was sent is
    /// `indeterminate`. A transaction begin or discard is resent as a write
    /// is, but commits nothing.
    async fn send_with_retries(
        &self,
        method: &str,
        url: &str,
        body: Option<&str>,
        max_retries: u32,
        is_write: bool,
        commits: bool,
    ) -> Result<Answer> {
        let mut last_error = None;
        let mut backoff_ms = INITIAL_BACKOFF_MS;

        for attempt in 0..=max_retries {
            if attempt > 0 {
                // Always log retries so users know about transient failures
                eprintln!(
                    "Warning: Request failed, retry attempt {}/{} after {}ms delay...",
                    attempt, max_retries, backoff_ms
                );
                nuclei::time::sleep(Duration::from_millis(backoff_ms)).await;
                backoff_ms *= 2; // Exponential backoff
            }

            if self.verbose {
                eprintln!(">>> {} {}", method, url);
                if let Some(b) = body {
                    eprintln!(">>> Body: {}", b);
                }
            }

            let request = match method {
                "GET" => self.add_auth_header(self.client.get(url)),
                "POST" => {
                    let req = self.add_auth_header(self.client.post(url));
                    if let Some(b) = body {
                        req.header("Content-Type", "application/json")
                            .body(b.to_string())
                    } else {
                        req
                    }
                }
                "PATCH" => {
                    let req = self.add_auth_header(self.client.patch(url));
                    if let Some(b) = body {
                        req.header("Content-Type", "application/json")
                            .body(b.to_string())
                    } else {
                        req
                    }
                }
                "DELETE" => {
                    let req = self.add_auth_header(self.client.delete(url));
                    if let Some(b) = body {
                        req.header("Content-Type", "application/json")
                            .body(b.to_string())
                    } else {
                        req
                    }
                }
                _ => {
                    return Err(Error::Server(format!(
                        "Unsupported HTTP method: {}",
                        method
                    )))
                }
            };

            match request.send().await {
                Ok(response) => {
                    if self.verbose {
                        eprintln!("<<< HTTP {}", response.status());
                    }

                    if response.status().is_success()
                        || !Self::is_retryable_status(response.status())
                    {
                        return Ok(Answer { response, commits });
                    }

                    // A read may be resent on any transient status.
                    if !is_write {
                        if attempt < max_retries {
                            if self.verbose {
                                eprintln!("Retryable status code: {}", response.status());
                            }
                            last_error = Some(Error::Server(format!("HTTP {}", response.status())));
                            continue;
                        }
                        return Ok(Answer { response, commits });
                    }

                    // A write is resent only when the answer says the server
                    // refused it before it could land. A status alone cannot
                    // distinguish a refusal from a handler cut off after the
                    // commit (`defra.txn.commit_outcome.no_resend`).
                    let status = response.status();
                    let body = match response.text().await {
                        Ok(body) => body,
                        Err(error) => return Err(Self::unread_body(commits, status, error)),
                    };
                    if !Self::outcome_allows_retry(&body) {
                        return Err(Self::reply_error(commits, status, &body));
                    }
                    if attempt < max_retries {
                        if self.verbose {
                            eprintln!("Retryable aborted write: {}", status);
                        }
                        last_error = Some(Error::Server(format!("HTTP {status}")));
                        continue;
                    }

                    return Err(Self::reply_error(commits, status, &body));
                }
                Err(e) => {
                    if self.verbose {
                        eprintln!("<<< Error: {}", e);
                    }

                    // A write may be resent after a failed connection setup;
                    // a timeout or lost answer can follow its commit.
                    let retryable = Self::is_retryable_error(&e) && (!is_write || e.is_connect());
                    if retryable && attempt < max_retries {
                        if self.verbose {
                            eprintln!("Retryable error, will retry...");
                        }
                        last_error = Some(Error::HttpRequest(e));
                        continue;
                    }

                    return Err(Self::send_error(commits, e));
                }
            }
        }

        // All retries exhausted
        Err(last_error.unwrap_or_else(|| {
            Error::Server(format!(
                "{} {} failed after {} retries",
                method, url, max_retries
            ))
        }))
    }

    /// Extract error details from a failed answer and return an error: the
    /// server's `{"error": …}` text unchanged, as Go's client returns it, or
    /// the status and raw body when the body is not that shape, classified
    /// by [`Self::reply_error`]; [`Self::unread_body`] when the body did not
    /// come back whole.
    async fn extract_error(answer: Answer) -> Error {
        let Answer { response, commits } = answer;
        let status = response.status();
        match response.text().await {
            Ok(body) => Self::reply_error(commits, status, &body),
            Err(error) => Self::unread_body(commits, status, error),
        }
    }

    /// The error an answer with `status` whose body could not be read ends
    /// in, its status kept in the text. A body cut off after a request that
    /// commits was sent is a lost answer, `indeterminate` whatever the
    /// status, a 503's included, as in [`Self::body_error`]; a body that
    /// arrived but does not decode is classified by its status alone, as
    /// [`Self::reply_error`] does (`defra.txn.commit_outcome.indeterminate`).
    fn unread_body(commits: bool, status: StatusCode, error: net::Error) -> Error {
        let body = format!("[failed to read body: {error}]");
        match Self::body_error(commits, error) {
            Error::Unanswered(_) => {
                Error::Server(format!("HTTP {status}: {body}")).unless_outcome_known()
            }
            _ => Self::reply_error(commits, status, &body),
        }
    }

    /// The error a request answered `status` with `body` ends in. A request
    /// that commits, answered 408 or a 5xx other than 503, may have
    /// committed, so it is `indeterminate` unless the body says what the
    /// commit did (`defra.txn.commit_outcome.indeterminate`). A request that
    /// commits nothing (a read, a GraphQL query, a statement in an open
    /// transaction, a begin or a discard) has no commit outcome, whatever the
    /// body says: a node that stops answers every request it holds
    /// `indeterminate`, a read included.
    fn reply_error(commits: bool, status: StatusCode, body: &str) -> Error {
        let error = server_error::server_error(status, body);
        match commits {
            false => error.without_outcome(),
            true if Self::may_follow_a_commit(status) => error.unless_outcome_known(),
            true => error,
        }
    }

    /// Whether a write answered `status` may have committed: the server
    /// failed after it took the write (a 5xx other than 503's refusal), or
    /// stopped waiting for it while it ran on (408).
    fn may_follow_a_commit(status: StatusCode) -> bool {
        status == StatusCode::REQUEST_TIMEOUT
            || (status.is_server_error() && status != StatusCode::SERVICE_UNAVAILABLE)
    }

    /// Helper for POST requests with plain text body. Outside a transaction
    /// it is a write; inside one it commits nothing.
    async fn post_text(&self, url: &str, text: &str, txn_id: Option<&str>) -> Result<Answer> {
        let mut request = self
            .add_auth_header(self.client.post(url))
            .header("Content-Type", "text/plain")
            .body(text.to_string());
        if let Some(txn_id) = txn_id {
            request = request.header("x-defradb-tx", txn_id);
        }

        if self.verbose {
            eprintln!(">>> POST {}", url);
            eprintln!(">>> Body: {}", text);
        }

        let commits = txn_id.is_none();
        let response = request
            .send()
            .await
            .map_err(|error| Self::send_error(commits, error))?;

        if self.verbose {
            eprintln!("<<< HTTP {}", response.status());
        }

        Ok(Answer { response, commits })
    }

    /// Helper for POST requests with JSON body
    async fn post_json<T>(&self, url: &str, body: &impl Serialize) -> Result<T>
    where
        T: DeserializeOwned,
    {
        let body_str = serde_json::to_string(body)?;
        let response = self.send_with_retry("POST", url, Some(&body_str)).await?;

        if !response.status().is_success() {
            return Err(Self::extract_error(response).await);
        }

        response.json().await
    }

    /// Helper for requests with a pre-serialized JSON body in
    /// transaction `txn_id`: a statement there commits nothing, so a lost
    /// answer is not a commit's.
    async fn txn_json_text(
        &self,
        method: Method,
        url: &str,
        text: &str,
        txn_id: &str,
    ) -> Result<Answer> {
        let request = self
            .add_auth_header(self.client.request(method.clone(), url))
            .header("Content-Type", "application/json")
            .header("x-defradb-tx", txn_id)
            .body(text.to_string());

        if self.verbose {
            eprintln!(">>> {method} {url}");
            eprintln!(">>> Body: {}", text);
        }

        let response = request
            .send()
            .await
            .map_err(|error| Self::send_error(false, error))?;

        if self.verbose {
            eprintln!("<<< HTTP {}", response.status());
        }

        Ok(Answer {
            response,
            commits: false,
        })
    }

    /// The node's storage report. A transaction ID is forwarded so the node
    /// refuses it rather than this command dropping it.
    pub(super) async fn storage_stats(
        &self,
        versions: bool,
        txn_id: Option<&str>,
    ) -> Result<JsonValue> {
        let url = format!("{}/api/v1/storage/stats?versions={versions}", self.base_url);
        let Some(txn_id) = txn_id else {
            return self.request_json("GET", &url, None).await;
        };
        if self.verbose {
            eprintln!(">>> GET {}", url);
        }
        let response = self
            .add_auth_header(self.client.get(&url))
            .header("x-defradb-tx", txn_id)
            .send()
            .await
            .map_err(|error| Self::send_error(false, error))?;
        if self.verbose {
            eprintln!("<<< HTTP {}", response.status());
        }
        let answer = Answer {
            response,
            commits: false,
        };
        if !answer.status().is_success() {
            return Err(Self::extract_error(answer).await);
        }
        answer.json().await
    }

    async fn request_json<T>(&self, method: &str, url: &str, body: Option<&str>) -> Result<T>
    where
        T: DeserializeOwned,
    {
        let response = self.send_with_retry(method, url, body).await?;
        if !response.status().is_success() {
            return Err(Self::extract_error(response).await);
        }
        response.json().await
    }

    pub(crate) async fn request_void(
        &self,
        method: &str,
        url: &str,
        body: Option<&str>,
    ) -> Result<()> {
        let response = self.send_with_retry(method, url, body).await?;
        if !response.status().is_success() {
            return Err(Self::extract_error(response).await);
        }
        Ok(())
    }

    /// POST `path` with no body: its JSON answer, or null when it has none.
    async fn post_json_or_null(&self, path: &str) -> Result<JsonValue> {
        let url = format!("{}{}", self.base_url, path);
        let text = self.request_text("POST", &url, None).await?;
        match text.trim().is_empty() {
            true => Ok(JsonValue::Null),
            false => Ok(serde_json::from_str(&text)?),
        }
    }

    async fn request_text(&self, method: &str, url: &str, body: Option<&str>) -> Result<String> {
        let response = self.send_with_retry(method, url, body).await?;
        if !response.status().is_success() {
            return Err(Self::extract_error(response).await);
        }
        response.text().await
    }

    endpoint!(action_list, GET "/api/v0/actions" => Vec<defra_core::ActionExecution>);

    // P2P
    endpoint!(collection_versions, GET  "/api/v0/collections?get_inactive=true" => Vec<schema::CollectionVersion>);
    // ACP / NAC
    endpoint!(acp_list_policies,   GET  "/api/v0/acp/policy"         => Vec<AcpPolicy>);
    endpoint!(nac_status,          GET  "/api/v0/acp/node/status"    => JsonValue);
    /// Disable node access control. Go answers with an empty body, read as null.
    pub async fn nac_disable(&self) -> Result<JsonValue> {
        self.post_json_or_null("/api/v0/acp/node/disable").await
    }

    /// Re-enable node access control. Go answers with an empty body, read as null.
    pub async fn nac_re_enable(&self) -> Result<JsonValue> {
        self.post_json_or_null("/api/v0/acp/node/re-enable").await
    }

    // Lens

    // Node
    endpoint!(node_identity,       GET  "/api/v0/node/identity"      => JsonValue);
    endpoint!(purge,               POST "/api/v0/purge");
}
