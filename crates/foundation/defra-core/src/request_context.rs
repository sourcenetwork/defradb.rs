//! The state one request carries down its call chain.
//!
//! A boundary (HTTP, the embedded API, FFI, the CLI, a P2P handler) builds one
//! [`RequestContext`] per request and hands it down as a value: inside the
//! request message, bound into the handle that serves the request, or as an
//! argument. Nothing about a request lives in a thread-local, a task-local or a
//! process global, so a task built on one thread and run on another, or two
//! requests interleaved on one thread, each see exactly their own request.
//!
//! A context is immutable once built and cheap to clone: the fields sit behind
//! one `Arc`, and each `with_*` call copies them only when the context is
//! shared.

use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use crate::encryption::EncryptionConfig;
use crate::signing::SigningConfig;
use crate::txn_id::TxnId;

/// What a request that requires node access control
/// ([`RequestContext::with_node_acp_required`]) is told while it is off. A peer
/// that relayed the request recognizes it as a refusal.
pub const P2P_MANAGEMENT_REFUSED: &str = "P2P management refused: the managed node must have node \
                                          access control enabled, or run in development mode";

/// What an operation of the node API asked for by a peer
/// ([`RequestContext::with_remote_peer`]) is told while node access control is
/// off.
pub const P2P_API_REFUSED: &str = "the node API is not served over P2P while node access control \
                                   is off: enable node access control on this node or start it in \
                                   development mode";

/// What one request carries: who acts, with which privileges and bearer
/// token, and how its writes are encrypted and signed.
///
/// The default context is an anonymous request with nothing granted.
#[derive(Clone, Default)]
pub struct RequestContext(Arc<Fields>);

#[derive(Clone, Debug)]
pub struct SharedTransportSentinel {
    pub policy: String,
    pub resource: String,
    pub child: String,
    pub parent: String,
    pub device_node: String,
    pub group: String,
    pub account: String,
    pub device: String,
}

/// Whether a request reads past document access control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DacBypass {
    /// Not granted; the engine still asks node access control whether the
    /// request's identity holds `bypass-dac`.
    #[default]
    NotGranted,
    /// Granted for the request's identity.
    Granted,
    /// Refused by the caller: nothing grants it for this request.
    Denied,
}

#[derive(Clone, Default)]
struct Fields {
    identity: Option<String>,
    dac_bypass: DacBypass,
    require_transactional_authority: bool,
    /// The request came from a peer: a node access check refuses it while node
    /// access control is off.
    require_node_acp: bool,
    /// The peer that sent the request, for one that came over P2P.
    remote_peer: Option<Arc<str>>,
    /// The document a verified write creates or changes, where the request
    /// stages one.
    verified_document: Option<String>,
    encryption: Option<EncryptionConfig>,
    signing: Option<SigningConfig>,
    /// Go's per-operation `EnableSigning`: `Some(false)` writes this
    /// request's blocks unsigned whatever key it carries.
    signing_override: Option<bool>,
    batch_session: Option<String>,
    creator: Option<String>,
    /// The DID that presented a bearer token and the token, when the request
    /// carries a bearer at all.
    bearer: Option<(Option<String>, Option<String>)>,
    /// Whether the bearer is a delegation its presenter bound to the one
    /// command this request sends a remote ACP provider.
    bearer_names_request: bool,
    txn: Option<TxnId>,
    authorization_expiration: Option<u64>,
    /// The collection version the request works through, when it names one
    /// (possibly inactive): its turn pins that version for every lookup of
    /// the collection's name.
    collection_version: Option<String>,
    /// The caller decides on what this request reads: a document access
    /// check that could not be answered fails the request instead of
    /// hiding the row.
    strict_access_reads: bool,
    result_memory_bytes: Option<usize>,
    shared_transport_sentinel: Option<SharedTransportSentinel>,
    /// The tag the client that sent this request names itself by.
    origin: Option<String>,
}

