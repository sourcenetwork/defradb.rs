//! Vera DocumentACP implementation.
//!
//! Implements the `DocumentACP` trait by delegating to a `VeraProvider`
//! for all communication with Vera.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSend;
use identity::Did;

use acp::{DocumentACP, DocumentPermission, Identity, Result, Subject};

use crate::decisions::{DecisionKey, RemoteDecisions};
use crate::foreign::{route_key, ForeignPolicies};
use crate::provider::{
    AcpLightClientStatus, ActorRelationshipQuery, ObjectRegistration, ProviderError, SubjectRef,
    VeraProvider,
};
use crate::{PolicyAction, PolicyCommand, PolicySubject};

/// DocumentACP backed by Vera's ACP module.
///
/// Delegates write and read operations to a `VeraProvider` implementation.
/// Access checks share an in-flight call for the same decision key. Completed
/// decisions are cached only under a fresh verified state key from the provider.
pub struct VeraDocumentACP {
    provider: Arc<dyn VeraProvider>,
    /// Remote decisions: one call per tuple in flight, a deadline, retries.
    decisions: inputs::Service<RemoteDecisions>,
    /// The request this ACP serves, for one bound to it: the bearer tokens
    /// its callers write with.
    context: Option<defra_core::RequestContext>,
    /// The policies other deployments own, decided there.
    foreign: Arc<ForeignPolicies>,
}

/// How long a remote decision may take when the caller sets nothing else.
const DECISION_TIMEOUT: Duration = Duration::from_secs(5);

impl VeraDocumentACP {
    pub fn new(provider: Arc<dyn VeraProvider>) -> Self {
        Self {
            decisions: Self::decisions(&provider, inputs::Runtime::on_demand(), DECISION_TIMEOUT),
            provider,
            context: None,
            foreign: Arc::new(ForeignPolicies::default()),
        }
    }

    fn decisions(
        provider: &Arc<dyn VeraProvider>,
        runtime: inputs::Runtime,
        request_timeout: Duration,
    ) -> inputs::Service<RemoteDecisions> {
        inputs::Service::new(
            RemoteDecisions {
                provider: Arc::clone(provider),
            },
            crate::decisions::config(request_timeout),
            runtime,
        )
    }

    /// Remote decisions run on the network runtime `edge`, each within twice
    /// `request_timeout` (one retry).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn on_network(self, edge: &edge::Edge, request_timeout: Duration) -> Self {
        self.on_runtime(inputs::Runtime::edge(edge.clone()), request_timeout)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn on_runtime(mut self, runtime: inputs::Runtime, request_timeout: Duration) -> Self {
        self.decisions = Self::decisions(&self.provider, runtime, request_timeout);
        self
    }

    /// The policies other deployments own, which this ACP decides against
    /// their homes rather than its own provider.
    pub fn foreign_policies(&self) -> &Arc<ForeignPolicies> {
        &self.foreign
    }

    /// The document ACP of the home that owns `policy_id`, when another
    /// deployment does.
    fn home(&self, policy_id: &str) -> Option<Arc<VeraDocumentACP>> {
        self.foreign.route(policy_id)
    }

    /// Refuses `operation` under `policy_id` when another deployment owns
    /// it: this node submits nothing to that home.
    fn owned_here(&self, policy_id: &str, operation: &str) -> Result<()> {
        if self.foreign.owns_elsewhere(policy_id) {
            return Err(acp::Error::ForeignPolicy {
                policy: policy_id.to_owned(),
                operation: operation.to_owned(),
            });
        }
        Ok(())
    }

    /// The metrics of remote decisions.
    pub fn decision_stats(&self) -> &inputs::Stats {
        self.decisions.stats()
    }

    /// The DID the provider itself acts as, for a provider that has one.
    pub fn self_did(&self) -> Option<String> {
        self.provider.self_did()
    }

