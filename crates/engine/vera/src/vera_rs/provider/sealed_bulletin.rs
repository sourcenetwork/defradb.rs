use acp_light_client::{CurrentRecordError, ModuleId, RecordResponse};
use alloy_primitives::B256;
use alloy_sol_types::SolCall as _;
use borsh::BorshDeserialize;
use futures::stream::{self, StreamExt, TryStreamExt};
use vera_client::bulletin::sealed::{
    encode_enable_namespace, encode_publish, encode_set_reader, DeviceEncryptionKey, Header,
    ReaderPossession, RegisteredKey, SealedPost, SealedPostError,
};
use vera_client::BULLETIN_ADDRESS;
use vera_domain::{Block, BlockId, ExecutionReceipt, LightBlock, RefusalKind, RefusingModule};
use vera_modules::bulletin::{abi::IBulletin, keys, sealed::MAX_RECIPIENTS, types::Post};
use vera_modules::vera::devices::{device_key, DeviceRecord};
use zeroize::Zeroizing;

use super::{access_request, submission, verified, ProofReadError, VeraRsProvider};
use crate::vera_rs::follow::ReadScope;
use crate::ProviderError;

const CONCURRENT_PROOFS: usize = 4;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SealedBulletinError {
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Proof(#[from] CurrentRecordError),
    #[error(transparent)]
    Crypto(#[from] SealedPostError),
    #[error("sealed bulletin requires a trusted Vera genesis")]
    GenesisRequired,
    #[error("invalid bulletin namespace or post identifier")]
    InvalidSelection,
    #[error("invalid sealed bulletin recipient keys")]
    InvalidRecipients,
    #[error("sealed bulletin is not enabled for this namespace")]
    NotEnabled,
    #[error("cannot verify the sealed bulletin permission: {0}")]
    PermissionProof(String),
    #[error("the requested record is not a verified sealed publication")]
    InvalidPublication,
    #[error("publication was prepared for a different deployment or worker")]
    PublicationContext,
    #[error("no fresh active Vera revision: {0}")]
    FreshState(String),
    #[error("Vera state changed during the sealed bulletin operation")]
    StateChanged,
    #[error("the sealed bulletin fence names an invalid revision or a different Vera genesis")]
    InvalidFence,
    #[error("sealed bulletin revision {0} was discarded from the active Vera branch")]
    DiscardedFence(u64),
    #[error(
        "cannot verify sealed bulletin revision {revision} on the active Vera branch: {reason}"
    )]
    FenceEvidence { revision: u64, reason: String },
}

/// An exact certified revision to check against the current Vera branch.
/// Share it with the intended reader or publisher over an authenticated channel.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SealedBulletinFence {
    pub genesis_id: B256,
    pub revision: u64,
    pub block_hash: B256,
}

impl SealedBulletinFence {
    fn unavailable(&self, reason: impl std::fmt::Display) -> SealedBulletinError {
        SealedBulletinError::FenceEvidence {
            revision: self.revision,
            reason: reason.to_string(),
        }
    }
}

/// The post ID and a certified revision at which the publication exists.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SealedBulletinPublication {
    /// Content-addressed ID of the published envelope.
    pub id: String,
    /// Height readers can use to wait for the backup to catch up.
    pub revision: u64,
    /// The verified block that proves where the publication exists.
    pub fence: SealedBulletinFence,
}

/// The verified receipt and its revision on the admitted Vera term.
#[derive(Debug, Clone)]
pub struct SealedBulletinConfirmation {
    pub receipt: ExecutionReceipt,
    pub revision: u64,
    pub fence: SealedBulletinFence,
}

