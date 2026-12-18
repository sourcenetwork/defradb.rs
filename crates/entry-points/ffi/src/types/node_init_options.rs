use std::ffi::{c_char, c_int};
use std::ptr;

/// Options for node initialization.
///
/// Go's NodeInitOptions struct, field for field except `disable_api`: this
/// library serves no HTTP API yet, so it has no API to disable. An all-zero
/// struct (null strings, zero numbers) is the default node, and every opt-out
/// is a `disable_` flag. The fields after Go's are this implementation's own,
/// so the layout differs from Go's: a caller passes this header's struct,
/// never one laid out by Go's `defra_structs.h`.
///
/// Go's Badger options name the store regolith replaced, so they are named
/// for the store here (`store_file_size`, `store_encryption_key`). A Go
/// option this implementation does not support yet fails `defra_node_new`
/// when it is set, rather than being ignored.
#[repr(C)]
#[derive(Clone)]
pub struct NodeInitOptions {
    /// Path to the store directory. Null or empty keeps the store in memory.
    pub db_path: *const c_char,
    /// The UDP address the pinc endpoint binds, one `ip:port`. Empty binds
    /// loopback (`127.0.0.1`) on a port the OS picks, so only this host can
    /// connect; `0.0.0.0:<port>` listens on every interface.
    pub listening_addresses: *const c_char,
    /// Comma-separated seconds between replicator retries, the last one
    /// repeating. Empty keeps the default ladder.
    pub replicator_retry_intervals: *const c_char,
    /// Comma-separated pinc addresses (`<peer id>@<udp address>`) of peers
    /// to connect to once started.
    pub peers: *const c_char,
    /// The node's identity, from `defra_identity_new` (0 for none).
    pub identity_ptr: usize,
    /// Keep the store in memory (1=true, 0=false).
    pub in_memory: c_int,
    /// Run without P2P (1=true, 0=false).
    pub disable_p2p: c_int,
    /// Enable node access control at startup, owned by the node identity
    /// (1=true, 0=false).
    pub enable_node_acp: c_int,
    /// Retries of a conflicting transaction. 0 keeps the default.
    pub max_transaction_retries: c_int,

    /// Store type: "regolith" (default) or "memory". Go's store name,
    /// "badger", means "regolith".
    pub store_type: *const c_char,
    /// The store's compaction output target in bytes (Go's Badger value log
    /// file size). 0 keeps the default.
    pub store_file_size: i64,
    /// 32-byte key encrypting the store at rest, or null.
    pub store_encryption_key: *const u8,
    /// Length of `store_encryption_key` in bytes.
    pub store_encryption_key_len: c_int,

    /// Run without signing blocks (1=true, 0=false). Signing is on by
    /// default, as in Go: with the node identity, or with a generated
    /// secp256k1 key when there is none.
    pub disable_signing: c_int,
    /// 32-byte searchable encryption key, or null.
    pub searchable_encryption_key: *const u8,
    /// Length of `searchable_encryption_key` in bytes.
    pub searchable_encryption_key_len: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved0: u32,
    /// Milliseconds a P2P block sync (a CAR fetch) may take before it is
    /// abandoned. 0 keeps the default, 30 s; negative fails the node.
    pub p2p_block_sync_timeout_ms: i64,
    /// Lens runtime pool size. Not supported yet: must be 0.
    pub lens_pool_size: c_int,
    /// Bytes per block chunk. 0 keeps the default.
    pub chunk_size: c_int,

    /// Go's GossipSub switch. A pinc node always runs topics, through
    /// `pinc_hubs`, so either value runs them.
    pub enable_pub_sub: c_int,
    /// Go's relay client switch. It changes nothing and is not reported in
    /// the node's options: a pinc node reaches a peer behind a NAT by peer
    /// id only through a hub started with `defradb hub --relay`, which
    /// relays over UDP only.
    pub enable_relay: c_int,
    /// Clear dial backoff before retrying a replicator. Not supported yet:
    /// must be 0.
    pub enable_clear_backoff_on_retry: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved1: u32,
    /// The Ed25519 private key the node's peer identity uses for this start
    /// (its 32-byte seed, or seed and public key), or null for the node's
    /// stored key. As Go's `P2PPrivateKey`, it applies to this start only: it
    /// is never checked against or recorded in the store, so a later start
    /// without it, or with another key, works and uses that start's key.
    pub p2p_private_key: *const u8,
    /// Length of `p2p_private_key` in bytes.
    pub p2p_private_key_len: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved2: u32,

