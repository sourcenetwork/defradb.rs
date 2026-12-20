//! A node a C host starts with "vera" document ACP, against a Vera node
//! running in the test process.

use std::ffi::{c_char, c_int, CStr};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use vera_embedded::{Deployment, HostConfig, HostDevice, HostedNode};

use serde_json::json;

use crate::document::defra_document_add;
use crate::identities::{
    defra_identity_did, defra_identity_free, defra_identity_new,
    defra_identity_new_from_private_key,
};
use crate::test_support::{
    add_collection, close, cstr, err, local_options, node_with, ok, ok_json, query, query_as,
    wait_for,
};
use crate::types::{CollectionOptions, NodeInitOptions};

/// A new secp256k1 identity whose key the FFI holds.
fn new_identity() -> usize {
    let result = unsafe { defra_identity_new(std::ptr::null()) };
    assert_eq!(result.status, 0, "a new identity");
    result.identity_ptr
}

const DEPLOYMENT: u64 = 9001;
/// The compressed secp256k1 key of the deployment's only operator.
const OPERATOR: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// The secp256k1 key that owns the node's Vera policies.
const ACTOR_KEY: [u8; 32] = [7; 32];

const POLICY: &str = r#"
name: Viewer Policy
resources:
  - name: users
    relations:
      - name: viewer
      - name: editor
      - name: remover
    permissions:
      - name: read
        expr: viewer
      - name: update
        expr: editor
      - name: delete
        expr: remover
"#;

/// The host's keystore: keys by name.
struct Keys(HopscotchMap<String, Vec<u8>, RandomState>);

unsafe fn keys_and_name<'call>(context: usize, name: *const c_char) -> (&'call Keys, String) {
    let keys = &*(context as *const Keys);
    (keys, CStr::from_ptr(name).to_string_lossy().into_owned())
}

unsafe extern "C" fn get(
    context: usize,
    name: *const c_char,
    out_key: *mut u8,
    out_key_capacity: usize,
    out_key_len: *mut usize,
) -> c_int {
    let (keys, name) = keys_and_name(context, name);
    let Some(key) = keys.0.get(&name) else {
        return crate::peer_keyring::DEFRA_KEYRING_NOT_FOUND;
    };
    *out_key_len = key.len();
    if key.len() <= out_key_capacity {
        std::ptr::copy_nonoverlapping(key.as_ptr(), out_key, key.len());
    }
    0
}

unsafe extern "C" fn set(context: usize, name: *const c_char, key: *const u8, len: usize) -> c_int {
    let (keys, name) = keys_and_name(context, name);
    keys.0
        .insert(name, std::slice::from_raw_parts(key, len).to_vec());
    0
}

/// How many times a start is tried on a fresh directory before it fails, as
/// the integration harness's shared Vera node tries it.
const START_ATTEMPTS: usize = 3;

/// A single-validator Vera node serving JSON-RPC on a loopback port, kept in
/// a fresh directory under `directory` on each try.
fn vera_node(directory: &std::path::Path) -> HostedNode {
    let mut last = None;
    for attempt in 0..START_ATTEMPTS {
        match start_vera_node(&directory.join(format!("vera-{attempt}"))) {
            Ok(node) => return node,
            Err(error) => last = Some(error),
        }
    }
    panic!(
        "the Vera node starts: {}",
        last.expect("at least one attempt")
    );
}