/// An operation signed by the provider's native worker. Vera authorizes the
/// worker as the namespace owner or publisher at execution.
pub enum SealedBulletinCommand<'a> {
    RegisterNamespace(&'a str),
    EnableNamespace(&'a str),
    SetReader {
        namespace: &'a str,
        device: [u8; 32],
        /// The device's reader key with its proof that the device accepts
        /// it ([`VeraRsProvider::prove_sealed_bulletin_reader`]), or `None`
        /// to revoke the reader.
        reader: Option<&'a ReaderPossession>,
    },
    Publish(&'a SealedPost),
}

#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "hosts branch on the sealed bulletin refusal (discarded fence, recipients, publication context)"
    )
)]
impl VeraRsProvider {
    /// Journal the signed request before sending and return its verified
    /// receipt, including a certified refusal. Pass the same prepared envelope
    /// to resume a publication whose receipt is still pending.
    pub async fn submit_sealed_bulletin(
        &self,
        command: SealedBulletinCommand<'_>,
    ) -> Result<ExecutionReceipt, SealedBulletinError> {
        Ok(self
            .submit_sealed_bulletin_with_revision(command)
            .await?
            .receipt)
    }

    /// Submit an operation and return the verified revision of its receipt.
    pub async fn submit_sealed_bulletin_with_revision(
        &self,
        command: SealedBulletinCommand<'_>,
    ) -> Result<SealedBulletinConfirmation, SealedBulletinError> {
        self.sealed_bulletin_genesis()?;
        let data = match command {
            SealedBulletinCommand::RegisterNamespace(namespace) => {
                IBulletin::registerNamespaceCall {
                    namespace: namespace_id(namespace)?,
                }
                .abi_encode()
            }
            SealedBulletinCommand::EnableNamespace(namespace) => {
                encode_enable_namespace(&namespace_id(namespace)?)
            }
            SealedBulletinCommand::SetReader {
                namespace,
                device,
                reader,
            } => encode_set_reader(&namespace_id(namespace)?, device, reader),
            SealedBulletinCommand::Publish(post) => {
                self.check_worker_publication(post)?;
                encode_publish(post).map_err(SealedPostError::from)?
            }
        };
        let confirmed = self
            .confirm_module_tx(BULLETIN_ADDRESS, data.into())
            .await?;
        Ok(SealedBulletinConfirmation {
            receipt: confirmed.receipt,
            revision: confirmed.revision,
            fence: self.sealed_fence(confirmed.revision, confirmed.block_hash)?,
        })
    }

    /// Publish these exact ciphertext bytes. An earlier publication that is
    /// still certified can be recovered by ID after the worker has advanced.
    pub async fn publish_sealed_bulletin_post(
        &self,
        post: &SealedPost,
    ) -> Result<String, SealedBulletinError> {
        Ok(self.publish_sealed_bulletin_with_revision(post).await?.id)
    }

    /// Publish the exact envelope and return a certified read fence.
    pub async fn publish_sealed_bulletin_with_revision(
        &self,
        post: &SealedPost,
    ) -> Result<SealedBulletinPublication, SealedBulletinError> {
        self.check_worker_publication(post)?;
        let payload = post.encode().map_err(SealedPostError::from)?;
        let namespace = &post.header.namespace;
        let id = keys::generate_post_id(namespace, &payload);
        if let Some(fence) = self.publication_fence(namespace, &id, &payload).await? {
            return Ok(SealedBulletinPublication {
                id,
                revision: fence.revision,
                fence,
            });
        }

        let command = encode_publish(post).map_err(SealedPostError::from)?;
        let confirmed = self
            .confirm_module_tx(BULLETIN_ADDRESS, command.into())
            .await?;
        if confirmed.receipt.success() {
            return Ok(SealedBulletinPublication {
                id,
                revision: confirmed.revision,
                fence: self.sealed_fence(confirmed.revision, confirmed.block_hash)?,
            });
        }
        // Another call may have submitted these bytes after the absence proof.
        if confirmed.receipt.refusal.as_ref().is_some_and(|refusal| {
            refusal.module == RefusingModule::Bulletin && refusal.kind == RefusalKind::AlreadyExists
        }) {
            if let Some(fence) = self.publication_fence(namespace, &id, &payload).await? {
                return Ok(SealedBulletinPublication {
                    id,
                    revision: fence.revision,
                    fence,
                });
            }
        }
        Err(submission::rejected(&confirmed).into())
    }