impl RequestContext {
    /// Bound retained JSON rows in the plain and nested select collectors,
    /// including array capacity. Specialized queries such as aggregates do not
    /// use these collectors.
    #[must_use]
    pub fn with_result_memory_bytes(mut self, bytes: usize) -> Self {
        Arc::make_mut(&mut self.0).result_memory_bytes = Some(bytes);
        self
    }

    pub fn result_memory_bytes(&self) -> Option<usize> {
        self.0.result_memory_bytes
    }

    pub fn with_shared_transport_sentinel(mut self, selection: SharedTransportSentinel) -> Self {
        Arc::make_mut(&mut self.0).shared_transport_sentinel = Some(selection);
        self
    }

    pub fn shared_transport_sentinel(&self) -> Option<&SharedTransportSentinel> {
        self.0.shared_transport_sentinel.as_ref()
    }
    /// This context with strict access reads: a read that meets a document
    /// whose access check could not be answered (the ACP provider was
    /// unreachable, late, busy or stale after its waits, or the check broke)
    /// fails with `query::QueryError::AccessCheckUnavailable` and returns no
    /// rows, instead of leaving the row out. A denied document is still only
    /// left out. For a caller that decides on what it reads; the default
    /// hides the row and keeps reading.
    #[must_use]
    pub fn with_strict_access_reads(mut self) -> Self {
        Arc::make_mut(&mut self.0).strict_access_reads = true;
        self
    }

    /// Whether this request asked for strict access reads
    /// ([`with_strict_access_reads`](Self::with_strict_access_reads)).
    pub fn strict_access_reads(&self) -> bool {
        self.0.strict_access_reads
    }

    /// Require each active native authority to be bound to the write transaction.
    pub fn with_transactional_authority_required(mut self) -> Self {
        Arc::make_mut(&mut self.0).require_transactional_authority = true;
        self
    }

    pub fn transactional_authority_required(&self) -> bool {
        self.0.require_transactional_authority
    }

    /// This context requiring node access control: every node access decision
    /// `db` makes for it, on the node or on a collection, in a transaction or
    /// outside one, refuses it while node access control is off or was never
    /// set up, unless the node runs in development mode, instead of allowing
    /// everyone. So does every transaction it reads or writes in. Set on
    /// every operation a peer asks for.
    #[must_use]
    pub fn with_node_acp_required(mut self) -> Self {
        Arc::make_mut(&mut self.0).require_node_acp = true;
        self
    }

    /// Whether this request requires node access control
    /// ([`with_node_acp_required`](Self::with_node_acp_required)).
    pub fn node_acp_required(&self) -> bool {
        self.0.require_node_acp
    }