    /// HTTP API address. Not supported yet: must be null or empty.
    pub http_address: *const c_char,
    /// Comma-separated allowed CORS origins. Not supported yet.
    pub http_allowed_origins: *const c_char,
    /// TLS certificate path. Not supported yet.
    pub tls_cert_path: *const c_char,
    /// TLS key path. Not supported yet.
    pub tls_key_path: *const c_char,
    /// HTTP read timeout in milliseconds. Not supported yet.
    pub http_read_timeout_ms: i64,
    /// HTTP write timeout in milliseconds. Not supported yet.
    pub http_write_timeout_ms: i64,
    /// HTTP idle timeout in milliseconds. Not supported yet.
    pub http_idle_timeout_ms: i64,

    /// Document ACP: "local" (default), or "vera" for a Vera node reached
    /// over JSON-RPC, configured by the `vera_` fields ("remote", Go's name,
    /// means "vera"). Needs a build with the `vera` feature: on by default,
    /// and in the released full Linux and macOS libraries; the lean libraries
    /// and the iOS framework leave it out.
    pub document_acp_type: *const c_char,
    /// Separate document ACP store path. Not supported: document ACP lives
    /// in the node's store.
    pub document_acp_path: *const c_char,
    /// Go's chain ACP log ID. Not supported: leave null or empty.
    pub remote_dac_log_id: *const c_char,
    /// Go's chain ACP gRPC address. Not supported: leave null or empty; a
    /// Vera node's address is `vera_rpc_address`.
    pub remote_dac_grpc_address: *const c_char,
    /// Go's chain ACP CometBFT address. Not supported: leave null or empty.
    pub remote_dac_comet_rpc_address: *const c_char,

    /// Separate node ACP store path. Not supported: node ACP lives in the
    /// node's store.
    pub node_acp_path: *const c_char,