    fn check_worker_publication(&self, post: &SealedPost) -> Result<(), SealedBulletinError> {
        if post.header.genesis_id != self.sealed_bulletin_genesis()?
            || post.header.deployment_id != self.deployment
            || post.header.publisher != self.worker_did
            || namespace_id(&post.header.namespace)? != post.header.namespace
        {
            return Err(SealedBulletinError::PublicationContext);
        }
        Ok(())
    }

    async fn publication_fence(
        &self,
        namespace: &str,
        id: &str,
        payload: &[u8],
    ) -> Result<Option<SealedBulletinFence>, SealedBulletinError> {
        let epoch = self.admitted().await?;
        let (root, revision, committed) = self.certified_sealed_post(namespace, id).await?;
        self.check_sealed_bulletin_revision(root, epoch)?;
        match committed {
            None => Ok(None),
            Some(post) if post.payload == payload && post.creator_did == self.worker_did => {
                let hash = revision
                    .block_hash
                    .parse()
                    .map_err(|_| SealedBulletinError::StateChanged)?;
                Ok(Some(self.sealed_fence(revision.height, hash)?))
            }
            Some(_) => Err(SealedBulletinError::InvalidPublication),
        }
    }

    /// Encrypt a body to registered device keys observed at one active state root.
    /// On publication Vera checks current reader authorization and key bindings.
    pub async fn prepare_sealed_bulletin_post(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
    ) -> Result<SealedPost, SealedBulletinError> {
        self.prepare_sealed_bulletin_at_least(namespace, publisher, devices, plaintext, 0)
            .await
    }

    /// Encrypt using certified evidence at or above the holder's sampled
    /// finalized height and the supplied reader-policy revision.
    ///
    /// The configured holder route supplies a live lower bound. Its status
    /// alone cannot prove that the endpoint reported its latest height.
    /// Vera revalidates recipient bindings when certifying publication.
    pub async fn prepare_sealed_bulletin_at_least(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
        minimum_revision: u64,
    ) -> Result<SealedPost, SealedBulletinError> {
        self.prepare_sealed_bulletin_with_floor(
            namespace,
            publisher,
            devices,
            plaintext,
            minimum_revision,
            None,
        )
        .await
    }

    /// Encrypt only after proving the reader-policy revision remains on the active branch.
    pub async fn prepare_sealed_bulletin_after(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
        fence: &SealedBulletinFence,
    ) -> Result<SealedPost, SealedBulletinError> {
        self.check_fence_context(fence)?;
        self.prepare_sealed_bulletin_with_floor(
            namespace,
            publisher,
            devices,
            plaintext,
            fence.revision,
            Some(fence),
        )
        .await
    }

