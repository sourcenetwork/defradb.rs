//! How the `vera_` fields of a C host's options become document ACP on a
//! Vera node, and what is refused before the node starts.

use std::ffi::{c_char, c_int};
use std::path::PathBuf;

use defra_core::signing::SigningKeyType;

use super::options::{read, NodeSetup};
use crate::acp::defra_identity_new_from_bearer_token;
use crate::identities::{defra_identity_free, defra_identity_new};
use crate::state::{IdentityState, IDENTITIES};
use crate::test_support::{cstr, local_options};
use crate::types::NodeInitOptions;

const RPC: &str = "http://127.0.0.1:26657";
/// A valid home trust root's byte fields, as the options spell them in hex.
const HOME_GENESIS: &str = "0x0202020202020202020202020202020202020202020202020202020202020202";
const HOME_COMMITMENT: &str = "0x0303030303030303030303030303030303030303030303030303030303030303";
const HOME_CREATOR: &str = "0x0404040404040404040404040404040404040404040404040404040404040404";
const HOME_COMMITTEE: &str = "0505050505050505";
const HOME_EPOCH_LENGTH: &str = "256";
/// A deployment's consensus public key: a BLS12-381 min-sig public key in hex.
const CONSENSUS_KEY: &str = "92b050b6fbe80695b5d56835e978918e37c8707a7fad09a01ae782d4c3170c9baa4c2c196b36eac6b78ceb210b287aeb0727ef1c60e48042142f7bcc8b6382305cd50c5a4542c44ec72a4de6640c194f8ef36bea1dbed168ab6fd8681d910d55";
const GENESIS: &str = "0x0101010101010101010101010101010101010101010101010101010101010101";

unsafe extern "C" fn keyring_get(
    _context: usize,
    _name: *const c_char,
    _out_key: *mut u8,
    _out_key_capacity: usize,
    _out_key_len: *mut usize,
) -> c_int {
    crate::peer_keyring::DEFRA_KEYRING_NOT_FOUND
}

unsafe extern "C" fn keyring_set(
    _context: usize,
    _name: *const c_char,
    _key: *const u8,
    _key_len: usize,
) -> c_int {
    0
}

/// The C strings a Vera node's options point at, kept alive for the call.
struct Strings {
    vera: std::ffi::CString,
    rpc: std::ffi::CString,
    consensus_key: std::ffi::CString,
    deployment: std::ffi::CString,
    worker: std::ffi::CString,
}

impl Strings {
    fn new(worker: &str) -> Self {
        Self {
            vera: cstr("vera"),
            rpc: cstr(RPC),
            consensus_key: cstr(CONSENSUS_KEY),
            deployment: cstr("9001"),
            worker: cstr(worker),
        }
    }

    /// Options naming a Vera node, with a host keyring and `signer_key`, or
    /// no signer key when it is empty.
    fn options(&self, signer_key: &[u8]) -> NodeInitOptions {
        NodeInitOptions {
            document_acp_type: self.vera.as_ptr(),
            vera_rpc_address: self.rpc.as_ptr(),
            vera_consensus_key: self.consensus_key.as_ptr(),
            vera_deployment_id: self.deployment.as_ptr(),
            vera_worker_dir: self.worker.as_ptr(),
            vera_signer_key: if signer_key.is_empty() {
                std::ptr::null()
            } else {
                signer_key.as_ptr()
            },
            vera_signer_key_len: signer_key.len() as c_int,
            peer_keyring_get: Some(keyring_get),
            peer_keyring_set: Some(keyring_set),
            ..local_options()
        }
    }
}

fn setup(options: NodeInitOptions) -> Result<NodeSetup, String> {
    unsafe { read(&options) }
}

fn refused(options: NodeInitOptions) -> String {
    match setup(options) {
        Ok(_) => panic!("the options must be refused"),
        Err(error) => error,
    }
}