    /// Go's chain ID. Not supported: leave null or empty; a Vera node's
    /// deployment is `vera_deployment_id`.
    pub vera_chain_id: *const c_char,
    /// The raw 32-byte secp256k1 private key that owns this node's Vera
    /// policies, or null to use the `identity_ptr` identity's key, which must
    /// then be a secp256k1 key the library holds.
    pub vera_signer_key: *const u8,
    /// Length of `vera_signer_key` in bytes.
    pub vera_signer_key_len: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved3: u32,
    /// Comma-separated pinc hubs topics run through, each
    /// `<peer id>@<address>` with one address (`<ip>:<port>` for the hub's
    /// UDP socket, `tcp://`, `ws://` or `wss://` for a stream carrier), at
    /// most four. Topic broadcasts and the KMS key exchange reach peers only
    /// through a hub.
    pub pinc_hubs: *const c_char,
    /// Comma-separated peer ids allowed to open an inbound connection. Empty
    /// admits every peer. `defra_p2p_allow_peer` and `defra_p2p_deny_peer`
    /// change the set while the node runs.
    pub pinc_allowed_peers: *const c_char,
    /// Maximum concurrent DAG fetch tasks. 0 means use default.
    pub max_concurrent_dag_fetches: usize,
    /// Maximum concurrent push tasks. 0 means use default.
    pub max_concurrent_push_tasks: usize,
    /// Maximum DocSync request document IDs. 0 means use default (1000).
    pub max_doc_sync_request_doc_ids: usize,
    /// Per-peer rate limit burst capacity. 0 means use default (500).
    pub rate_limit_burst: u32,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved4: u32,
    /// Per-peer rate limit refill rate (tokens/sec). 0 means use default (50).
    pub rate_limit_rate: f64,
    /// Optional replication filter, asked whether to keep each replicated
    /// document before its commit stores anything; a
    /// `DefraReplicationFilterCallback`, spelled out so C sees a nullable
    /// function pointer. Null keeps everything.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(anonymous_callback, reason = "preserve the generated C field type")
    )]
    pub replication_filter: Option<
        unsafe extern "C" fn(
            context: usize,
            collection_id: *const c_char,
            collection_name: *const c_char,
            doc_id: *const c_char,
            fields_json: *const c_char,
        ) -> c_int,
    >,
    /// Passed back to `replication_filter` on every call.
    pub replication_filter_context: usize,
    /// Optional host keyring holding the node's peer key instead of the
    /// store: a platform keystore the host owns and secures. Set
    /// `peer_keyring_get` and `peer_keyring_set` together, or neither. A
    /// `DefraKeyringGetCallback`, spelled out so C sees a nullable function
    /// pointer.
    ///
    /// The node reads the key under the name `peer-key` when it starts, and
    /// stores a new one there on its first start. A keyring failure stops
    /// `defra_node_new`, which never falls back to the store; a store that
    /// already holds a plaintext peer key is refused. The C API has no
    /// migration entry point, so such a store must keep starting without a
    /// keyring or move its data to a new path. A store started with a keyring
    /// is refused without one. A start with `p2p_private_key` uses that key
    /// and leaves the keyring alone. A node with "vera" document ACP keeps
    /// its Vera worker's signing key there too, under a name of its own. Use
    /// one keyring namespace per node.
    ///
    /// The node calls the callbacks on its network edge thread, and a node
    /// with "vera" document ACP also on a blocking-pool thread its Vera
    /// worker runs on; neither is necessarily the thread that calls
    /// `defra_node_new`. An Android host must attach each calling thread to
    /// its JVM before the callback can reach the Keystore, for example by
    /// attaching in the callback when the thread is not attached yet. The
    /// callbacks must be quick and nonblocking, and must not prompt, so
    /// startup does not stall those threads. They must be
    /// thread-safe and must not call back into DefraDB. They and
    /// `peer_keyring_context` must stay valid until `defra_node_close`.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(anonymous_callback, reason = "preserve the generated C field type")
    )]
    pub peer_keyring_get: Option<
        unsafe extern "C" fn(
            context: usize,
            name: *const c_char,
            out_key: *mut u8,
            out_key_capacity: usize,
            out_key_len: *mut usize,
        ) -> c_int,
    >,
    /// The host keyring's `DefraKeyringSetCallback`; see `peer_keyring_get`.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(anonymous_callback, reason = "preserve the generated C field type")
    )]
    pub peer_keyring_set: Option<
        unsafe extern "C" fn(
            context: usize,
            name: *const c_char,
            key: *const u8,
            key_len: usize,
        ) -> c_int,
    >,
    /// Passed back to the host keyring's callbacks on every call.
    pub peer_keyring_context: usize,
    /// Seconds a query or mutation may spend preparing its inputs, and again
    /// on each attempt at running it. A commit already handed over when an
    /// attempt is stopped still lands. 0 keeps the default of 30; a negative
    /// value turns the limit off.
    pub query_timeout_secs: i64,
    /// The DID that owns node access control, which the node enables at
    /// startup without holding the owner's key, or null for none. Setting it
    /// enables node access control whatever `enable_node_acp` says. The owner
    /// is set only the first time node access control is set up on the store:
    /// a later start naming another keeps the first one and logs a warning.
    pub node_acp_owner: *const c_char,
    /// Run the node in development mode (1=true, 0=false), as
    /// `defradb start --development`: off by default.
    pub enable_development: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved5: u32,
    /// Maximum CAR serves run at once for peers catching up from this node.
    /// Zero means use the default (16).
    pub max_active_car_serves: usize,
    /// Comma-separated addresses peers reach the node at that are on none
    /// of its interfaces, each `ip:port` (a public address in front of a
    /// NAT, a forwarded port). The node lists them first. Empty lists only
    /// the addresses it binds.
    pub pinc_public_addrs: *const c_char,
    /// Optional local links: the host's radio, which opens byte channels to
    /// nearby devices (Bluetooth LE L2CAP channels on a phone) that the node
    /// runs P2P over. Set `link_host_open`, `link_host_send`,
    /// `link_host_close` and `link_host_resume` together, or none; they need
    /// P2P. Report what the radio does with the `defra_link_*` calls. A
    /// `DefraLinkOpenCallback`, spelled out so C sees a nullable function
    /// pointer.
    ///
    /// The node calls them on its network thread, which never waits on
    /// them: each must return at once, be thread-safe, and not call back
    /// into DefraDB from inside the call. They and `link_host_context` must
    /// stay valid until `defra_node_close`.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(anonymous_callback, reason = "preserve the generated C field type")
    )]
    pub link_host_open: Option<unsafe extern "C" fn(context: usize, request: u64, device: u64)>,
    /// The link host's `DefraLinkSendCallback`; see `link_host_open`.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(anonymous_callback, reason = "preserve the generated C field type")
    )]
    pub link_host_send: Option<
        unsafe extern "C" fn(context: usize, link: u64, bytes: *const u8, len: usize) -> c_int,
    >,
    /// The link host's `DefraLinkCloseCallback`; see `link_host_open`.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(anonymous_callback, reason = "preserve the generated C field type")
    )]
    pub link_host_close: Option<unsafe extern "C" fn(context: usize, link: u64)>,
    /// The link host's `DefraLinkResumeCallback`; see `link_host_open`.
    #[cfg_attr(
        dylint_lib = "defra_code_shape",
        expect(anonymous_callback, reason = "preserve the generated C field type")
    )]
    pub link_host_resume: Option<unsafe extern "C" fn(context: usize, link: u64)>,
    /// Passed back to the link host's callbacks on every call.
    pub link_host_context: usize,
    /// The most local links open at once, 1 to 16. 0 means use default (4).
    pub max_links: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved6: u32,
    /// The most established pinc sessions with peers, 1 to 65536. 0 keeps the
    /// default, 64. pinc reserves about 360 KiB per slot when the node
    /// starts, for the power of two at or above it, and the node's hubs share
    /// those slots. A peer past the limit is refused; no open session is
    /// closed for it.
    pub pinc_max_connections: usize,
    /// The Vera node's HTTP JSON-RPC address (`http://host:port`), which
    /// also serves its headers by WebSocket. Required for "vera" document ACP.
    pub vera_rpc_address: *const c_char,
    /// The deployment's consensus key in hex, which every Vera read is
    /// verified against. It must come from the deployment's operators, not
    /// from the node being asked. Required for "vera" document ACP unless the
    /// six `vera_home_` fields give a home's trust root instead.
    pub vera_consensus_key: *const c_char,
    /// The deployment's genesis block identifier, 32 bytes in hex (an `0x`
    /// prefix is allowed), from its operators. Null or empty refuses every
    /// term above 0, so verified reads fail once the deployment switches its
    /// active device. Ignored when the `vera_home_` fields give a home's trust
    /// root.
    pub vera_genesis_id: *const c_char,
    /// The deployment the node's Vera worker signs for, in decimal. Required
    /// for "vera" document ACP.
    pub vera_deployment_id: *const c_char,
    /// Where the Vera worker journals a submission until Vera confirms it; it
    /// must survive restarts. Null or empty uses `<db_path>/vera-worker`, so a
    /// node whose store is in memory must set it. The worker's signing key is
    /// kept in the host keyring when `peer_keyring_get` and
    /// `peer_keyring_set` are set, and otherwise in a file keyring at
    /// `<vera_worker_dir>/keys`, unlocked by the `DEFRA_KEYRING_SECRET`
    /// environment variable.
    pub vera_worker_dir: *const c_char,
    /// Comma-separated `Collection=field` pairs naming, per collection, the
    /// field of a document's genesis that holds the DID the document grants
    /// `reader`. The field must be declared `@immutable`, because the grant is
    /// read from the document's genesis. For example
    /// `"Notes=addressee,Records=reader"`; empty grants no genesis reader, and
    /// any other malformed list is refused at startup.
    ///
    /// A node grants the reader when it first registers a replicated document
    /// whose genesis names *its own* DID, so a document can carry its own
    /// initial reader across the network. It never grants another node's DID,
    /// and the creating node grants nothing: with the local document access
    /// provider the grant happens on the receiving node, and only an external
    /// provider, which cannot join the create's transaction, is owed the grant
    /// from the create itself.
    ///
    /// The field name is configuration on every node, not data in the document:
    /// the document carries the value, and each node that should grant the
    /// reader has to know which field to read. A projector acts as the node's
    /// identity, so the node needs an identity it keeps: set `identity_ptr`
    /// (signing need not be enabled, and the identity's key may stay on the host
    /// with a remote signer). Without one, default signing mints a new DID on
    /// every start, which a document cannot name ahead of time.
    ///
    /// "Its own DID" is the node's identity when the document is merged:
    /// after `defra_node_set_identity`, a document registered from then on
    /// grants the new identity, and nobody once the identity is cleared. A
    /// grant already made stays with the identity it was made to.
    pub genesis_readers: *const c_char,
    /// The directory store backups go into (`defra.backup.store`). Null or
    /// empty leaves the node without store backups; a node whose store is in
    /// memory has none either way.
    pub backup_dir: *const c_char,
    /// The genesis block identifier of a Vera home whose trust root the
    /// `vera_home_` fields give, 32 bytes in hex (an `0x` prefix is allowed).
    /// A home finalizes every block with its epoch-0 ML-DSA-65 committee,
    /// which no consensus key verifies. Set all six `vera_home_` fields
    /// together, or none; with them `vera_consensus_key` and `vera_genesis_id`
    /// are ignored and reads are verified under the home's committees from
    /// epoch 0.
    pub vera_home_genesis: *const c_char,
    /// The blocks in each epoch of the home's committee schedule, a positive
    /// number in decimal.
    pub vera_home_epoch_length: *const c_char,
    /// The home's historical BLS group key, the encoding of a consensus
    /// public key in hex (an `0x` prefix is allowed), as its genesis record
    /// carries it. It signs nothing of a home.
    pub vera_home_historical_key: *const c_char,
    /// The commitment of the home's epoch-0 committee, 32 bytes in hex (an
    /// `0x` prefix is allowed).
    pub vera_home_activation_commitment: *const c_char,
    /// The home's borsh-encoded epoch-0 committee, in hex (an `0x` prefix is
    /// allowed), as its genesis record publishes it.
    pub vera_home_committee: *const c_char,
    /// The Ed25519 public key of the home's creator, 32 bytes in hex (an `0x`
    /// prefix is allowed), which holds term 0.
    pub vera_home_creator: *const c_char,
    /// Treat `pinc_allowed_peers` as an explicit allowlist even when it names
    /// no peer (1=true, 0=false). 0 keeps the historical meaning: an empty
    /// `pinc_allowed_peers` admits every peer, while a non-empty one is
    /// explicit either way. 1 with no peers admits nobody until
    /// `defra_p2p_allow_peer` names a peer; every other peer stays refused.
    pub pinc_allowed_peers_explicit: c_int,
    /// Reserved, so the struct has no padding: leave it zero. Short of a C API
    /// break (`c-api:break`), it never becomes a field and new fields go last.
    pub _reserved7: u32,
}