    async fn prepare_sealed_bulletin_with_floor(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
        minimum_revision: u64,
        fence: Option<&SealedBulletinFence>,
    ) -> Result<SealedPost, SealedBulletinError> {
        let namespace = namespace_id(namespace)?;
        let genesis_id = self.sealed_bulletin_genesis()?;
        let epoch = self.admitted().await?;
        if !(1..=MAX_RECIPIENTS).contains(&devices.len()) {
            return Err(SealedBulletinError::InvalidRecipients);
        }
        let mut devices = devices.to_vec();
        devices.sort_unstable();
        if devices.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(SealedBulletinError::InvalidRecipients);
        }
        let mut selection = vec![(
            ModuleId::Bulletin,
            keys::sealed_namespace_policy_key(&namespace),
        )];
        selection.extend(devices.iter().flat_map(|device| {
            [
                (
                    ModuleId::Bulletin,
                    keys::sealed_reader_key(&namespace, device),
                ),
                (ModuleId::Vera, device_key(device)),
            ]
        }));
        let minimum_revision = self
            .wait_for_holder_revision(epoch, minimum_revision, fence)
            .await?;
        let (root, records) = self.sealed_bulletin_records(&selection).await?;
        if records
            .iter()
            .any(|record| record.revision.height < minimum_revision)
        {
            return Err(SealedBulletinError::StateChanged);
        }
        if let Some(fence) = fence {
            self.verify_fence(fence, root, epoch).await?;
        }
        let policy = records[0]
            .record
            .value
            .as_ref()
            .and_then(|wire| std::str::from_utf8(wire).ok())
            .ok_or(SealedBulletinError::NotEnabled)?;
        let mut keys = Vec::with_capacity(devices.len());
        let mut requests = Vec::with_capacity(devices.len());
        for ([reader, admission], device) in records[1..].as_chunks::<2>().0.iter().zip(devices) {
            let key = decode_record::<RegisteredKey>(reader)
                .filter(|key| !key.revoked && key.recipient.device == device)
                .ok_or(SealedBulletinError::InvalidRecipients)?;
            decode_record::<DeviceRecord>(admission)
                .filter(|record| {
                    record.removed.is_none() && record.admission == key.recipient.admission
                })
                .ok_or(SealedBulletinError::InvalidRecipients)?;
            let did = vera_crypto::actor::ed25519_did(&device)
                .map_err(|_| SealedBulletinError::InvalidRecipients)?;
            requests.push(access_request(
                "namespace",
                &namespace,
                "receive_encrypted_post",
                &did,
            )?);
            keys.push(key);
        }
        self.verify_sealed_bulletin_grants(policy, &requests, root)
            .await?;
        self.check_sealed_bulletin_revision(root, epoch)?;
        let header = Header {
            deployment_id: self.deployment,
            genesis_id,
            namespace,
            publisher: publisher.to_owned(),
            envelope_id: [0; 32],
            nonce: [0; 12],
            // Sealing commits to the content key it draws.
            key_commitment: [0; 32],
            recipients: keys.iter().map(|key| key.recipient.clone()).collect(),
        };
        let post = vera_client::bulletin::sealed::seal(header, &keys, plaintext)?;
        self.check_sealed_bulletin_revision(root, epoch)?;
        Ok(post)
    }

    /// Open a certified sealed post with the device's local key. Both the post
    /// and its publication marker must be authenticated at the same state root.
    pub async fn open_sealed_bulletin_post(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &DeviceEncryptionKey,
    ) -> Result<Option<Vec<u8>>, SealedBulletinError> {
        self.open_sealed_bulletin_at_least(namespace, post_id, device, key, 0)
            .await
    }

    /// Open only once the verified replica has reached the supplied publication revision.
    pub async fn open_sealed_bulletin_at_least(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &DeviceEncryptionKey,
        minimum_revision: u64,
    ) -> Result<Option<Vec<u8>>, SealedBulletinError> {
        self.open_sealed_bulletin_with_floor(
            namespace,
            post_id,
            device,
            key,
            minimum_revision,
            None,
        )
        .await
    }

    /// Open only after proving the publication revision remains on the active branch.
    pub async fn open_sealed_bulletin_after(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &DeviceEncryptionKey,
        fence: &SealedBulletinFence,
    ) -> Result<Option<Vec<u8>>, SealedBulletinError> {
        self.check_fence_context(fence)?;
        self.open_sealed_bulletin_with_floor(
            namespace,
            post_id,
            device,
            key,
            fence.revision,
            Some(fence),
        )
        .await
    }

    async fn open_sealed_bulletin_with_floor(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &DeviceEncryptionKey,
        minimum_revision: u64,
        fence: Option<&SealedBulletinFence>,
    ) -> Result<Option<Vec<u8>>, SealedBulletinError> {
        let namespace = namespace_id(namespace)?;
        let genesis_id = self.sealed_bulletin_genesis()?;
        if post_id.len() != 64
            || !post_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(SealedBulletinError::InvalidSelection);
        }
        let epoch = self.admitted().await?;
        let minimum_revision = if fence.is_some() {
            self.wait_for_holder_revision(epoch, minimum_revision, fence)
                .await?
        } else {
            self.wait_for_sealed_bulletin_revision(minimum_revision)
                .await?;
            self.follower.still(epoch, &ReadScope::Unscoped)?;
            minimum_revision
        };
        let (root, revision, committed) = self.certified_sealed_post(&namespace, post_id).await?;
        if revision.height < minimum_revision {
            return Err(SealedBulletinError::StateChanged);
        }
        if let Some(fence) = fence {
            self.verify_fence(fence, root, epoch).await?;
        }
        let plaintext = if let Some(committed) = committed {
            let post = SealedPost::decode(&committed.payload).map_err(SealedPostError::from)?;
            let recipient = post
                .header
                .recipients
                .iter()
                .find(|binding| &binding.device == device)
                .ok_or(SealedBulletinError::InvalidRecipients)?;
            Some(Zeroizing::new(key.open(
                &post,
                recipient,
                self.deployment,
                &genesis_id,
                &namespace,
                &committed.creator_did,
            )?))
        } else {
            None
        };
        self.check_sealed_bulletin_revision(root, epoch)?;
        Ok(plaintext.map(|mut body| std::mem::take(&mut *body)))
    }

    async fn wait_for_holder_revision(
        &self,
        epoch: u64,
        minimum_revision: u64,
        fence: Option<&SealedBulletinFence>,
    ) -> Result<u64, SealedBulletinError> {
        let head = self.client.holder_finalized_head(self.deployment).await?;
        let holder_revision = self
            .trust
            .verified(&head)
            .await
            .map_err(|error| SealedBulletinError::FreshState(error.to_string()))?;
        let floor = reader_revision_floor(
            epoch,
            holder_revision.term,
            holder_revision.height,
            minimum_revision,
        )?;
        self.wait_for_sealed_bulletin_revision(floor)
            .await
            .map_err(|error| match fence {
                Some(fence) => fence.unavailable(error),
                None => error,
            })?;
        self.follower.still(epoch, &ReadScope::Unscoped)?;
        let state = self.refreshed_sealed_bulletin_state().await?;
        if state.term != holder_revision.term
            || (state.height == holder_revision.height
                && state.block_hash != holder_revision.id().0)
        {
            return Err(SealedBulletinError::StateChanged);
        }
        Ok(floor)
    }

    fn sealed_fence(
        &self,
        revision: u64,
        block_hash: B256,
    ) -> Result<SealedBulletinFence, SealedBulletinError> {
        Ok(SealedBulletinFence {
            genesis_id: self.sealed_bulletin_genesis()?.into(),
            revision,
            block_hash,
        })
    }

    fn check_fence_context(&self, fence: &SealedBulletinFence) -> Result<(), SealedBulletinError> {
        if fence.revision == 0
            || fence.block_hash == B256::ZERO
            || fence.genesis_id.0 != self.sealed_bulletin_genesis()?
        {
            return Err(SealedBulletinError::InvalidFence);
        }
        Ok(())
    }

    async fn certified_fence_block(
        &self,
        height: u64,
        fence: &SealedBulletinFence,
    ) -> Result<Block, SealedBulletinError> {
        let light = edge::compat(self.light_client.proof_client().get_light_block(height))
            .await
            .map_err(|error| fence.unavailable(error))?;
        let block = self
            .trust
            .verified(&light)
            .await
            .map_err(|error| fence.unavailable(error))?;
        if block.height != height {
            return Err(fence.unavailable("finalized proof differs from the requested height"));
        }
        Ok(block)
    }

    async fn verify_fence(
        &self,
        fence: &SealedBulletinFence,
        root: B256,
        epoch: u64,
    ) -> Result<(), SealedBulletinError> {
        let state = self.refreshed_sealed_bulletin_state().await?;
        if state.term != epoch || state.module_state_root != root || state.height < fence.revision {
            return Err(SealedBulletinError::StateChanged);
        }
        if state.height == fence.revision {
            return if state.block_hash == fence.block_hash {
                Ok(())
            } else {
                Err(SealedBulletinError::DiscardedFence(fence.revision))
            };
        }

        let current = self.certified_fence_block(state.height, fence).await?;
        if current.id().0 != state.block_hash {
            return Err(SealedBulletinError::StateChanged);
        }
        let proof = self
            .client
            .ancestry_proof(fence.revision, state.height)
            .await
            .map_err(|error| fence.unavailable(error))?;
        if current.has_ancestor(fence.revision, &BlockId(fence.block_hash), &proof) {
            return Ok(());
        }

        // Distinguish a verified replacement from missing or invalid evidence.
        let observed = self.certified_fence_block(fence.revision, fence).await?;
        if current.has_ancestor(fence.revision, &observed.id(), &proof) {
            return Err(SealedBulletinError::DiscardedFence(fence.revision));
        }
        Err(fence.unavailable("ancestry proof does not match the verified active block"))
    }

    async fn wait_for_sealed_bulletin_revision(
        &self,
        minimum_revision: u64,
    ) -> Result<(), SealedBulletinError> {
        if minimum_revision > 0 {
            edge::compat(
                self.light_client
                    .wait_for_height(minimum_revision, self.sync_timeout),
            )
            .await
            .map_err(|error| SealedBulletinError::FreshState(error.to_string()))?;
        }
        Ok(())
    }

    async fn certified_sealed_post(
        &self,
        namespace: &str,
        id: &str,
    ) -> Result<(B256, LightBlock, Option<Post>), SealedBulletinError> {
        let selection = [
            (ModuleId::Bulletin, keys::post_key(namespace, id)),
            (ModuleId::Bulletin, keys::sealed_post_key(namespace, id)),
        ];
        let (root, records) = self.sealed_bulletin_records(&selection).await?;
        let [record, marker]: [RecordResponse; 2] = records
            .try_into()
            .map_err(|_| SealedBulletinError::StateChanged)?;
        let wire = record.record.value.as_deref();
        let marker = marker.record.value.as_ref().map(AsRef::as_ref);
        let revision = record.revision;
        match (wire, marker) {
            (None, None) => Ok((root, revision, None)),
            (Some(wire), Some([1])) => {
                let post = Post::try_from_slice(wire)
                    .map_err(|_| SealedBulletinError::InvalidPublication)?;
                if post.namespace != namespace
                    || post.id != id
                    || keys::generate_post_id(namespace, &post.payload) != id
                {
                    return Err(SealedBulletinError::InvalidPublication);
                }
                Ok((root, revision, Some(post)))
            }
            _ => Err(SealedBulletinError::InvalidPublication),
        }
    }

    fn sealed_bulletin_genesis(&self) -> Result<[u8; 32], SealedBulletinError> {
        self.genesis_id
            .get()
            .copied()
            .filter(|genesis| *genesis != [0; 32])
            .ok_or(SealedBulletinError::GenesisRequired)
    }

    async fn verify_sealed_bulletin_grants(
        &self,
        policy: &str,
        requests: &[acp_light_client::AccessRequest],
        root: B256,
    ) -> Result<(), SealedBulletinError> {
        let minimum = self.refreshed_sealed_bulletin_state().await?.height;
        let queries: Vec<_> = requests
            .iter()
            .map(|request| {
                self.light_client
                    .proof_client()
                    .verify_current_permission(policy, request, minimum)
            })
            .collect();
        let proofs: Vec<_> = edge::compat(
            stream::iter(queries)
                .buffered(CONCURRENT_PROOFS)
                .try_collect(),
        )
        .await
        .map_err(|error| SealedBulletinError::PermissionProof(error.to_string()))?;
        for (revision, allowed) in proofs {
            if revision.module_state_root != root {
                return Err(SealedBulletinError::StateChanged);
            }
            if !allowed {
                return Err(SealedBulletinError::InvalidRecipients);
            }
        }
        Ok(())
    }

    async fn sealed_bulletin_records(
        &self,
        selection: &[(ModuleId, Vec<u8>)],
    ) -> Result<(B256, Vec<RecordResponse>), SealedBulletinError> {
        let records: Vec<RecordResponse> = verified(self.light_client.header_chain(), || async {
            let queries: Vec<_> = selection
                .iter()
                .map(|(module, key)| self.light_client.read_current_record(*module, key))
                .collect();
            edge::compat(
                stream::iter(queries)
                    .buffered(CONCURRENT_PROOFS)
                    .try_collect(),
            )
            .await
            .map_err(ProofReadError::from)
        })
        .await
        .map_err(|error| match error {
            ProofReadError::Current(error) => SealedBulletinError::Proof(error),
            error => SealedBulletinError::FreshState(error.to_string()),
        })?;
        let root = self.sealed_bulletin_root()?;
        if records
            .iter()
            .any(|record| record.revision.module_state_root.parse::<B256>().ok() != Some(root))
        {
            return Err(SealedBulletinError::StateChanged);
        }
        Ok((root, records))
    }

    fn sealed_bulletin_root(&self) -> Result<B256, SealedBulletinError> {
        Ok(self.sealed_bulletin_state()?.module_state_root)
    }

    async fn refreshed_sealed_bulletin_state(
        &self,
    ) -> Result<acp_light_client::SyncState, SealedBulletinError> {
        verified(self.light_client.header_chain(), || async {
            self.light_client
                .header_chain()
                .fresh_state()
                .map_err(|error| ProviderError::Query(error.to_string()))
        })
        .await
        .map_err(|error| SealedBulletinError::FreshState(error.to_string()))
    }

    fn sealed_bulletin_state(&self) -> Result<acp_light_client::SyncState, SealedBulletinError> {
        self.light_client
            .header_chain()
            .fresh_state()
            .map_err(|error| SealedBulletinError::FreshState(error.to_string()))
    }

    fn check_sealed_bulletin_revision(
        &self,
        root: B256,
        epoch: u64,
    ) -> Result<(), SealedBulletinError> {
        if self.sealed_bulletin_root()? != root {
            return Err(SealedBulletinError::StateChanged);
        }
        self.follower.still(epoch, &ReadScope::Unscoped)?;
        Ok(())
    }
}