fn vera(options: NodeInitOptions) -> defra_node::VeraConfig {
    match setup(options) {
        Ok(NodeSetup {
            config:
                defra_node::NodeConfig {
                    document_acp: defra_node::DocumentAcpConfig::Vera(config),
                    ..
                },
            ..
        }) => config,
        Ok(_) => panic!("the node must decide document ACP on Vera"),
        Err(error) => panic!("the options must be accepted: {error}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn the_vera_options_configure_document_acp_on_a_vera_node() {
    let strings = Strings::new("/data/worker");
    let genesis = cstr(GENESIS);
    let config = vera(NodeInitOptions {
        vera_genesis_id: genesis.as_ptr(),
        ..strings.options(&[7; 32])
    });
    assert_eq!(config.rpc_address, RPC);
    assert_eq!(config.consensus_key, CONSENSUS_KEY);
    assert_eq!(config.genesis_id, Some([1; 32]));
    assert_eq!(config.deployment_id, 9001);
    assert_eq!(config.worker_dir, PathBuf::from("/data/worker"));
    assert_eq!(
        config.actor,
        defra_node::VeraActor::Secp256k1Key(vec![7; 32].into())
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn the_rpc_address_scheme_is_kept_in_lowercase() {
    let strings = Strings::new("/data/worker");
    let shouted = cstr("HTTP://127.0.0.1:26657/rpc");
    let config = vera(NodeInitOptions {
        vera_rpc_address: shouted.as_ptr(),
        ..strings.options(&[7; 32])
    });
    assert_eq!(config.rpc_address, "http://127.0.0.1:26657/rpc");
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn remote_is_gos_name_for_vera() {
    let strings = Strings::new("/data/worker");
    let remote = cstr("remote");
    let config = vera(NodeInitOptions {
        document_acp_type: remote.as_ptr(),
        ..strings.options(&[7; 32])
    });
    assert_eq!(config.genesis_id, None);
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn the_worker_keeps_its_journal_under_the_store_by_default() {
    let directory = tempfile::tempdir().unwrap();
    let path = cstr(&directory.path().to_string_lossy());
    let strings = Strings::new("");
    let config = vera(NodeInitOptions {
        db_path: path.as_ptr(),
        ..strings.options(&[7; 32])
    });
    assert_eq!(config.worker_dir, directory.path().join("vera-worker"));
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn the_node_identity_owns_the_policies_without_a_signer_key() {
    let identity = unsafe { defra_identity_new(std::ptr::null()) }.identity_ptr;
    let key = crate::state::IDENTITIES
        .get(identity)
        .and_then(|state| state.private_key.as_ref().map(|key| key.to_vec()))
        .expect("a secp256k1 identity the library holds");
    let strings = Strings::new("/data/worker");
    let config = vera(NodeInitOptions {
        identity_ptr: identity,
        ..strings.options(&[])
    });
    assert_eq!(
        config.actor,
        defra_node::VeraActor::Secp256k1Key(key.into())
    );
    defra_identity_free(identity);
}

/// The six `vera_home_` fields, kept alive for the call.
struct HomeStrings {
    genesis: std::ffi::CString,
    epoch_length: std::ffi::CString,
    historical_key: std::ffi::CString,
    commitment: std::ffi::CString,
    committee: std::ffi::CString,
    creator: std::ffi::CString,
}

impl HomeStrings {
    fn new() -> Self {
        Self {
            genesis: cstr(HOME_GENESIS),
            epoch_length: cstr(HOME_EPOCH_LENGTH),
            historical_key: cstr(CONSENSUS_KEY),
            commitment: cstr(HOME_COMMITMENT),
            committee: cstr(HOME_COMMITTEE),
            creator: cstr(HOME_CREATOR),
        }
    }

    /// The valid options of a home trust root over `strings`' Vera options,
    /// with no consensus key.
    fn options(&self, strings: &Strings) -> NodeInitOptions {
        NodeInitOptions {
            vera_consensus_key: std::ptr::null(),
            vera_home_genesis: self.genesis.as_ptr(),
            vera_home_epoch_length: self.epoch_length.as_ptr(),
            vera_home_historical_key: self.historical_key.as_ptr(),
            vera_home_activation_commitment: self.commitment.as_ptr(),
            vera_home_committee: self.committee.as_ptr(),
            vera_home_creator: self.creator.as_ptr(),
            ..strings.options(&[7; 32])
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn the_home_trust_options_configure_a_home_without_a_consensus_key() {
    let strings = Strings::new("/data/worker");
    let home = HomeStrings::new();
    let config = vera(home.options(&strings));
    assert_eq!(config.consensus_key, "");
    assert_eq!(config.genesis_id, None);
    assert_eq!(
        config.home,
        Some(vera::vera_rs::HomeTrust {
            genesis: [2; 32],
            epoch_length: std::num::NonZeroU64::new(256).expect("nonzero"),
            historical_key: hex::decode(CONSENSUS_KEY).expect("the consensus key in hex"),
            activation_commitment: [3; 32],
            committee: vec![5; 8],
            creator: [4; 32],
        })
    );
    assert_eq!(config.deployment_id, 9001);
    assert_eq!(config.worker_dir, PathBuf::from("/data/worker"));
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn a_partial_home_trust_is_refused() {
    let strings = Strings::new("/data/worker");
    let home = HomeStrings::new();
    assert_eq!(
        refused(NodeInitOptions {
            vera_home_genesis: home.genesis.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        "vera_home_epoch_length is required when any vera_home_ option is set"
    );
    assert_eq!(
        refused(NodeInitOptions {
            vera_consensus_key: std::ptr::null(),
            vera_home_genesis: home.genesis.as_ptr(),
            vera_home_epoch_length: home.epoch_length.as_ptr(),
            vera_home_historical_key: home.historical_key.as_ptr(),
            vera_home_activation_commitment: home.commitment.as_ptr(),
            vera_home_committee: home.committee.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        "vera_home_creator is required when any vera_home_ option is set"
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn malformed_home_trust_options_are_refused() {
    let strings = Strings::new("/data/worker");
    let home = HomeStrings::new();
    let not_hex = cstr("zz");
    assert_eq!(
        refused(NodeInitOptions {
            vera_home_genesis: not_hex.as_ptr(),
            ..home.options(&strings)
        }),
        "vera_home_genesis: Invalid character 'z' at position 0"
    );
    let short = cstr("0x0102");
    assert_eq!(
        refused(NodeInitOptions {
            vera_home_genesis: short.as_ptr(),
            ..home.options(&strings)
        }),
        "vera_home_genesis: 2 bytes, not 32"
    );
    let zero = cstr("0");
    assert_eq!(
        refused(NodeInitOptions {
            vera_home_epoch_length: zero.as_ptr(),
            ..home.options(&strings)
        }),
        "vera_home_epoch_length '0' is not a positive number in decimal"
    );
    let bad_key = cstr("ab12");
    let error = refused(NodeInitOptions {
        vera_home_historical_key: bad_key.as_ptr(),
        ..home.options(&strings)
    });
    assert!(error.starts_with("vera_home_historical_key: "), "{error}");
    let bad_committee = cstr("zz");
    assert_eq!(
        refused(NodeInitOptions {
            vera_home_committee: bad_committee.as_ptr(),
            ..home.options(&strings)
        }),
        "vera_home_committee: Invalid character 'z' at position 0"
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn each_required_vera_option_is_named_when_missing() {
    let strings = Strings::new("/data/worker");
    let empty = cstr("");
    let cases = [
        (
            NodeInitOptions {
                vera_rpc_address: empty.as_ptr(),
                ..strings.options(&[7; 32])
            },
            "vera_rpc_address is required for document_acp_type \"vera\"",
        ),
        (
            NodeInitOptions {
                vera_consensus_key: std::ptr::null(),
                ..strings.options(&[7; 32])
            },
            "vera_consensus_key is required for document_acp_type \"vera\"",
        ),
        (
            NodeInitOptions {
                vera_deployment_id: std::ptr::null(),
                ..strings.options(&[7; 32])
            },
            "vera_deployment_id is required for document_acp_type \"vera\"",
        ),
    ];
    for (options, expected) in cases {
        assert_eq!(refused(options), expected);
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn malformed_vera_options_are_refused() {
    let strings = Strings::new("/data/worker");
    let deployment = cstr("nine");
    let genesis = cstr("0x0102");
    assert_eq!(
        refused(NodeInitOptions {
            vera_deployment_id: deployment.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        "vera_deployment_id 'nine' is not a deployment number in decimal"
    );
    assert_eq!(
        refused(NodeInitOptions {
            vera_genesis_id: genesis.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        "vera_genesis_id: 2 bytes, not 32"
    );
    assert_eq!(
        refused(strings.options(&[7; 31])),
        "vera_signer_key must be a 32-byte secp256k1 private key, got 31 bytes"
    );
    let key = [7u8; 32];
    assert_eq!(
        refused(NodeInitOptions {
            vera_signer_key: key.as_ptr(),
            vera_signer_key_len: 0,
            ..strings.options(&[])
        }),
        "vera_signer_key must be a 32-byte secp256k1 private key, got 0 bytes"
    );

    let zero = [0u8; 32];
    let error = refused(strings.options(&zero));
    assert!(
        error.starts_with("vera_signer_key is not a secp256k1 private key: "),
        "{error}"
    );

    let not_a_url = cstr("not-a-URL");
    assert_eq!(
        refused(NodeInitOptions {
            vera_rpc_address: not_a_url.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        "vera_rpc_address: relative URL without a base"
    );
    let websocket = cstr("ws://127.0.0.1:26657");
    assert_eq!(
        refused(NodeInitOptions {
            vera_rpc_address: websocket.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        "vera_rpc_address: the scheme is ws, not http or https"
    );
    for (address, error) in [
        (
            "http:127.0.0.1:26657",
            "vera_rpc_address: the address must start with http://",
        ),
        (
            "https:/127.0.0.1:26657",
            "vera_rpc_address: the address must start with https://",
        ),
        (
            "\u{1}http://127.0.0.1:26657",
            "vera_rpc_address: the address holds a space or a control character",
        ),
        (
            "ht\ttp://127.0.0.1:26657",
            "vera_rpc_address: the address holds a space or a control character",
        ),
    ] {
        let address = cstr(address);
        assert_eq!(
            refused(NodeInitOptions {
                vera_rpc_address: address.as_ptr(),
                ..strings.options(&[7; 32])
            }),
            error
        );
    }

    let not_hex = cstr("zz");
    assert_eq!(
        refused(NodeInitOptions {
            vera_consensus_key: not_hex.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        "vera_consensus_key: Invalid character 'z' at position 0"
    );
    let not_a_key = cstr("ab12");
    let error = refused(NodeInitOptions {
        vera_consensus_key: not_a_key.as_ptr(),
        ..strings.options(&[7; 32])
    });
    assert!(error.starts_with("vera_consensus_key: "), "{error}");
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn the_policies_need_a_secp256k1_owner() {
    let strings = Strings::new("/data/worker");
    assert_eq!(
        refused(strings.options(&[])),
        "document_acp_type \"vera\" needs vera_signer_key or a secp256k1 identity_ptr to \
         own the node's Vera policies"
    );
    let ed25519 = cstr("ed25519");
    let identity = unsafe { defra_identity_new(ed25519.as_ptr()) }.identity_ptr;
    assert_eq!(
        refused(NodeInitOptions {
            identity_ptr: identity,
            ..strings.options(&[])
        }),
        "document_acp_type \"vera\" requires a secp256k1 identity or vera_signer_key; the \
         identity's key is ed25519"
    );

    let did = IDENTITIES
        .get(identity)
        .map(|state| state.did.clone())
        .unwrap();
    let host_held = IDENTITIES.insert(IdentityState {
        did: did.clone(),
        key_type: Some(SigningKeyType::Secp256k1),
        private_key: None,
        public_key_hex: String::new(),
        hold: None,
        bearer_token: None,
    });
    assert_eq!(
        refused(NodeInitOptions {
            identity_ptr: host_held,
            ..strings.options(&[])
        }),
        "document_acp_type \"vera\" needs the identity's secp256k1 private key, which the \
         host keeps; pass it as vera_signer_key"
    );

    let did = cstr(&did);
    let token = cstr("token");
    let bearer =
        unsafe { defra_identity_new_from_bearer_token(did.as_ptr(), token.as_ptr()) }.identity_ptr;
    assert_eq!(
        refused(NodeInitOptions {
            identity_ptr: bearer,
            ..strings.options(&[])
        }),
        "document_acp_type \"vera\" cannot sign with a bearer token identity; pass \
         vera_signer_key"
    );

    defra_identity_free(bearer);
    defra_identity_free(host_held);
    defra_identity_free(identity);
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn an_in_memory_node_names_its_worker_directory() {
    let strings = Strings::new("");
    assert_eq!(
        refused(strings.options(&[7; 32])),
        "vera_worker_dir is required for a node whose store is in memory: the Vera \
         worker's journal must survive restarts"
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn the_worker_key_needs_a_keyring() {
    if std::env::var_os(keyring::KEYRING_SECRET_ENV).is_some() {
        return;
    }
    let strings = Strings::new("/data/worker");
    let error = refused(NodeInitOptions {
        peer_keyring_get: None,
        peer_keyring_set: None,
        ..strings.options(&[7; 32])
    });
    assert!(
        error.starts_with(
            "the Vera worker keeps its signing key in a keyring: set peer_keyring_get and \
             peer_keyring_set, or DEFRA_KEYRING_SECRET to unlock a file keyring at "
        ),
        "{error}"
    );
}

/// The file keyring needs `DEFRA_KEYRING_SECRET`, which this test sets only in
/// a child run of itself, so no other test sees the variable.
#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn a_start_refused_for_an_option_leaves_no_keyring_directory() {
    const NAME: &str =
        "node::vera_tests::a_start_refused_for_an_option_leaves_no_keyring_directory";
    if std::env::var_os(keyring::KEYRING_SECRET_ENV).is_none() {
        let child = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([NAME, "--exact", "--test-threads=1"])
            .env(keyring::KEYRING_SECRET_ENV, "a secret for this test only")
            .output()
            .expect("the child run starts");
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    let directory = tempfile::tempdir().expect("a directory");
    let worker = directory.path().join("worker");
    let strings = Strings::new(worker.to_str().expect("a UTF-8 path"));
    let short = [7u8; 3];
    assert_eq!(
        refused(NodeInitOptions {
            peer_keyring_get: None,
            peer_keyring_set: None,
            store_encryption_key: short.as_ptr(),
            store_encryption_key_len: 3,
            ..strings.options(&[7; 32])
        }),
        "store_encryption_key must be 32 bytes, got 3"
    );
    assert!(!worker.join("keys").exists());
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn a_worker_dir_that_is_a_file_is_refused() {
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("worker");
    std::fs::write(&file, b"not a directory").expect("a file");
    let strings = Strings::new(file.to_str().expect("a UTF-8 path"));
    assert_eq!(
        refused(strings.options(&[7; 32])),
        format!("vera_worker_dir: {} is not a directory", file.display())
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn a_worker_dir_inside_a_file_is_refused() {
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("worker");
    std::fs::write(&file, b"not a directory").expect("a file");
    let strings = Strings::new(file.join("journal").to_str().expect("a UTF-8 path"));
    assert_eq!(
        refused(strings.options(&[7; 32])),
        format!("vera_worker_dir: {} is not a directory", file.display())
    );
    assert!(file.is_file());
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn a_store_worker_dir_inside_a_file_is_refused() {
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("store");
    std::fs::write(&file, b"not a directory").expect("a file");
    let path = cstr(&file.to_string_lossy());
    let strings = Strings::new("");
    assert_eq!(
        refused(NodeInitOptions {
            db_path: path.as_ptr(),
            ..strings.options(&[7; 32])
        }),
        format!("vera_worker_dir: {} is not a directory", file.display())
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn a_host_keyring_needs_both_callbacks() {
    let strings = Strings::new("/data/worker");
    for (get, set) in [
        (Some(keyring_get as _), None),
        (None, Some(keyring_set as _)),
    ] {
        assert_eq!(
            refused(NodeInitOptions {
                peer_keyring_get: get,
                peer_keyring_set: set,
                ..strings.options(&[7; 32])
            }),
            "peer_keyring_get and peer_keyring_set must be set together"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn vera_options_without_vera_document_acp_are_refused() {
    let rpc = cstr(RPC);
    let genesis = cstr(HOME_GENESIS);
    for options in [
        NodeInitOptions {
            vera_rpc_address: rpc.as_ptr(),
            ..local_options()
        },
        NodeInitOptions {
            vera_home_genesis: genesis.as_ptr(),
            ..local_options()
        },
    ] {
        assert_eq!(
            refused(options),
            "the vera_ options are set but document_acp_type is \"local\"; set it to \"vera\""
        );
    }
}