    /// What this request is told when it requires node access control and it is
    /// off: the node API's words for one a peer sent, the management channel's
    /// for any other.
    pub fn node_acp_refusal(&self) -> &'static str {
        match self.remote_peer() {
            Some(_) => P2P_API_REFUSED,
            None => P2P_MANAGEMENT_REFUSED,
        }
    }

    /// This context sent by the peer `peer`, whose ID the connection proved,
    /// and so requiring node access control
    /// ([`with_node_acp_required`](Self::with_node_acp_required)). An explicit
    /// transaction it begins belongs to its identity, or to `peer` without
    /// one, apart from those begun on the node itself, and counts against
    /// `peer`. Set by the boundary that serves peers, never from the wire.
    #[must_use]
    pub fn with_remote_peer(mut self, peer: impl Into<Arc<str>>) -> Self {
        Arc::make_mut(&mut self.0).remote_peer = Some(peer.into());
        self.with_node_acp_required()
    }

    /// The peer that sent this request
    /// ([`with_remote_peer`](Self::with_remote_peer)); `None` for a request
    /// made on the node itself.
    pub fn remote_peer(&self) -> Option<&Arc<str>> {
        self.0.remote_peer.as_ref()
    }

    /// This context staging a verified write of the document `doc_id`: the
    /// one object a document ACP that cannot join the transaction is owed a
    /// registration for when the write creates it.
    #[must_use]
    pub fn with_verified_document(mut self, doc_id: Option<String>) -> Self {
        Arc::make_mut(&mut self.0).verified_document = doc_id;
        self
    }

    /// The document the verified write this request stages creates or
    /// changes; `None` for any other request.
    pub fn verified_document(&self) -> Option<&str> {
        self.0.verified_document.as_deref()
    }

    /// The context a call that arrives without one runs in: the default
    /// anonymous context. Built for tests with the `ambient` feature, it
    /// carries what the test set through the thread-local API instead (see
    /// the `ambient` module).
    pub fn ambient() -> Self {
        #[cfg(any(test, feature = "ambient"))]
        return crate::ambient::context();
        #[cfg(not(any(test, feature = "ambient")))]
        Self::default()
    }

    /// Runs `future` with this context installed in the thread-local state
    /// tests set the old way, so a test double that reads that state sees the
    /// request it serves; outside tests this is `future` itself.
    pub fn mirror<F>(&self, future: F) -> impl Future<Output = F::Output>
    where
        F: Future,
    {
        #[cfg(any(test, feature = "ambient"))]
        return crate::ambient::mirror(self.clone(), future);
        #[cfg(not(any(test, feature = "ambient")))]
        future
    }

    /// `bound`, the context a handle was bound to, or
    /// [`RequestContext::ambient`] for a handle bound to no request.
    pub fn bound_or_ambient(bound: Option<&Self>) -> Cow<'_, Self> {
        match bound {
            Some(context) => Cow::Borrowed(context),
            None => Cow::Owned(Self::ambient()),
        }
    }

    /// This context with every field it leaves unset taken from
    /// [`RequestContext::ambient`]; unchanged outside tests, and for a
    /// request that requires node access control, which acts only as what its
    /// caller proved.
    #[must_use]
    pub fn or_ambient(self) -> Self {
        #[cfg(any(test, feature = "ambient"))]
        {
            if self.node_acp_required() {
                return self;
            }
            let ambient = Self::ambient();
            let mut context = self;
            let fields = Arc::make_mut(&mut context.0);
            fields.identity = fields
                .identity
                .take()
                .or_else(|| ambient.0.identity.clone());
            if fields.dac_bypass == DacBypass::NotGranted {
                fields.dac_bypass = ambient.0.dac_bypass;
            }
            fields.encryption = fields
                .encryption
                .take()
                .or_else(|| ambient.0.encryption.clone());
            fields.signing = fields.signing.take().or_else(|| ambient.0.signing.clone());
            fields.batch_session = fields
                .batch_session
                .take()
                .or_else(|| ambient.0.batch_session.clone());
            fields.creator = fields.creator.take().or_else(|| ambient.0.creator.clone());
            if fields.bearer.is_none() {
                fields.bearer = ambient.0.bearer.clone();
                fields.bearer_names_request = ambient.0.bearer_names_request;
            }
            context
        }
        #[cfg(not(any(test, feature = "ambient")))]
        self
    }

    /// The DID acting in this request: the identity node access control
    /// checks and an explicit transaction belongs to. `None` for an anonymous
    /// request.
    pub fn identity(&self) -> Option<&str> {
        self.0.identity.as_deref()
    }

    /// Restricts dispatch to times before this authenticated request expires.
    /// A dispatched database attempt retains its normal commit finality.
    #[must_use]
    pub fn with_authorization_expiration(mut self, expiration: Option<u64>) -> Self {
        Arc::make_mut(&mut self.0).authorization_expiration = expiration;
        self
    }

    pub fn authorization_expiration(&self) -> Option<u64> {
        self.0.authorization_expiration
    }

    /// Whether a new database attempt may be dispatched now.
    pub fn authorization_valid_now(&self) -> bool {
        match self.0.authorization_expiration {
            None => true,
            Some(_) => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .is_ok_and(|now| self.authorization_valid_at(now.as_secs())),
        }
    }

    /// Whether a new attempt is authorized at the given Unix second.
    pub fn authorization_valid_at(&self, now: u64) -> bool {
        self.0
            .authorization_expiration
            .is_none_or(|expiration| now < expiration)
    }

    /// This context with the acting identity set to `identity`.
    #[must_use]
    pub fn with_identity(mut self, identity: Option<String>) -> Self {
        Arc::make_mut(&mut self.0).identity = identity;
        self
    }

    /// Whether node access control grants this request's identity the
    /// `bypass-dac` permission, so document access control lets an
    /// authenticated caller read and write every document. Resolved for the
    /// request's identity at the boundary, or else by the engine at the
    /// request's own snapshot; never for a request whose caller denied it
    /// ([`with_dac_bypass_denied`](Self::with_dac_bypass_denied)).
    pub fn dac_bypass(&self) -> bool {
        self.0.dac_bypass == DacBypass::Granted
    }

    /// This context with the DAC bypass set to `bypass`. A context whose
    /// caller denied the bypass keeps it denied.
    #[must_use]
    pub fn with_dac_bypass(mut self, bypass: bool) -> Self {
        let fields = Arc::make_mut(&mut self.0);
        if fields.dac_bypass != DacBypass::Denied {
            fields.dac_bypass = match bypass {
                true => DacBypass::Granted,
                false => DacBypass::NotGranted,
            };
        }
        self
    }

    /// This context with the DAC bypass denied: document access control
    /// decides every document this request reads or writes, even for an
    /// identity node access control grants `bypass-dac` (a node owner or
    /// administrator). Every context derived from it stays denied. An
    /// embedder sets it on a request it signs as an identity that must not
    /// read past document access control.
    ///
    /// The denial belongs to the request, not to a transaction, as the
    /// encryption, signing and collection version do: beginning a
    /// transaction with a denied context does not deny the later requests in
    /// it, and a request in that transaction whose own context lacks the
    /// denial is decided by node access control again. A
    /// `query::TransactionGuard` runs every request in the context it was
    /// begun with, so a guard begun denied stays denied.
    #[must_use]
    pub fn with_dac_bypass_denied(mut self) -> Self {
        Arc::make_mut(&mut self.0).dac_bypass = DacBypass::Denied;
        self
    }

    /// Whether this request's caller denied it the DAC bypass
    /// ([`with_dac_bypass_denied`](Self::with_dac_bypass_denied)).
    pub fn dac_bypass_denied(&self) -> bool {
        self.0.dac_bypass == DacBypass::Denied
    }

    /// Which fields of the documents a mutation writes it encrypts, when the
    /// mutation asks for encryption. Without one a write inherits each
    /// field's encryption from its previous block.
    pub fn encryption(&self) -> Option<&EncryptionConfig> {
        self.0.encryption.as_ref()
    }

    /// This context with the encryption set to `encryption`.
    #[must_use]
    pub fn with_encryption(mut self, encryption: Option<EncryptionConfig>) -> Self {
        Arc::make_mut(&mut self.0).encryption = encryption;
        self
    }

    /// This context with the encryption set to `encryption` when there is
    /// one, and its own kept otherwise.
    #[must_use]
    pub fn or_encryption(self, encryption: Option<EncryptionConfig>) -> Self {
        match encryption {
            Some(encryption) => self.with_encryption(Some(encryption)),
            None => self,
        }
    }

    /// The key this request signs the blocks it writes with; unsigned blocks
    /// without one.
    pub fn signing(&self) -> Option<&SigningConfig> {
        match self.0.signing_override {
            Some(false) => None,
            _ => self.0.signing.as_ref(),
        }
    }

    /// The caller's per-operation signing choice, if it made one.
    pub fn signing_override(&self) -> Option<bool> {
        self.0.signing_override
    }

    /// This context with the per-operation signing choice `signing_override`.
    /// The edge that resolves the request's key reads the choice first, so
    /// `Some(true)` resolves one on a node configured not to sign, as Go
    /// does; here `Some(false)` hides whatever key the request carries.
    #[must_use]
    pub fn with_signing_override(mut self, signing_override: Option<bool>) -> Self {
        Arc::make_mut(&mut self.0).signing_override = signing_override;
        self
    }

    /// This context with the signing set to `signing`.
    #[must_use]
    pub fn with_signing(mut self, signing: Option<SigningConfig>) -> Self {
        Arc::make_mut(&mut self.0).signing = signing;
        self
    }

    /// This context signing with `signing` and collecting the blocks it
    /// commits into that signer's batch session.
    #[must_use]
    pub fn with_signing_session(self, signing: Option<SigningConfig>) -> Self {
        let batch_session = signing.as_ref().map(|config| config.public_key_hex.clone());
        self.with_signing(signing).with_batch_session(batch_session)
    }

    /// The batch signing session the CIDs of the blocks this request commits
    /// are collected into (see [`crate::batch_signing`]), if it runs in one.
    pub fn batch_session(&self) -> Option<&str> {
        self.0.batch_session.as_deref()
    }

    /// This context with the batch signing session set to `session`.
    #[must_use]
    pub fn with_batch_session(mut self, session: Option<String>) -> Self {
        Arc::make_mut(&mut self.0).batch_session = session;
        self
    }

    /// The DID that creates what this request writes: document ACP registers
    /// it as the owner of the documents it creates, and P2P broadcasts name it
    /// as their creator, so a receiving node registers the same owner. P2P
    /// names the node's peer ID instead when there is none.
    pub fn creator(&self) -> Option<&str> {
        self.0.creator.as_deref()
    }

    /// This context with the creator set to `creator`.
    #[must_use]
    pub fn with_creator(mut self, creator: Option<String>) -> Self {
        Arc::make_mut(&mut self.0).creator = creator;
        self
    }

    /// The bearer token this request carries for `did`, the credential a
    /// remote ACP provider acts on its behalf with: the request's own token
    /// when `did` presented it, and none for any other DID. A request that
    /// carries no bearer presents none. Nothing a process keeps beside its
    /// requests is read: what is sent to a provider for an actor goes under
    /// a bearer a request carried for that actor, or a key the node holds.
    pub fn bearer_token_for(&self, did: &str) -> Option<String> {
        match &self.0.bearer {
            Some((presenter, token)) if presenter.as_deref() == Some(did) => token.clone(),
            _ => None,
        }
    }

    /// The explicit transaction this request runs in; `None` for a request
    /// that commits on its own.
    pub fn txn(&self) -> Option<TxnId> {
        self.0.txn
    }

    /// This context running in the explicit transaction `txn`.
    #[must_use]
    pub fn with_txn(mut self, txn: Option<TxnId>) -> Self {
        Arc::make_mut(&mut self.0).txn = txn;
        self
    }

    /// The collection version this request works through, if it names one:
    /// every lookup of that collection's name in the request sees it, active
    /// or not, as Go runs a document call on the selected collection.
    pub fn collection_version(&self) -> Option<&str> {
        self.0.collection_version.as_deref()
    }

    /// This context working through collection version `version_id`.
    #[must_use]
    pub fn with_collection_version(mut self, version_id: Option<String>) -> Self {
        Arc::make_mut(&mut self.0).collection_version = version_id;
        self
    }

    /// The tag the client that sent this request names itself by, if it
    /// gave one. The update events this request's writes publish carry it,
    /// and a subscription that carries it skips those events. Several client
    /// processes can act as one identity; each picks its own tag.
    pub fn origin(&self) -> Option<&str> {
        self.0.origin.as_deref()
    }

    /// This context sent by the client tagged `origin`.
    #[must_use]
    pub fn with_origin(mut self, origin: Option<String>) -> Self {
        Arc::make_mut(&mut self.0).origin = origin;
        self
    }

    /// The DID that presented this request's bearer token and the token,
    /// when it carries a bearer.
    #[cfg(any(test, feature = "ambient"))]
    pub(crate) fn bearer(&self) -> Option<&(Option<String>, Option<String>)> {
        self.0.bearer.as_ref()
    }

    /// This context carrying the bearer `token` `did` authenticated the
    /// request with, `None` when it presented none.
    #[must_use]
    pub fn with_bearer(mut self, did: Option<String>, token: Option<String>) -> Self {
        let fields = Arc::make_mut(&mut self.0);
        fields.bearer = Some((did, token));
        fields.bearer_names_request = false;
        self
    }

    /// This context carrying `token` as the delegation `did` bound to the
    /// one command this request sends a remote ACP provider. A provider
    /// that knows such delegations takes it for that command and for
    /// nothing else, and takes no plain delegation in its place, when the
    /// command is admitted and again when it is sent.
    #[must_use]
    pub fn with_request_delegation(mut self, did: String, token: String) -> Self {
        let fields = Arc::make_mut(&mut self.0);
        fields.bearer = Some((Some(did), Some(token)));
        fields.bearer_names_request = true;
        self
    }

    /// Whether the bearer this request carries was presented as bound to the
    /// one command the request sends
    /// ([`with_request_delegation`](Self::with_request_delegation)).
    pub fn bearer_names_request(&self) -> bool {
        self.0.bearer_names_request
    }
}