fn decode_record<T>(response: &RecordResponse) -> Option<T>
where
    T: BorshDeserialize,
{
    T::try_from_slice(response.record.value.as_ref()?).ok()
}

fn namespace_id(namespace: &str) -> Result<String, SealedBulletinError> {
    if namespace.is_empty()
        || namespace == "bulletin/"
        || keys::namespace_id_len(namespace) > vera_modules::bulletin::MAX_NAMESPACE_ID_BYTES
    {
        return Err(SealedBulletinError::InvalidSelection);
    }
    Ok(keys::namespace_id(namespace))
}

fn reader_revision_floor(
    admitted_term: u64,
    holder_term: u64,
    holder_height: u64,
    minimum_revision: u64,
) -> Result<u64, SealedBulletinError> {
    if holder_term != admitted_term {
        return Err(SealedBulletinError::StateChanged);
    }
    Ok(minimum_revision.max(holder_height))
}

mod reader;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_holder_below_the_old_head_requires_a_new_term_check() {
        assert!(matches!(
            reader_revision_floor(1, 2, 12, 15),
            Err(SealedBulletinError::StateChanged)
        ));
        assert_eq!(reader_revision_floor(2, 2, 12, 15).unwrap(), 15);
        assert_eq!(reader_revision_floor(2, 2, 17, 15).unwrap(), 17);
    }
}