// Deriving Copy repeats the C field types outside their lint expectations.
impl Copy for NodeInitOptions {}

impl Default for NodeInitOptions {
    /// The all-zero struct a C caller gets from `NodeInitOptions opts = {0}`.
    fn default() -> Self {
        Self {
            db_path: ptr::null(),
            listening_addresses: ptr::null(),
            replicator_retry_intervals: ptr::null(),
            peers: ptr::null(),
            identity_ptr: 0,
            in_memory: 0,
            disable_p2p: 0,
            enable_node_acp: 0,
            max_transaction_retries: 0,
            store_type: ptr::null(),
            store_file_size: 0,
            store_encryption_key: ptr::null(),
            store_encryption_key_len: 0,
            disable_signing: 0,
            searchable_encryption_key: ptr::null(),
            searchable_encryption_key_len: 0,
            _reserved0: 0,
            p2p_block_sync_timeout_ms: 0,
            lens_pool_size: 0,
            chunk_size: 0,
            enable_pub_sub: 0,
            enable_relay: 0,
            enable_clear_backoff_on_retry: 0,
            _reserved1: 0,
            p2p_private_key: ptr::null(),
            p2p_private_key_len: 0,
            _reserved2: 0,
            http_address: ptr::null(),
            http_allowed_origins: ptr::null(),
            tls_cert_path: ptr::null(),
            tls_key_path: ptr::null(),
            http_read_timeout_ms: 0,
            http_write_timeout_ms: 0,
            http_idle_timeout_ms: 0,
            document_acp_type: ptr::null(),
            document_acp_path: ptr::null(),
            remote_dac_log_id: ptr::null(),
            remote_dac_grpc_address: ptr::null(),
            remote_dac_comet_rpc_address: ptr::null(),
            node_acp_path: ptr::null(),
            vera_chain_id: ptr::null(),
            vera_signer_key: ptr::null(),
            vera_signer_key_len: 0,
            _reserved3: 0,
            pinc_hubs: ptr::null(),
            pinc_allowed_peers: ptr::null(),
            max_concurrent_dag_fetches: 0,
            max_concurrent_push_tasks: 0,
            max_doc_sync_request_doc_ids: 0,
            rate_limit_burst: 0,
            _reserved4: 0,
            rate_limit_rate: 0.0,
            replication_filter: None,
            replication_filter_context: 0,
            peer_keyring_get: None,
            peer_keyring_set: None,
            peer_keyring_context: 0,
            query_timeout_secs: 0,
            node_acp_owner: ptr::null(),
            enable_development: 0,
            _reserved5: 0,
            max_active_car_serves: 0,
            pinc_public_addrs: ptr::null(),
            link_host_open: None,
            link_host_send: None,
            link_host_close: None,
            link_host_resume: None,
            link_host_context: 0,
            max_links: 0,
            _reserved6: 0,
            pinc_max_connections: 0,
            vera_rpc_address: ptr::null(),
            vera_consensus_key: ptr::null(),
            vera_genesis_id: ptr::null(),
            vera_deployment_id: ptr::null(),
            vera_worker_dir: ptr::null(),
            genesis_readers: ptr::null(),
            backup_dir: ptr::null(),
            vera_home_genesis: ptr::null(),
            vera_home_epoch_length: ptr::null(),
            vera_home_historical_key: ptr::null(),
            vera_home_activation_commitment: ptr::null(),
            vera_home_committee: ptr::null(),
            vera_home_creator: ptr::null(),
            pinc_allowed_peers_explicit: 0,
            _reserved7: 0,
        }
    }
}