impl fmt::Debug for RequestContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestContext")
            .field("identity", &self.0.identity)
            .field("dac_bypass", &self.0.dac_bypass)
            .field("strict_access_reads", &self.0.strict_access_reads)
            .field("remote_peer", &self.0.remote_peer)
            .field("require_node_acp", &self.0.require_node_acp)
            .field("encryption", &self.0.encryption)
            .field(
                "signing",
                &self.0.signing.as_ref().map(|signing| signing.key_type),
            )
            .field("batch_session", &self.0.batch_session)
            .field("creator", &self.0.creator)
            .field("txn", &self.0.txn)
            .field("origin", &self.0.origin)
            .field(
                "bearer_presenter",
                &self.0.bearer.as_ref().map(|(presenter, _)| presenter),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_context_grants_nothing() {
        let context = RequestContext::default();
        assert!(context.identity().is_none());
        assert!(!context.dac_bypass());
        assert!(context.encryption().is_none());
        assert!(context.signing().is_none());
        assert!(context.batch_session().is_none());
        assert!(context.creator().is_none());
    }

    #[test]
    fn debug_never_shows_the_signing_key() {
        let context = RequestContext::default().with_signing(Some(SigningConfig {
            key_type: crate::signing::SigningKeyType::Ed25519,
            private_key_bytes: vec![0xAB; 32],
            public_key_bytes: Vec::new(),
            public_key_hex: "public".to_string(),
            remote_signer: None,
            signing_authorization: None,
        }));
        let shown = format!("{context:?}");
        assert!(shown.contains("Ed25519"));
        assert!(!shown.contains("171"), "{shown}");
    }

    #[test]
    fn signing_override_false_hides_the_key_and_others_keep_it() {
        let signed = RequestContext::default().with_signing(Some(SigningConfig {
            key_type: crate::signing::SigningKeyType::Ed25519,
            private_key_bytes: vec![0xAB; 32],
            public_key_bytes: Vec::new(),
            public_key_hex: "public".to_string(),
            remote_signer: None,
            signing_authorization: None,
        }));
        assert!(signed
            .clone()
            .with_signing_override(Some(false))
            .signing()
            .is_none());
        assert!(signed
            .clone()
            .with_signing_override(Some(true))
            .signing()
            .is_some());
        assert!(signed.with_signing_override(None).signing().is_some());
    }

    #[test]
    fn signing_session_sets_and_clears_the_batch_session() {
        let signing = SigningConfig {
            key_type: crate::signing::SigningKeyType::Ed25519,
            private_key_bytes: vec![0xAB; 32],
            public_key_bytes: Vec::new(),
            public_key_hex: "public".to_string(),
            remote_signer: None,
            signing_authorization: None,
        };
        let signed = RequestContext::default().with_signing_session(Some(signing));
        assert!(signed.signing().is_some());
        assert_eq!(signed.batch_session(), Some("public"));

        let unsigned = signed.with_signing_session(None);
        assert!(unsigned.signing().is_none());
        assert!(unsigned.batch_session().is_none());
    }

    #[test]
    fn with_encryption_sets_and_clears_the_encryption() {
        let encrypted = RequestContext::default().with_encryption(Some(EncryptionConfig {
            encrypt_doc: false,
            encrypt_fields: vec!["secret".to_string()],
        }));
        assert!(encrypted
            .encryption()
            .is_some_and(|config| config.should_encrypt_field("secret")));
        assert!(encrypted.with_encryption(None).encryption().is_none());
    }

    #[test]
    fn or_encryption_keeps_the_context_encryption_when_given_none() {
        let sealed = EncryptionConfig {
            encrypt_doc: true,
            encrypt_fields: Vec::new(),
        };
        let context = RequestContext::default().with_encryption(Some(sealed));
        assert!(context
            .clone()
            .or_encryption(None)
            .encryption()
            .is_some_and(|config| config.encrypt_doc));
        let fields = EncryptionConfig {
            encrypt_doc: false,
            encrypt_fields: vec!["secret".to_string()],
        };
        assert!(context
            .or_encryption(Some(fields))
            .encryption()
            .is_some_and(|config| !config.encrypt_doc));
    }

    #[test]
    fn a_bound_handle_serves_its_own_request_and_an_unbound_one_the_ambient_one() {
        let alice = RequestContext::default().with_identity(Some("did:key:alice".to_string()));
        crate::current_identity::set_current_identity(Some("did:key:thread".to_string()));
        assert_eq!(
            RequestContext::bound_or_ambient(Some(&alice)).identity(),
            Some("did:key:alice")
        );
        assert_eq!(
            RequestContext::bound_or_ambient(None).identity(),
            Some("did:key:thread")
        );
        crate::current_identity::set_current_identity(None);
    }

    #[test]
    fn or_ambient_fills_only_what_the_context_leaves_unset() {
        crate::ambient::set_dac_bypass(true);
        crate::ambient::set_batch_session_key(Some("ambient-session".to_string()));
        crate::current_identity::set_current_identity(Some("did:key:ambient".to_string()));
        let merged = RequestContext::default()
            .with_identity(Some("did:key:explicit".to_string()))
            .or_ambient();
        crate::ambient::set_dac_bypass(false);
        crate::ambient::set_batch_session_key(None);
        crate::current_identity::set_current_identity(None);

        assert_eq!(merged.identity(), Some("did:key:explicit"));
        assert!(merged.dac_bypass());
        assert_eq!(merged.batch_session(), Some("ambient-session"));
    }

    #[test]
    fn or_ambient_gives_nothing_to_a_request_that_requires_node_access_control() {
        crate::ambient::set_dac_bypass(true);
        crate::ambient::set_batch_session_key(Some("ambient-session".to_string()));
        crate::current_identity::set_current_identity(Some("did:key:ambient".to_string()));
        let kept = RequestContext::default()
            .with_node_acp_required()
            .or_ambient();
        crate::ambient::set_dac_bypass(false);
        crate::ambient::set_batch_session_key(None);
        crate::current_identity::set_current_identity(None);

        assert_eq!(kept.identity(), None);
        assert!(!kept.dac_bypass());
        assert_eq!(kept.batch_session(), None);
    }

    #[test]
    fn mirror_installs_the_context_while_its_future_runs_and_restores_after() {
        workers::block_on(async {
            let context = RequestContext::default()
                .with_identity(Some("did:key:mirrored".to_string()))
                .with_dac_bypass(true)
                .with_creator(Some("did:key:creator".to_string()));
            let seen = context
                .mirror(async {
                    workers::yield_now().await;
                    (
                        crate::current_identity::get_effective_identity(),
                        crate::current_identity::get_current_identity(),
                        crate::ambient::get_dac_bypass(),
                        crate::ambient::get_broadcast_creator_did(),
                    )
                })
                .await;
            assert_eq!(
                seen,
                (
                    Some("did:key:mirrored".to_string()),
                    Some("did:key:mirrored".to_string()),
                    true,
                    Some("did:key:creator".to_string()),
                )
            );
            assert_eq!(crate::current_identity::get_current_identity(), None);
            assert!(!crate::ambient::get_dac_bypass());
            assert_eq!(crate::ambient::get_broadcast_creator_did(), None);
        })
        .unwrap()
    }

    #[test]
    fn a_request_presents_its_own_bearer_only_for_the_did_that_presented_it() {
        let did = "did:key:request-context-bearer";
        let other = "did:key:request-context-other";
        crate::signing::set_request_bearer_token(did, "stored");
        crate::signing::set_request_bearer_token(other, "stored-other");

        let request =
            RequestContext::default().with_bearer(Some(did.to_string()), Some("own".to_string()));
        assert_eq!(request.bearer_token_for(did).as_deref(), Some("own"));
        assert_eq!(request.bearer_token_for(other), None);

        let tokenless = RequestContext::default().with_bearer(Some(did.to_string()), None);
        assert_eq!(
            tokenless.bearer_token_for(did),
            None,
            "a request that presented no token fell back to the process store"
        );

        let unscoped = RequestContext::default();
        assert_eq!(
            unscoped.bearer_token_for(did),
            None,
            "a request that carries no bearer read the process store"
        );

        crate::signing::clear_request_bearer_token(did);
        crate::signing::clear_request_bearer_token(other);
    }

    #[test]
    fn mirror_installs_the_bearer_for_the_old_api() {
        workers::block_on(async {
            let did = "did:key:mirrored-bearer";
            let context = RequestContext::default()
                .with_bearer(Some(did.to_string()), Some("mirrored".to_string()));
            let seen = context
                .mirror(async { crate::ambient::get_request_bearer_token(did) })
                .await;
            assert_eq!(seen.as_deref(), Some("mirrored"));
            assert_eq!(crate::ambient::get_request_bearer_token(did), None);
        })
        .unwrap()
    }

    #[test]
    fn with_dac_bypass_leaves_the_context_it_was_cloned_from_unchanged() {
        let anonymous = RequestContext::default();
        let admin = anonymous.clone().with_dac_bypass(true);
        assert!(admin.dac_bypass());
        assert!(!anonymous.dac_bypass());
    }

    #[test]
    fn a_denied_bypass_stays_denied_whatever_is_granted_later() {
        let denied = RequestContext::default()
            .with_identity(Some("did:key:admin".to_string()))
            .with_dac_bypass_denied();
        assert!(denied.dac_bypass_denied());
        assert!(!denied.dac_bypass());
        let regranted = denied.clone().with_dac_bypass(true);
        assert!(regranted.dac_bypass_denied());
        assert!(!regranted.dac_bypass());
        assert!(!denied.with_dac_bypass(false).dac_bypass());

        let granted = RequestContext::default()
            .with_dac_bypass(true)
            .with_dac_bypass_denied();
        assert!(!granted.dac_bypass());
        assert!(!RequestContext::default().dac_bypass_denied());
        assert!(!RequestContext::default()
            .with_dac_bypass(true)
            .dac_bypass_denied());
    }

    #[test]
    fn or_ambient_never_grants_a_denied_bypass() {
        crate::ambient::set_dac_bypass(true);
        let merged = RequestContext::default()
            .with_dac_bypass_denied()
            .or_ambient();
        crate::ambient::set_dac_bypass(false);
        assert!(merged.dac_bypass_denied());
        assert!(!merged.dac_bypass());
    }
}