    /// Stage this node's local worker key in its configured keyring and
    /// produce a request for operator approval. Restart to load the approved key.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn stage_hybrid_worker(
        &self,
    ) -> crate::Result<vera_client::administration::CommandKeyChange> {
        self.provider.stage_hybrid_worker().await
    }

    /// Whether the active branch certifies the first-generation hybrid key held
    /// by this worker, including a staged key whose enrollment receipt was lost.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn hybrid_worker_enrolled(&self) -> crate::Result<bool> {
        self.provider.hybrid_worker_enrolled().await
    }

    /// Stage a replacement for the specified certified worker generation.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn stage_hybrid_worker_rotation(
        &self,
        expected_generation: std::num::NonZeroU64,
    ) -> crate::Result<vera_client::administration::CommandKeyChange> {
        self.provider
            .stage_hybrid_worker_rotation(expected_generation)
            .await
    }

    /// Submit the staged replacement using the currently enrolled key. Restart
    /// after certification to use the replacement for subsequent commands.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn rotate_hybrid_worker(
        &self,
        change: &vera_client::administration::CommandKeyChange,
    ) -> crate::Result<()> {
        self.provider.rotate_hybrid_worker(change).await
    }

    /// Submit a sealed bulletin operation as the native worker and verify its receipt.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn submit_sealed_bulletin(
        &self,
        command: crate::vera_rs::SealedBulletinCommand<'_>,
    ) -> Result<vera_domain::ExecutionReceipt, crate::vera_rs::SealedBulletinError> {
        self.provider.submit_sealed_bulletin(command).await
    }

    /// Submit a sealed bulletin operation and return its verified receipt and revision.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn submit_sealed_bulletin_with_revision(
        &self,
        command: crate::vera_rs::SealedBulletinCommand<'_>,
    ) -> Result<crate::vera_rs::SealedBulletinConfirmation, crate::vera_rs::SealedBulletinError>
    {
        self.provider
            .submit_sealed_bulletin_with_revision(command)
            .await
    }

    /// Publish the prepared ciphertext or recover its already certified post ID.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn publish_sealed_bulletin_post(
        &self,
        post: &crate::vera_rs::SealedPost,
    ) -> Result<String, crate::vera_rs::SealedBulletinError> {
        self.provider.publish_sealed_bulletin_post(post).await
    }

    /// Publish ciphertext and return its certified revision.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn publish_sealed_bulletin_with_revision(
        &self,
        post: &crate::vera_rs::SealedPost,
    ) -> Result<crate::vera_rs::SealedBulletinPublication, crate::vera_rs::SealedBulletinError>
    {
        self.provider
            .publish_sealed_bulletin_with_revision(post)
            .await
    }

    /// Encrypt a native bulletin publication for currently certified keys.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn prepare_sealed_bulletin_post(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
    ) -> Result<crate::vera_rs::SealedPost, crate::vera_rs::SealedBulletinError> {
        self.provider
            .prepare_sealed_bulletin_post(namespace, publisher, devices, plaintext)
            .await
    }

    /// Encrypt only after the light client verifies the supplied reader-policy revision.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn prepare_sealed_bulletin_at_least(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
        minimum_revision: u64,
    ) -> Result<crate::vera_rs::SealedPost, crate::vera_rs::SealedBulletinError> {
        self.provider
            .prepare_sealed_bulletin_at_least(
                namespace,
                publisher,
                devices,
                plaintext,
                minimum_revision,
            )
            .await
    }

    /// Prove the exact reader-policy revision is retained before sealing.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn prepare_sealed_bulletin_after(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
        fence: &crate::vera_rs::SealedBulletinFence,
    ) -> Result<crate::vera_rs::SealedPost, crate::vera_rs::SealedBulletinError> {
        self.provider
            .prepare_sealed_bulletin_after(namespace, publisher, devices, plaintext, fence)
            .await
    }

    /// Prove the exact publication revision is retained before opening.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn open_sealed_bulletin_after(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &crate::vera_rs::DeviceEncryptionKey,
        fence: &crate::vera_rs::SealedBulletinFence,
    ) -> Result<Option<Vec<u8>>, crate::vera_rs::SealedBulletinError> {
        self.provider
            .open_sealed_bulletin_after(namespace, post_id, device, key, fence)
            .await
    }

    /// Sign a local device's acceptance of `key` as its sealed bulletin
    /// reader key in `namespace`. The namespace owner submits the result
    /// when it sets the reader.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn prove_sealed_bulletin_reader(
        &self,
        namespace: &str,
        device: &ed25519_dalek::SigningKey,
        key: &crate::vera_rs::DeviceEncryptionKey,
    ) -> Result<crate::vera_rs::ReaderPossession, crate::vera_rs::SealedBulletinError> {
        self.provider
            .prove_sealed_bulletin_reader(namespace, device, key)
            .await
    }

    /// Authenticate and open a sealed bulletin publication for a local device.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn open_sealed_bulletin_post(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &crate::vera_rs::DeviceEncryptionKey,
    ) -> Result<Option<Vec<u8>>, crate::vera_rs::SealedBulletinError> {
        self.provider
            .open_sealed_bulletin_post(namespace, post_id, device, key)
            .await
    }

    /// Open a publication at or above the specified verified revision.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(crate_result, reason = "hosts branch on the sealed bulletin refusal")
    )]
    pub async fn open_sealed_bulletin_at_least(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &crate::vera_rs::DeviceEncryptionKey,
        minimum_revision: u64,
    ) -> Result<Option<Vec<u8>>, crate::vera_rs::SealedBulletinError> {
        self.provider
            .open_sealed_bulletin_at_least(namespace, post_id, device, key, minimum_revision)
            .await
    }

    /// Create a policy on Vera, its ID derived from `nonce` where the
    /// provider derives one. Returns the policy ID. A policy routed to
    /// another deployment's home, or being routed, is refused before
    /// anything is sent ([`ProviderError::PolicyRoutedElsewhere`]). So the
    /// ID is known before the create, a nonce is drawn here when none is
    /// given; a create whose ID cannot be known beforehand is refused while
    /// any policy is routed (`ForeignPolicies::begin_create`). While the
    /// create is in flight no route to its policy is taken.
    ///
    /// The provider creates as its own actor, which owns the policy. A
    /// nonce names the policy that actor gets, so one supplied by another
    /// caller is refused: the ID that caller computed from its own DID is
    /// not the one it would get. Without a nonce any permitted caller adds
    /// a policy the actor owns.
    pub async fn add_policy(
        &self,
        creator_did: &str,
        policy_yaml: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> crate::Result<String> {
        if let (Some(_), Some(actor)) = (nonce, self.provider.self_did()) {
            if !crate::vera_rs::did_spelling::same_actor(creator_did, &actor) {
                return Err(ProviderError::Config(format!(
                    "a policy nonce names the policy the node's actor {actor} creates; \
                     {creator_did} is not that actor"
                )));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let (nonce, predicted) = self.named_create(policy_yaml, nonce)?;
        // WASM has no native provider or public route installation API.
        #[cfg(target_arch = "wasm32")]
        let predicted: Option<String> = None;
        let create = self.foreign.begin_create(predicted.as_deref())?;
        let yaml = policy_yaml.to_owned();
        let id = self
            .remote(move |provider| async move {
                let _create = create;
                provider.create_policy(&yaml, nonce).await
            })
            .await?;
        if let Some(predicted) = predicted {
            if route_key(&predicted)? != route_key(&id)? {
                return Err(ProviderError::Query(format!(
                    "the provider created policy {id}, not {predicted}, which its nonce names"
                )));
            }
        }
        Ok(id)
    }

    /// The nonce a create is sent with, drawn when none is given and the
    /// provider derives IDs as its actor, and the ID it names. The ID is
    /// unknown for a provider with no actor, and for a definition that does
    /// not compile, which the provider refuses too; while any policy is
    /// routed elsewhere, such a definition is refused here.
    #[cfg(not(target_arch = "wasm32"))]
    fn named_create(
        &self,
        policy_yaml: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> std::result::Result<(Option<acp::PolicyNonce>, Option<String>), ProviderError> {
        let Some(actor) = self.provider.self_did() else {
            return Ok((nonce, None));
        };
        let nonce = nonce.unwrap_or_else(|| acp::PolicyNonce(vera_client::random_policy_nonce().0));
        match crate::vera_rs::predict_policy_id(policy_yaml, nonce, &actor) {
            Ok(id) => Ok((Some(nonce), Some(id))),
            Err(error) if !self.foreign.policies().is_empty() => Err(error),
            Err(_) => Ok((Some(nonce), None)),
        }
    }

    /// The policy `policy_id`, read from the home of the deployment that
    /// owns it.
    pub async fn get_policy(&self, policy_id: &str) -> crate::Result<Option<acp::Policy>> {
        match self.home(policy_id) {
            Some(home) => home.read_policy(policy_id).await,
            None => self.read_policy(policy_id).await,
        }
    }

    /// The policy `policy_id` as this ACP's own provider holds it.
    async fn read_policy(&self, policy_id: &str) -> crate::Result<Option<acp::Policy>> {
        let id = policy_id.to_owned();
        let Some(info) = self
            .remote(move |provider| async move { provider.query_policy(&id).await })
            .await?
        else {
            return Ok(None);
        };

        let Some(raw_policy) = info.raw_policy else {
            return Err(ProviderError::Query(format!(
                "policy '{}' is not available from the configured provider",
                policy_id
            )));
        };

        acp::policy_yaml::check_duplicate_yaml_keys(&raw_policy)
            .map_err(|e| ProviderError::Query(format!("policy parse: {}", e)))?;
        let parsed = acp::policy_yaml::parse_policy_yaml(&raw_policy)
            .map_err(|e| ProviderError::Query(format!("policy parse: {}", e)))?;
        let mut policy = acp::policy_yaml::build_policy(&parsed, 1)
            .map_err(|e| ProviderError::Query(format!("policy parse: {}", e)))?;
        policy.id = info.id;
        Ok(Some(policy))
    }

    async fn create_bearer_token(&self, did: &str) -> std::result::Result<String, acp::Error> {
        let context =
            defra_core::RequestContext::bound_or_ambient(self.context.as_ref()).into_owned();
        let did = did.to_owned();
        self.remote(
            move |provider| async move { provider.create_bearer_token_as(&context, &did).await },
        )
        .await
        .map_err(provider_err)
    }

    async fn object_owner(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> std::result::Result<(bool, String), acp::Error> {
        let [policy, resource, doc] = owned([policy_id, resource_name, doc_id]);
        self.remote(move |provider| async move {
            provider.query_object_owner(&policy, &resource, &doc).await
        })
        .await
        .map_err(provider_err)
    }

    async fn object_registration(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> std::result::Result<ObjectRegistration, acp::Error> {
        if let Some(home) = self.home(policy_id) {
            return Box::pin(home.object_registration(policy_id, resource_name, doc_id)).await;
        }
        self.own_object_registration(policy_id, resource_name, doc_id)
            .await
    }

    /// [`Self::object_registration`] read from this ACP's own provider,
    /// whatever the routes say: the answer is this provider's and no other's.
    async fn own_object_registration(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> std::result::Result<ObjectRegistration, acp::Error> {
        let [policy, resource, doc] = owned([policy_id, resource_name, doc_id]);
        self.remote(move |provider| async move {
            provider
                .query_object_registration(&policy, &resource, &doc)
                .await
        })
        .await
        .map_err(provider_err)
    }

    /// The provider round trip `call` makes, run where round trips run: a
    /// call on a pool worker crosses to the network, whose reactor the
    /// provider's client needs ([`inputs::Runtime::hand_off`]).
    async fn remote<T, F, Fut>(&self, call: F) -> crate::Result<T>
    where
        F: RemoteCallback<T, Fut> + MaybeSend + 'static,
        Fut: Future<Output = crate::Result<T>> + MaybeSend + 'static,
        T: MaybeSend + 'static,
    {
        let provider = Arc::clone(&self.provider);
        self.decisions
            .runtime()
            .hand_off(move || call(provider))
            .await
            .unwrap_or_else(|| {
                Err(ProviderError::Unavailable(
                    "the request did not complete; try again".into(),
                ))
            })
    }

    pub fn acp_light_client_status(&self) -> crate::Result<AcpLightClientStatus> {
        self.provider.acp_light_client_status()
    }

    /// What lets the node send a command as `actor`: its own key for
    /// `actor`, or the delegation the request this ACP serves carries for
    /// it. One the request presents as bound to one request
    /// ([`RequestContext::with_request_delegation`](defra_core::RequestContext::with_request_delegation))
    /// counts for `command` when it names it, and for nothing when no
    /// command is given; presented as a plain delegation it counts for
    /// nothing at all.
    fn authority(
        &self,
        actor: &Did,
        command: Option<&crate::PolicyCommand<'_>>,
    ) -> Result<acp::OwedAuthority> {
        let canonical = self.provider.canonical_actor(actor.as_str());
        if self.provider.holds_key_for(actor.as_str()) || self.provider.holds_key_for(&canonical) {
            return Ok(acp::OwedAuthority::NodeKey);
        }
        let unavailable = |reason: String| acp::Error::OwedAuthorityUnavailable {
            actor: actor.to_string(),
            reason,
        };
        let token = self
            .bearer_token_for(actor.as_str())
            .or_else(|| self.bearer_token_for(&canonical))
            .ok_or_else(|| {
                unavailable(
                    "the node holds no key for it and the request carries no delegation".into(),
                )
            })?;
        // Presented as bound to one request, the token counts for the
        // command it names and is never taken as a plain delegation.
        if defra_core::RequestContext::bound_or_ambient(self.context.as_ref())
            .bearer_names_request()
        {
            let bound =
                command.and_then(|command| self.request_bound(actor.as_str(), &token, command));
            return match bound {
                Some(Ok(())) => Ok(acp::OwedAuthority::Delegation { token }),
                Some(Err(refusal)) => Err(refusal),
                None if command.is_some() => Err(unavailable(
                    "the delegation presented as bound to one request is bound to none".into(),
                )),
                None => Err(unavailable(
                    "a delegation bound to one request names no command of this write".into(),
                )),
            };
        }
        match self.provider.caller_of_delegation(&token) {
            Some(Ok(caller)) if self.provider.canonical_actor(caller.did.as_str()) == canonical => {
                Ok(acp::OwedAuthority::Delegation { token })
            }
            Some(Ok(caller)) => Err(unavailable(format!(
                "the request's delegation is signed by {}",
                caller.did
            ))),
            Some(Err(error)) => Err(request_bound::delegation_refused(actor.as_str(), error)),
            None if self.provider.delegation_audience().is_some() => Err(unavailable(
                "the request's token is not a delegation to this node".into(),
            )),
            // A verified write is staged on a credential the node checked,
            // and a provider that takes no delegation gives it nothing to
            // check a token against.
            None if defra_core::RequestContext::bound_or_ambient(self.context.as_ref())
                .transactional_authority_required() =>
            {
                Err(unavailable(
                    "this provider cannot verify a delegation for a verified write".into(),
                ))
            }
            // A provider that takes no delegation is passed its caller's token.
            None => Ok(acp::OwedAuthority::Delegation { token }),
        }
    }
}

fn did_to_subject(target: &Did) -> SubjectRef {
    if target.as_str() == "*" {
        SubjectRef::AllActors
    } else {
        SubjectRef::Actor(target.as_str().to_string())
    }
}

/// Lowers an actor [`Subject`] (`Entity`/`Wildcard`) to the bare-DID actor the
/// existing relationship path operates on. Non-actor subjects must be routed to
/// the structured `*_relationship_subject` provider methods instead.
fn subject_to_actor_did(target: &Subject) -> Did {
    match target {
        Subject::Wildcard => Did::wildcard(),
        Subject::Entity(did) => Did::new_unchecked(did.to_string()),
        _ => Did::new_unchecked(String::new()),
    }
}

/// Borrowed arguments made owned, for a round trip that may cross to the
/// network.
fn owned<const N: usize>(parts: [&str; N]) -> [String; N] {
    parts.map(str::to_owned)
}

/// A provider's failure as document ACP reports it. One that says the
/// provider was not reached keeps saying so, since a caller may act on it.
/// A registration's refusal: [`acp::Error::CreateNotAuthorized`] when the
/// provider says its creator may not create the document in its collection
/// (vera.rs's `AcpError::CreateNotAuthorized`, "<actor> may not create
/// <resource>/<id> in its collection"), else as [`provider_err`] reads it.
fn registration_err(doc_id: &str, error: ProviderError) -> acp::Error {
    let text = error.to_string();
    if !matches!(error, ProviderError::Unavailable(_))
        && text.contains(" may not create ")
        && text.contains(" in its collection")
    {
        return acp::Error::CreateNotAuthorized {
            doc_id: doc_id.to_owned(),
            reason: text,
        };
    }
    provider_err(error)
}

/// A policy read's failure. A provider that was not reached stays
/// [`acp::Error::ProviderUnavailable`], so a caller may try again and HTTP
/// answers 503; any other failure keeps its cause as a remote policy error.
fn remote_policy_err(error: ProviderError) -> acp::Error {
    match error {
        ProviderError::Unavailable(reason) => acp::Error::ProviderUnavailable(reason),
        other => acp::Error::RemotePolicy(Box::new(other)),
    }
}

fn provider_err(error: impl std::borrow::Borrow<ProviderError>) -> acp::Error {
    match error.borrow() {
        ProviderError::Unavailable(reason) => acp::Error::ProviderUnavailable(reason.clone()),
        ProviderError::RelationshipObservationDenied => acp::Error::NotManager {
            operation: "observe relationship".into(),
        },
        other => acp::Error::Storage(format!("Vera: {other}")),
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl acp::RemotePolicies for VeraDocumentACP {
    async fn verify_transport_sentinel(
        &self,
        query: &acp::TransportSentinelQuery,
    ) -> acp::Result<bool> {
        if let Some(home) = self.home(&query.policy) {
            return acp::RemotePolicies::verify_transport_sentinel(&*home, query).await;
        }
        self.provider
            .verify_transport_sentinel(query)
            .await
            .map_err(|error| match error {
                ProviderError::Unavailable(_) | ProviderError::ProofsOvertaken(_) => {
                    acp::AssignmentReadError::Unavailable(error.to_string())
                }
                ProviderError::Unsupported(_) => acp::AssignmentReadError::Unsupported,
                _ => acp::AssignmentReadError::Invalid(error.to_string()),
            })
            .map_err(Into::into)
    }
    async fn certified_assignments(
        &self,
        query: &acp::AssignmentQuery,
    ) -> acp::Result<acp::CertifiedAssignments> {
        if let Some(home) = self.home(&query.policy) {
            return home.certified_assignments(query).await;
        }
        let floor = query
            .not_before
            .as_ref()
            .map(|position| crate::AssignmentPosition {
                term: position.term,
                height: position.height,
                block_hash: position.block_hash.clone(),
            });
        let result = self
            .provider
            .read_certified_assignments(crate::AssignmentQuery {
                policy: &query.policy,
                resource: &query.resource,
                relation: &query.relation,
                subject: &query.subject,
                issuer: &query.issuer,
                not_before: floor.as_ref(),
            })
            .await
            .map_err(|error| match error {
                ProviderError::Unavailable(_) | ProviderError::ProofsOvertaken(_) => {
                    acp::AssignmentReadError::Unavailable(error.to_string())
                }
                ProviderError::Unsupported(_) => acp::AssignmentReadError::Unsupported,
                _ => acp::AssignmentReadError::Invalid(error.to_string()),
            })?;
        Ok(acp::CertifiedAssignments {
            object_ids: result.object_ids,
            position: acp::AssignmentPosition {
                term: result.position.term,
                height: result.position.height,
                block_hash: result.position.block_hash,
            },
            timestamp: result.timestamp,
            module_state_root: result.module_state_root,
        })
    }
    async fn add_policy(
        &self,
        creator: &str,
        policy: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> acp::Result<String> {
        VeraDocumentACP::add_policy(self, creator, policy, nonce)
            .await
            .map_err(|error| acp::Error::RemotePolicy(Box::new(error)))
    }

    async fn get_policy(&self, policy_id: &str) -> acp::Result<Option<acp::Policy>> {
        VeraDocumentACP::get_policy(self, policy_id)
            .await
            .map_err(remote_policy_err)
    }

    fn light_client_status(&self) -> acp::Result<acp::LightClientStatus> {
        let status = self
            .acp_light_client_status()
            .map_err(|error| acp::Error::RemotePolicy(Box::new(error)))?;
        Ok(node_status(status, self.provider.delegation_audience()))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for VeraDocumentACP {
    fn is_foreign_policy(&self, policy_id: &str) -> bool {
        self.foreign.owns_elsewhere(policy_id)
    }

    fn watch_object_changes(&self, listener: Arc<dyn acp::ObjectChangeListener>) {
        self.foreign.watch(listener);
    }

    async fn verify_transport_sentinel(&self, query: &acp::TransportSentinelQuery) -> Result<bool> {
        if let Some(home) = self.home(&query.policy) {
            return home.verify_transport_sentinel(query).await;
        }
        self.provider
            .verify_transport_sentinel(query)
            .await
            .map_err(provider_err)
    }
    fn caller_of_delegation(&self, token: &str) -> Option<acp::Result<identity::auth::Caller>> {
        Some(
            self.provider
                .caller_of_delegation(token)?
                .map_err(|error| acp::Error::Delegation(Box::new(error))),
        )
    }

    fn bind_request(&self, context: &defra_core::RequestContext) -> Option<Arc<dyn DocumentACP>> {
        Some(Arc::new(Self {
            provider: Arc::clone(&self.provider),
            decisions: self.decisions.clone(),
            context: Some(context.clone()),
            foreign: Arc::clone(&self.foreign),
        }))
    }

    fn bearer_token_for(&self, did: &str) -> Option<String> {
        defra_core::RequestContext::bound_or_ambient(self.context.as_ref()).bearer_token_for(did)
    }

    fn canonical_actor(&self, did: &Did) -> Did {
        Did::new_unchecked(self.provider.canonical_actor(did.as_str()))
    }

    fn own_actor(&self) -> Option<Did> {
        self.provider
            .self_did()
            .map(|did| Did::new_unchecked(self.provider.canonical_actor(&did)))
    }

    fn submits_subject(&self, subject: &Subject) -> bool {
        match subject {
            Subject::Entity(_) | Subject::Wildcard => true,
            Subject::EntitySet { .. } => self.provider.takes_subject_commands(),
            _ => false,
        }
    }

    fn owed_authority(&self, actor: &Did) -> Result<acp::OwedAuthority> {
        self.authority(actor, None)
    }

    fn command_authority(
        &self,
        actor: &Did,
        command: acp::ProviderCommand<'_>,
    ) -> Result<acp::OwedAuthority> {
        request_bound::with_policy_command(command, |command| self.authority(actor, command))
    }

    fn request_bound_authority(
        &self,
        actor: &Did,
        token: &str,
        command: acp::ProviderCommand<'_>,
    ) -> Result<acp::OwedAuthority> {
        if self.provider.delegation_audience().is_none() {
            return self.command_authority(actor, command);
        }
        let unavailable = |reason: &str| acp::Error::OwedAuthorityUnavailable {
            actor: actor.to_string(),
            reason: reason.to_string(),
        };
        request_bound::with_policy_command(command, |command| {
            let bound =
                command.and_then(|command| self.request_bound(actor.as_str(), token, command));
            match bound {
                Some(Ok(())) => Ok(acp::OwedAuthority::Delegation {
                    token: token.to_string(),
                }),
                Some(Err(refusal)) => Err(refusal),
                None if command.is_some() => Err(unavailable(
                    "the delegation presented as bound to one request is bound to none",
                )),
                None => Err(unavailable(
                    "a delegation bound to one request names no command of this write",
                )),
            }
        })
    }

    async fn submit_owed_change(&self, change: &acp::OwedChange) -> acp::Submission {
        owed::submit(self, change).await
    }

    async fn observe_actor_relationship(
        &self,
        observation: acp::ActorRelationshipObservation<'_>,
    ) -> Result<bool> {
        if let Some(home) = self.home(observation.policy) {
            return home.observe_actor_relationship(observation).await;
        }
        if observation.requester.is_wildcard() || observation.target.is_wildcard() {
            return Err(acp::Error::PermissionDenied(
                "an explicit actor DID is required".into(),
            ));
        }
        let [requester, actor, policy, resource, object, relation] = owned([
            observation.requester.as_str(),
            observation.target.as_str(),
            observation.policy,
            observation.resource,
            observation.document,
            observation.relation,
        ]);
        self.remote(move |provider| async move {
            provider
                .query_actor_relationship(ActorRelationshipQuery {
                    requester: &requester,
                    actor: &actor,
                    policy: &policy,
                    resource: &resource,
                    object: &object,
                    relation: &relation,
                })
                .await
        })
        .await
        .map_err(provider_err)
    }

    /// The provider's journal, when its worker keeps one, behind this ACP
    /// bound to no request: owed changes are sent with what was recorded
    /// with them, never with a request's credentials.
    fn owed_journal(&self) -> Option<Arc<dyn acp::OwedJournal>> {
        if !self.provider.journals_owed_requests() {
            return None;
        }
        let acp = Arc::new(Self {
            provider: Arc::clone(&self.provider),
            decisions: self.decisions.clone(),
            context: None,
            foreign: Arc::clone(&self.foreign),
        });
        Some(Arc::new(owed_journal::VeraOwedJournal { acp }))
    }

    async fn replica_group_member(&self, group: &acp::ReplicaGroup, signer: &Did) -> Result<bool> {
        if let Some(home) = self.home(&group.policy) {
            return home.replica_group_member(group, signer).await;
        }
        let (group, signer) = (group.clone(), signer.clone());
        self.remote(
            move |provider| async move { provider.replica_group_member(&group, &signer).await },
        )
        .await
        .map_err(provider_err)
    }

    async fn check_named_permission(
        &self,
        subject: &Did,
        permission: &str,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        if let Some(home) = self.home(policy_id) {
            return home
                .check_named_permission(subject, permission, policy_id, resource_name, doc_id)
                .await;
        }
        let [policy, resource, object, permission, actor] = owned([
            policy_id,
            resource_name,
            doc_id,
            permission,
            subject.as_str(),
        ]);
        self.remote(move |provider| async move {
            provider
                .verify_access(&policy, &resource, &object, &permission, &actor)
                .await
        })
        .await
        .map_err(provider_err)
    }

    fn unregistered_documents_are_public(&self) -> bool {
        self.provider.unregistered_documents_are_public()
    }

    fn vera_mode(&self) -> bool {
        true
    }

    fn proves_decisions(&self) -> bool {
        self.provider.proves_decisions()
    }

    async fn register_doc_object(
        &self,
        identity: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relationships: &[acp::DerivedRelationship],
    ) -> Result<()> {
        self.owned_here(policy_id, "a registration")?;
        let bearer_token = self.create_bearer_token(identity.as_str()).await?;
        self.admit_for(
            identity.as_str(),
            &bearer_token,
            &PolicyCommand {
                policy_id,
                resource: resource_name,
                object_id: doc_id,
                action: PolicyAction::register(relationships),
            },
        )?;
        let [policy, resource, doc] = owned([policy_id, resource_name, doc_id]);
        let relationships = relationships.to_vec();
        self.remote(move |provider| async move {
            provider
                .register_object(&bearer_token, &policy, &resource, &doc, &relationships)
                .await
        })
        .await
        .map_err(|error| registration_err(doc_id, error))?;
        Ok(())
    }

    async fn register_objects(
        &self,
        identity: &Did,
        objects: &[acp::AcpObject<'_>],
    ) -> acp::Result<()> {
        for object in objects {
            self.owned_here(object.policy_id, "a registration")?;
        }
        Ok(self.register_listed(identity, objects).await?)
    }

    async fn register_view_objects(
        &self,
        identity: &Did,
        objects: &[acp::AcpObject<'_>],
    ) -> acp::ViewRegistrationAnswer {
        for object in objects {
            if let Err(error) = self.owned_here(object.policy_id, "a registration") {
                return acp::ViewRegistrationAnswer {
                    result: Err(error),
                    created: Vec::new(),
                    unattributed: Vec::new(),
                    receipts: Vec::new(),
                };
            }
        }
        self.register_view_listed(identity, objects).await
    }

    fn view_registration_batch_limit(&self) -> Option<std::num::NonZeroUsize> {
        self.provider
            .binds_view_registrations()
            .then(|| std::num::NonZeroUsize::new(crate::provider::MAX_REGISTRATIONS_PER_REQUEST))
            .flatten()
    }

    fn view_journal_id(&self) -> Option<acp::ViewJournalId> {
        self.provider.view_journal_id()
    }

    async fn register_bound_view_objects(
        &self,
        identity: &Did,
        objects: &[acp::AcpObject<'_>],
        attempts: &[acp::ViewRegistrationAttempt],
        dispatch: &dyn acp::ViewRegistrationDispatch,
    ) -> (
        acp::ViewRegistrationAnswer,
        Vec<acp::ViewRegistrationHandoff>,
    ) {
        for object in objects {
            if let Err(error) = self.owned_here(object.policy_id, "a registration") {
                return (
                    acp::ViewRegistrationAnswer {
                        result: Err(error),
                        created: Vec::new(),
                        unattributed: Vec::new(),
                        receipts: Vec::new(),
                    },
                    Vec::new(),
                );
            }
        }
        self.register_view_attempts(identity, objects, attempts, Some(dispatch))
            .await
    }

    async fn view_registration_outcome(
        &self,
        id: acp::AppAttemptId,
    ) -> Result<acp::ViewRegistrationLookup> {
        self.remote(move |provider| async move { provider.view_registration_outcome(id).await })
            .await
            .map_err(provider_err)
    }

    async fn acknowledge_view_registration(
        &self,
        handoff: acp::ViewRegistrationHandoff,
    ) -> Result<()> {
        self.remote(
            move |provider| async move { provider.acknowledge_view_registration(handoff).await },
        )
        .await
        .map_err(provider_err)
    }

    async fn is_doc_registered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        if let Some(home) = self.home(policy_id) {
            return home
                .is_doc_registered(policy_id, resource_name, doc_id)
                .await;
        }
        let (is_registered, _owner) = self.object_owner(policy_id, resource_name, doc_id).await?;
        Ok(is_registered)
    }

    async fn is_doc_unregistered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        Ok(matches!(
            self.object_registration(policy_id, resource_name, doc_id)
                .await?,
            ObjectRegistration::Absent
        ))
    }

    async fn is_doc_archived(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        Ok(matches!(
            self.object_registration(policy_id, resource_name, doc_id)
                .await?,
            ObjectRegistration::Archived
        ))
    }

    async fn is_doc_registered_or_public(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        Ok(self
            .document_registration(policy_id, resource_name, doc_id)
            .await?
            == acp::DocumentRegistration::Live)
    }

    /// One certified registration read decides the state. Vera alone never
    /// says an absent object is public: its creator's registration may be
    /// on its way, and only the node's record of the document's signed
    /// first block tells the two apart (`acp::unowned`).
    async fn document_registration(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<acp::DocumentRegistration> {
        Ok(
            match self
                .object_registration(policy_id, resource_name, doc_id)
                .await?
            {
                ObjectRegistration::Live(_) => acp::DocumentRegistration::Live,
                ObjectRegistration::Absent if self.provider.unregistered_documents_are_public() => {
                    acp::DocumentRegistration::Awaited
                }
                ObjectRegistration::Absent
                | ObjectRegistration::Archived
                | ObjectRegistration::RetiredPolicy => acp::DocumentRegistration::Closed,
            },
        )
    }

    fn policy_home(&self, policy_id: &str) -> String {
        self.foreign.home_of(policy_id).unwrap_or_default()
    }

    /// One certified registration read gives the state and the owner
    /// together. The home and the provider that answers come from one read
    /// of the route, so the observation always names the home that gave it.
    /// An object the provider does not hold is `Public` where absence is
    /// public and `Closed` where it is sealed, as an archived one or one of a
    /// retired policy is: a home that cannot tell an archived object from one
    /// never registered reports both the same, and neither is awaited.
    async fn observe_registration(
        &self,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
    ) -> Result<acp::RegistrationObservation> {
        let routed = self.foreign.routed(policy_id);
        let (home, answering) = match &routed {
            Some((home, acp)) => (home.clone(), acp.as_ref()),
            None => (String::new(), self),
        };
        let registration =
            Box::pin(answering.own_object_registration(policy_id, resource_name, object_id))
                .await?;
        let (state, owner) = match registration {
            ObjectRegistration::Live(owner) => (
                acp::DocumentRegistration::Live,
                Did::new(owner)
                    .ok()
                    .filter(|owner| !owner.is_wildcard())
                    .map(|owner| self.canonical_actor(&owner)),
            ),
            ObjectRegistration::Absent
                if answering.provider.unregistered_documents_are_public() =>
            {
                (acp::DocumentRegistration::Public, None)
            }
            ObjectRegistration::Absent
            | ObjectRegistration::Archived
            | ObjectRegistration::RetiredPolicy => (acp::DocumentRegistration::Closed, None),
        };
        Ok(acp::RegistrationObservation { state, owner, home })
    }

    async fn get_doc_owner(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Option<Did>> {
        if let Some(home) = self.home(policy_id) {
            return home.get_doc_owner(policy_id, resource_name, doc_id).await;
        }
        let (is_registered, owner) = self.object_owner(policy_id, resource_name, doc_id).await?;

        if !is_registered {
            return Ok(None);
        }

        Did::new(&owner)
            .map(Some)
            .map_err(|error| acp::Error::Storage(format!("invalid owner DID: {error}")))
    }

    async fn check_doc_access(
        &self,
        identity: &Identity,
        permission: DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        if let Some(home) = self.home(policy_id) {
            return home
                .check_doc_access(identity, permission, policy_id, resource_name, doc_id)
                .await;
        }
        let actor_did = match identity.did() {
            Some(did) => did.as_str().to_string(),
            None => "did:key:anonymous".to_string(),
        };

        self.decisions
            .get(DecisionKey {
                actor: actor_did,
                policy: policy_id.to_string(),
                resource: resource_name.to_string(),
                object: doc_id.to_string(),
                permission: permission.as_str().to_string(),
                state: self.provider.decision_state(),
            })
            .await
            .map(|(allowed, _)| allowed)
            .map_err(|error| match error {
                inputs::Error::Source(error) => provider_err(error),
                other => acp::Error::Storage(format!("Vera: {other}")),
            })
    }

    async fn create_access_decision(
        &self,
        identity: &Identity,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
        permission: &str,
    ) -> Result<Option<String>> {
        self.owned_here(policy_id, "an access decision")?;
        let Some(actor_did) = identity.did() else {
            return Ok(None);
        };

        let [policy, resource, object, permission, actor] = owned([
            policy_id,
            resource_name,
            object_id,
            permission,
            actor_did.as_str(),
        ]);
        self.remote(move |provider| async move {
            provider
                .create_access_decision(&policy, &resource, &object, &permission, &actor)
                .await
        })
        .await
        .map_err(provider_err)
    }

    async fn add_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relation: &str,
        _managing_relations: &[String],
    ) -> Result<bool> {
        self.owned_here(policy_id, "a relationship change")?;
        let bearer_token = self.create_bearer_token(requestor.as_str()).await?;
        let subject = did_to_subject(target);
        self.admit_for(
            requestor.as_str(),
            &bearer_token,
            &PolicyCommand {
                policy_id,
                resource: resource_name,
                object_id: doc_id,
                action: PolicyAction::SetRelationship {
                    relation,
                    subject: PolicySubject::Actor(&subject),
                },
            },
        )?;
        let [policy, resource, doc, relation] = owned([policy_id, resource_name, doc_id, relation]);
        let result = self
            .remote(move |provider| async move {
                provider
                    .set_relationship(&bearer_token, &policy, &resource, &doc, &relation, &subject)
                    .await
            })
            .await
            .map_err(provider_err)?;

        Ok(result)
    }

    fn stages_archive_on_delete(&self) -> bool {
        self.provider.archives_owed_on_delete()
    }

    async fn archive_doc_object(
        &self,
        actor: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<()> {
        self.owned_here(policy_id, "an archive")?;
        let bearer_token = self.create_bearer_token(actor.as_str()).await?;
        self.admit_for(
            actor.as_str(),
            &bearer_token,
            &PolicyCommand {
                policy_id,
                resource: resource_name,
                object_id: doc_id,
                action: PolicyAction::ArchiveObject,
            },
        )?;
        let [policy, resource, doc] = owned([policy_id, resource_name, doc_id]);
        self.remote(move |provider| async move {
            provider
                .archive_object(&bearer_token, &policy, &resource, &doc)
                .await
        })
        .await
        .map_err(provider_err)?;
        Ok(())
    }

    async fn transfer_doc_object(
        &self,
        actor: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        new_owner: &Did,
    ) -> Result<()> {
        self.owned_here(policy_id, "a transfer")?;
        let bearer_token = self.create_bearer_token(actor.as_str()).await?;
        let new_owner = self.canonical_actor(new_owner).to_string();
        self.admit_for(
            actor.as_str(),
            &bearer_token,
            &PolicyCommand {
                policy_id,
                resource: resource_name,
                object_id: doc_id,
                action: PolicyAction::TransferObject {
                    new_owner: &new_owner,
                },
            },
        )?;
        let [policy, resource, doc] = owned([policy_id, resource_name, doc_id]);
        self.remote(move |provider| async move {
            provider
                .transfer_object(&bearer_token, &policy, &resource, &doc, &new_owner)
                .await
        })
        .await
        .map_err(provider_err)?;
        Ok(())
    }

    async fn delete_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relation: &str,
        _managing_relations: &[String],
    ) -> Result<bool> {
        self.owned_here(policy_id, "a relationship change")?;
        let bearer_token = self.create_bearer_token(requestor.as_str()).await?;
        let subject = did_to_subject(target);
        self.admit_for(
            requestor.as_str(),
            &bearer_token,
            &PolicyCommand {
                policy_id,
                resource: resource_name,
                object_id: doc_id,
                action: PolicyAction::DeleteRelationship {
                    relation,
                    subject: PolicySubject::Actor(&subject),
                },
            },
        )?;
        let [policy, resource, doc, relation] = owned([policy_id, resource_name, doc_id, relation]);
        let result = self
            .remote(move |provider| async move {
                provider
                    .delete_relationship(
                        &bearer_token,
                        &policy,
                        &resource,
                        &doc,
                        &relation,
                        &subject,
                    )
                    .await
            })
            .await
            .map_err(provider_err)?;

        Ok(result)
    }

    async fn add_relationship(
        &self,
        requestor: &Did,
        target: Subject,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool> {
        self.owned_here(policy_id, "a relationship change")?;
        match target {
            Subject::Entity(_) | Subject::Wildcard => {
                let actor = subject_to_actor_did(&target);
                self.add_actor_relationship(
                    requestor,
                    &actor,
                    policy_id,
                    resource_name,
                    doc_id,
                    relation,
                    managing_relations,
                )
                .await
            }
            // A userset or cross-object subject is decided on the
            // requestor's authority, as an actor subject is.
            Subject::EntitySet { .. } => {
                let (kind, sr, so, srel) =
                    zanzibar::encode_subject(&target).map_err(acp::Error::from)?;
                let bearer_token = self.create_bearer_token(requestor.as_str()).await?;
                self.admit_for(
                    requestor.as_str(),
                    &bearer_token,
                    &PolicyCommand {
                        policy_id,
                        resource: resource_name,
                        object_id: doc_id,
                        action: PolicyAction::SetRelationship {
                            relation,
                            subject: PolicySubject::Structured {
                                kind,
                                resource: &sr,
                                object_id: &so,
                                relation: &srel,
                            },
                        },
                    },
                )?;
                let [policy, resource, doc, relation] =
                    owned([policy_id, resource_name, doc_id, relation]);
                let result = self
                    .remote(move |provider| async move {
                        provider
                            .set_relationship_subject_as(
                                &bearer_token,
                                &policy,
                                &resource,
                                &doc,
                                &relation,
                                kind,
                                &sr,
                                &so,
                                &srel,
                            )
                            .await
                    })
                    .await
                    .map_err(provider_err)?;
                Ok(result)
            }
            other => Err(acp::Error::UnsupportedSubject(other.to_string())),
        }
    }

    async fn delete_relationship(
        &self,
        requestor: &Did,
        target: Subject,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool> {
        self.owned_here(policy_id, "a relationship change")?;
        match target {
            Subject::Entity(_) | Subject::Wildcard => {
                let actor = subject_to_actor_did(&target);
                self.delete_actor_relationship(
                    requestor,
                    &actor,
                    policy_id,
                    resource_name,
                    doc_id,
                    relation,
                    managing_relations,
                )
                .await
            }
            // A userset or cross-object subject is decided on the
            // requestor's authority, as an actor subject is.
            Subject::EntitySet { .. } => {
                let (kind, sr, so, srel) =
                    zanzibar::encode_subject(&target).map_err(acp::Error::from)?;
                let bearer_token = self.create_bearer_token(requestor.as_str()).await?;
                self.admit_for(
                    requestor.as_str(),
                    &bearer_token,
                    &PolicyCommand {
                        policy_id,
                        resource: resource_name,
                        object_id: doc_id,
                        action: PolicyAction::DeleteRelationship {
                            relation,
                            subject: PolicySubject::Structured {
                                kind,
                                resource: &sr,
                                object_id: &so,
                                relation: &srel,
                            },
                        },
                    },
                )?;
                let [policy, resource, doc, relation] =
                    owned([policy_id, resource_name, doc_id, relation]);
                let result = self
                    .remote(move |provider| async move {
                        provider
                            .delete_relationship_subject_as(
                                &bearer_token,
                                &policy,
                                &resource,
                                &doc,
                                &relation,
                                kind,
                                &sr,
                                &so,
                                &srel,
                            )
                            .await
                    })
                    .await
                    .map_err(provider_err)?;
                Ok(result)
            }
            other => Err(acp::Error::UnsupportedSubject(other.to_string())),
        }
    }

    async fn unregister_doc_object(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<()> {
        // Shared native ACP objects outlive a local replica's tombstone. The
        // replicated delete can still be rejected elsewhere, so do not revoke
        // shared grants as a side effect of this local document operation.
        // Operators can still archive explicitly through the provider API.
        // A policy another deployment owns is archived on its home, if at
        // all.
        if !self.provider.archive_object_on_document_delete()
            || self.foreign.owns_elsewhere(policy_id)
        {
            return Ok(());
        }

        let (_is_registered, owner_did) =
            self.object_owner(policy_id, resource_name, doc_id).await?;

        if owner_did.is_empty() {
            return Ok(());
        }

        // The node archives as its own actor where the provider names one,
        // else as the object's owner.
        let archive_did = self
            .provider
            .self_did()
            .unwrap_or_else(|| owner_did.clone());
        let bearer_token = self.create_bearer_token(&archive_did).await?;
        let [policy, resource, doc] = owned([policy_id, resource_name, doc_id]);
        self.remote(move |provider| async move {
            provider
                .archive_object(&bearer_token, &policy, &resource, &doc)
                .await
        })
        .await
        .map_err(provider_err)?;

        Ok(())
    }
}

mod foreign_routes;
mod owed;
mod owed_journal;
mod registration_batch;
mod request_bound;
mod status;

use status::node_status;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use owed_journal::MAX_OWED_REQUEST_BYTES;

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl acp::PolicyLookup for VeraDocumentACP {
    async fn get_policy(&self, policy_id: &str) -> acp::Result<Option<acp::Policy>> {
        VeraDocumentACP::get_policy(self, policy_id)
            .await
            .map_err(remote_policy_err)
    }
}

trait RemoteCallback<T, Fut>: FnOnce(Arc<dyn VeraProvider>) -> Fut
where
    Fut: Future<Output = crate::Result<T>> + MaybeSend + 'static,
    T: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T, Fut> RemoteCallback<T, Fut> for CallbackImplementation
where
    Fut: Future<Output = crate::Result<T>> + MaybeSend + 'static,
    T: MaybeSend + 'static,
    CallbackImplementation: FnOnce(Arc<dyn VeraProvider>) -> Fut + ?Sized,
{
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