/// Why one attempt to start the test's Vera node failed.
#[derive(Debug, thiserror::Error)]
enum StartError {
    #[error(transparent)]
    Vera(#[from] vera_embedded::Error),
    #[error(transparent)]
    Edge(#[from] edge::EdgeError),
}

fn start_vera_node(directory: &std::path::Path) -> Result<HostedNode, StartError> {
    let edge = crate::runtime::edge().expect("the edge runtime");
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let start = HostedNode::start_serving(
        HostConfig {
            transport: Default::default(),
            data_dir: directory.to_path_buf(),
            deployment: Deployment {
                sealed_bulletin: false,
                chain_id: DEPLOYMENT,
                threshold: 1,
                operator_keys: vec![OPERATOR.to_owned()],
                created,
                policies: Vec::new(),
                devices: Vec::new(),
            },
            device: HostDevice::Alone,
            listen: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            dialable: None,
            start_deadline: Duration::from_secs(60),
            stop_deadline: Duration::from_secs(30),
        },
        Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        edge,
    );
    Ok(edge.block_on(start)??)
}

/// A C host's node deciding document ACP on a Vera node running in the
/// test process, with the directory and keystore both keep their state in.
/// Dropped without [`VeraHost::stop`], as when a test panics, it still
/// closes the node before the keystore its callbacks read goes.
struct VeraHost {
    directory: tempfile::TempDir,
    vera: Option<HostedNode>,
    _keys: Box<Keys>,
    node: usize,
}

impl VeraHost {
    fn start() -> Self {
        Self::start_with(0)
    }

    /// A host whose node starts with `disable_signing`.
    fn start_with(disable_signing: c_int) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let vera = vera_node(directory.path());
        let rpc = vera.rpc_addr().expect("a JSON-RPC listener");

        let keys = Box::new(Keys(HopscotchMap::with_hasher(RandomState::default())));
        let path = cstr(&directory.path().join("node").to_string_lossy());
        let acp_type = cstr("vera");
        let rpc_address = cstr(&format!("http://{rpc}"));
        // The hosted node is a home: its epoch-0 ML-DSA-65 committee is
        // what a client of it trusts, not a consensus key.
        let home = vera.home_trust_root().expect("the hosted node is a home");
        let home_genesis = cstr(&hex::encode(home.genesis));
        let home_epoch_length = cstr(&home.epoch_length.get().to_string());
        let home_historical_key = cstr(&hex::encode(&home.historical_key));
        let home_commitment = cstr(&hex::encode(home.activation_commitment));
        let home_committee = cstr(&hex::encode(&home.committee));
        let home_creator = cstr(&hex::encode(home.creator));
        let deployment = cstr(&vera.chain_id().to_string());
        let node = node_with(NodeInitOptions {
            db_path: path.as_ptr(),
            document_acp_type: acp_type.as_ptr(),
            vera_rpc_address: rpc_address.as_ptr(),
            vera_deployment_id: deployment.as_ptr(),
            vera_home_genesis: home_genesis.as_ptr(),
            vera_home_epoch_length: home_epoch_length.as_ptr(),
            vera_home_historical_key: home_historical_key.as_ptr(),
            vera_home_activation_commitment: home_commitment.as_ptr(),
            vera_home_committee: home_committee.as_ptr(),
            vera_home_creator: home_creator.as_ptr(),
            vera_signer_key: ACTOR_KEY.as_ptr(),
            vera_signer_key_len: ACTOR_KEY.len() as c_int,
            peer_keyring_get: Some(get),
            peer_keyring_set: Some(set),
            peer_keyring_context: &*keys as *const Keys as usize,
            disable_signing,
            ..local_options()
        });
        Self {
            directory,
            vera: Some(vera),
            _keys: keys,
            node,
        }
    }

    fn stop(mut self) {
        close(std::mem::take(&mut self.node));
        let vera = self.vera.take().expect("the Vera node runs until stopped");
        let edge = crate::runtime::edge().expect("the edge runtime");
        edge.block_on(vera.stop())
            .expect("the edge runs the stop")
            .expect("the Vera node stops");
    }
}

impl Drop for VeraHost {
    fn drop(&mut self) {
        if self.node != 0 {
            let _ = super::defra_node_close(std::mem::take(&mut self.node));
        }
        if let (Some(vera), Some(edge)) = (self.vera.take(), crate::runtime::edge()) {
            let _ = edge.block_on(vera.stop());
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_config")]
fn a_c_host_decides_document_acp_on_a_vera_node() {
    let host = VeraHost::start();
    let node = host.node;
    let directory = host.directory.path();

    let reported = ok_json(super::defra_node_options(node));
    assert_eq!(reported["DocumentACP"]["DocumentACPType"], "remote");
    assert!(
        directory.join("node").join("vera-worker").is_dir(),
        "the worker journals under the store"
    );

    let owner_key = cstr(&hex::encode(ACTOR_KEY));
    let owner = unsafe { defra_identity_new_from_private_key(owner_key.as_ptr()) }.identity_ptr;
    let policy = cstr(POLICY);
    let added =
        ok_json(unsafe { crate::acp::defra_acp_dac_policy_add(node, owner, policy.as_ptr()) });
    let policy_id = added["PolicyID"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| panic!("Vera names the policy: {added}"))
        .to_owned();

    // The writer and the reader are not the policy's owner: the node signs
    // each one's Vera delegation with the key the FFI holds for it.
    let writer = new_identity();
    let reader = new_identity();
    let sdl = cstr(&format!(
        r#"type User @policy(id: "{policy_id}", resource: "users") {{ name: String }}"#
    ));
    ok(unsafe { crate::collection::defra_collection_add(node, sdl.as_ptr(), owner) });
    let created = query_as(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
        writer,
    );
    let doc_id = created["data"]["add_User"][0]["_docID"]
        .as_str()
        .unwrap_or_else(|| panic!("the writer creates the document: {created}"))
        .to_owned();

    let read = |who| query_as(node, "{ User { name } }", who)["data"]["User"].clone();
    let sees = |who, expected: serde_json::Value| {
        wait_for(Duration::from_secs(30), || {
            let seen = read(who);
            if seen == expected {
                Ok(())
            } else {
                Err(format!("saw {seen}, not {expected}"))
            }
        })
    };
    sees(writer, json!([{"name": "Alice"}]));
    assert_eq!(read(reader), json!([]));

    let collection = cstr("User");
    let doc = cstr(&doc_id);
    let relation = cstr("viewer");
    let actor = cstr(&ok(defra_identity_did(reader)));
    let granted = ok_json(unsafe {
        crate::acp::defra_acp_dac_relationship_add(
            node,
            writer,
            collection.as_ptr(),
            doc.as_ptr(),
            relation.as_ptr(),
            actor.as_ptr(),
        )
    });
    assert_eq!(granted, json!({"ExistedAlready": false}));
    sees(reader, json!([{"name": "Alice"}]));

    defra_identity_free(reader);
    defra_identity_free(writer);
    defra_identity_free(owner);
    host.stop();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn a_c_host_write_that_asks_for_no_signature_is_refused() {
    let host = VeraHost::start();
    let node = host.node;
    add_collection(node, "type Widget { name: String }");

    let name = cstr("Widget");
    let json = cstr(r#"{"name": "w"}"#);
    let unsigned = CollectionOptions {
        name: name.as_ptr(),
        enable_signing: -1,
        ..CollectionOptions::default()
    };
    assert_eq!(
        err(unsafe { defra_document_add(node, json.as_ptr(), 0, std::ptr::null(), unsigned, 0) }),
        "enableSigning: false is refused: this node is in Vera mode and signs every block it \
         writes; leave enableSigning out of the write"
    );
    assert_eq!(
        query(node, "{ Widget { name } }")["data"]["Widget"],
        json!([])
    );

    host.stop();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn a_c_host_write_on_a_vera_node_started_without_signing_is_signed() {
    let host = VeraHost::start_with(1);
    let node = host.node;
    let reported = ok_json(super::defra_node_options(node));
    assert_eq!(reported["DB"]["EnableSigning"], true, "{reported}");
    add_collection(node, "type Widget { name: String }");

    let added = query(
        node,
        r#"mutation { add_Widget(input: {name: "w"}) { _docID } }"#,
    );
    let doc_id = added["data"]["add_Widget"][0]["_docID"]
        .as_str()
        .unwrap_or_else(|| panic!("the write succeeds: {added}"))
        .to_owned();
    let name = cstr("Widget");
    let json = cstr(r#"{"name": "v"}"#);
    let unset = CollectionOptions {
        name: name.as_ptr(),
        ..CollectionOptions::default()
    };
    let ids =
        ok_json(unsafe { defra_document_add(node, json.as_ptr(), 0, std::ptr::null(), unset, 0) });
    let added_through_call = ids[0].as_str().expect("add answers with an ID");

    for doc in [doc_id.as_str(), added_through_call] {
        let commits = query(
            node,
            &format!(r#"{{ _commits(docID: "{doc}") {{ signature {{ identity }} }} }}"#),
        );
        let rows = commits["data"]["_commits"]
            .as_array()
            .unwrap_or_else(|| panic!("no commits in {commits}"));
        assert!(!rows.is_empty(), "{doc} has blocks");
        assert!(
            rows.iter().all(|row| !row["signature"].is_null()),
            "every block of {doc} is signed: {commits}"
        );
    }

    host.stop();
}
