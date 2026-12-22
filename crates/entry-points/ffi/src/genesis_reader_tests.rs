//! The `genesis_readers` node option, called as a C caller calls it.

use crate::identities::{defra_identity_free, defra_identity_new};
use crate::test_support::{close, cstr, local_options, node_with, text};
use crate::types::NodeInitOptions;

fn new_identity() -> usize {
    let result = unsafe { defra_identity_new(std::ptr::null()) };
    assert_eq!(result.status, 0);
    result.identity_ptr
}

/// Starts a node, returning its startup error when it refuses.
fn start_error(options: NodeInitOptions) -> Option<String> {
    let mut result = unsafe { crate::node::defra_node_new(options) };
    if result.status == 0 {
        close(result.node_ptr);
        return None;
    }
    let error = text(result.error);
    unsafe { crate::types::defra_new_node_result_free(&mut result) };
    Some(error)
}

/// A document can name its own initial reader in a genesis field. Choosing the
/// field installs a projector, which acts as the node's identity: with the
/// option set and no identity the node refuses to start.
#[test]
#[mantra_macros::req_test("defra.node_options.genesis_readers")]
fn a_genesis_reader_option_needs_a_node_identity() {
    let readers = cstr("Note=addressee");
    let error = start_error(NodeInitOptions {
        genesis_readers: readers.as_ptr(),
        ..local_options()
    })
    .expect("a projector with no node identity was accepted");
    assert!(
        error.contains("genesis_readers needs a node identity"),
        "unexpected startup error: {error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.genesis_readers")]
fn a_genesis_reader_option_starts_with_an_identity() {
    let owner = new_identity();
    let readers = cstr("Note=addressee");
    let node = node_with(NodeInitOptions {
        genesis_readers: readers.as_ptr(),
        identity_ptr: owner,
        disable_signing: 0,
        ..local_options()
    });
    close(node);
    defra_identity_free(owner);
}

#[test]
#[mantra_macros::req_test("defra.node_options.genesis_readers")]
fn a_malformed_genesis_reader_option_is_refused() {
    let owner = new_identity();
    let readers = cstr("Note");
    let error = start_error(NodeInitOptions {
        genesis_readers: readers.as_ptr(),
        identity_ptr: owner,
        disable_signing: 0,
        ..local_options()
    })
    .expect("a malformed genesis reader list was accepted");
    assert!(
        error.contains("genesis readers"),
        "unexpected startup error: {error}"
    );
    defra_identity_free(owner);
}

/// Tests that replicate a note from one node to another, which a build
/// without the p2p feature cannot do.
#[cfg(feature = "p2p")]
mod replication {
    use std::ffi::{c_char, c_int};
    use std::time::Duration;

    use crypto::PrivateKey;
    use identity::{Identity, RawIdentity};
    use serde_json::{json, Value};

    use super::*;
    use crate::identities::defra_identity_did;
    use crate::p2p::{defra_p2p_info, defra_p2p_replicator_add};
    use crate::test_support::{ok, ok_json, query_as, register_remote_hex, wait_for};

    /// A `Note`'s genesis grants the `reader` relation, which reads.
    const GENESIS_POLICY: &str = "
name: Genesis Readers
resources:
  - name: notes
    relations:
      - name: writer
      - name: reader
    permissions:
      - name: read
        expr: writer + reader
      - name: update
        expr: writer
      - name: delete
        expr: writer
    ";

    /// A node listening on loopback, which another node's replicator reaches.
    fn p2p_node(options: NodeInitOptions) -> usize {
        let listen = cstr("127.0.0.1:0");
        node_with(NodeInitOptions {
            disable_p2p: 0,
            listening_addresses: listen.as_ptr(),
            ..options
        })
    }

    /// The loopback address other peers reach `node` at.
    fn peer_address(node: usize) -> String {
        wait_for(Duration::from_secs(10), || {
            let info = ok_json(defra_p2p_info(node, 0));
            info.as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .find(|addr| addr.contains("@127.0.0.1:"))
                .map(str::to_string)
                .ok_or_else(|| format!("the node never listened: {info}"))
        })
    }

    /// Adds `GENESIS_POLICY` and the `Note` collection to `node` as `who`, and
    /// answers the policy's ID, which a fresh store derives the same way.
    fn notes(node: usize, who: usize) -> String {
        let policy = cstr(GENESIS_POLICY);
        let added =
            ok_json(unsafe { crate::acp::defra_acp_dac_policy_add(node, who, policy.as_ptr()) });
        let policy_id = added["PolicyID"]
            .as_str()
            .expect("the policy has an ID")
            .to_string();
        let sdl = cstr(&format!(
            r#"type Note @policy(id: "{policy_id}", resource: "notes") {{ body: String addressee: String @immutable }}"#
        ));
        ok(unsafe { crate::collection::defra_collection_add(node, sdl.as_ptr(), who) });
        policy_id
    }

    /// What `who` reads of `Note` on `node`.
    fn notes_of(node: usize, who: usize) -> Value {
        query_as(node, "{ Note { body } }", who)["data"]["Note"].clone()
    }

    /// Waits until `node` holds the document as `who` reads it.
    fn eventually_reads(node: usize, who: usize) {
        wait_for(Duration::from_secs(20), || {
            let got = notes_of(node, who);
            if got == json!([{ "body": "hello" }]) {
                Ok(())
            } else {
                Err(format!("wanted the note, still {got}"))
            }
        });
    }

    /// Replicates the `Note` collection from `source` to `replica`.
    fn replicate(source: usize, replica: usize) {
        let collection = cstr("Note");
        let address = cstr(&peer_address(replica));
        ok(unsafe { defra_p2p_replicator_add(source, collection.as_ptr(), address.as_ptr(), 0) });
    }

    /// A `Note` whose genesis names `addressee`, created by `author`.
    fn create_addressed_note(source: usize, author: usize, addressee: usize) {
        create_note(source, author, addressee, "hello");
    }

    /// A `Note` saying `body` whose genesis names `addressee`, created by `author`.
    fn create_note(source: usize, author: usize, addressee: usize, body: &str) {
        let did = cstr(&ok(defra_identity_did(addressee)));
        let result = query_as(
            source,
            &format!(
                r#"mutation {{ add_Note(input: {{body: "{body}", addressee: "{}"}}) {{ _docID }} }}"#,
                did.to_string_lossy()
            ),
            author,
        );
        assert!(
            result["data"]["add_Note"][0]["_docID"].as_str().is_some(),
            "{result}"
        );
    }

    /// A replica whose identity is `addressee` registers a note whose genesis
    /// names it, so the addressee reads it and a stranger does not. The same
    /// replica without the option still registers the note's signer as owner,
    /// so the owner reads it and a stranger does not.
    #[test]
    #[mantra_macros::req_test("defra.node_options.genesis_readers")]
    fn a_replica_grants_the_reader_its_genesis_names() {
        let author = new_identity();
        let addressee = new_identity();
        let stranger = new_identity();

        // The source's node identity signs the note, which is what a replica
        // registers in its document access control.
        let source = p2p_node(NodeInitOptions {
            identity_ptr: author,
            disable_signing: 0,
            ..local_options()
        });
        let readers = cstr("Note=addressee");
        let granted = p2p_node(NodeInitOptions {
            genesis_readers: readers.as_ptr(),
            identity_ptr: addressee,
            ..local_options()
        });
        let without = p2p_node(NodeInitOptions {
            identity_ptr: addressee,
            ..local_options()
        });

        let policy = notes(source, author);
        assert_eq!(notes(granted, addressee), policy);
        assert_eq!(notes(without, addressee), policy);
        replicate(source, granted);
        replicate(source, without);
        create_addressed_note(source, author, addressee);

        eventually_reads(granted, addressee);
        assert_eq!(
            notes_of(granted, stranger),
            json!([]),
            "a stranger read a note the option registered"
        );
        eventually_reads(without, author);
        assert_eq!(
            notes_of(without, stranger),
            json!([]),
            "a stranger read a note with no reader opt-in"
        );

        close(source);
        close(granted);
        close(without);
        for identity in [author, addressee, stranger] {
            defra_identity_free(identity);
        }
    }

    /// The bodies of the notes `who` reads on `node`, sorted.
    fn bodies_of(node: usize, who: usize) -> Vec<String> {
        let mut bodies: Vec<String> = notes_of(node, who)
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|note| note["body"].as_str().map(str::to_string))
            .collect();
        bodies.sort();
        bodies
    }

    /// Waits until `who` reads exactly `bodies` on `node`.
    fn eventually_reads_bodies(node: usize, who: usize, bodies: &[&str]) {
        wait_for(Duration::from_secs(20), || {
            let got = bodies_of(node, who);
            if got == bodies {
                Ok(())
            } else {
                Err(format!("wanted {bodies:?}, still {got:?}"))
            }
        });
    }

    /// The reader a replica grants follows the node's identity: once the host
    /// sets it from `first` to `second`, a note addressed to `second` is
    /// granted and one addressed to `first` is not; once the host clears it,
    /// a note addressed to `second` is granted to nobody.
    #[test]
    #[mantra_macros::req_test("defra.node_options.genesis_readers")]
    fn a_replica_grants_the_reader_its_current_identity_names() {
        let author = new_identity();
        let first = new_identity();
        let second = new_identity();
        let stranger = new_identity();

        let source = p2p_node(NodeInitOptions {
            identity_ptr: author,
            disable_signing: 0,
            ..local_options()
        });
        let readers = cstr("Note=addressee");
        let replica = p2p_node(NodeInitOptions {
            genesis_readers: readers.as_ptr(),
            identity_ptr: first,
            ..local_options()
        });
        assert_eq!(notes(replica, stranger), notes(source, author));
        replicate(source, replica);

        ok(crate::acp::defra_node_set_identity(replica, second));
        create_note(source, author, first, "to first");
        create_note(source, author, second, "to second");
        eventually_reads_bodies(replica, author, &["to first", "to second"]);
        assert_eq!(bodies_of(replica, second), ["to second"]);
        assert!(
            bodies_of(replica, first).is_empty(),
            "the identity the node no longer has was granted"
        );
        assert!(bodies_of(replica, stranger).is_empty());

        ok(crate::acp::defra_node_set_identity(replica, 0));
        create_note(source, author, second, "after clearing");
        eventually_reads_bodies(
            replica,
            author,
            &["after clearing", "to first", "to second"],
        );
        assert_eq!(
            bodies_of(replica, second),
            ["to second"],
            "a node without an identity granted a reader"
        );

        close(source);
        close(replica);
        for identity in [author, first, second, stranger] {
            defra_identity_free(identity);
        }
    }

    /// A key a host keeps: the node signs with it through a callback, so its
    /// identity holds no private key in the process.
    struct HostKey {
        private: crypto::Secp256r1PrivateKey,
        did: String,
        public: Vec<u8>,
    }

    impl HostKey {
        fn new() -> &'static Self {
            let private = crypto::generate_secp256r1().unwrap();
            let identity = RawIdentity::from_secp256r1(private.clone()).unwrap();
            Box::leak(Box::new(Self {
                did: identity.did().unwrap().to_string(),
                public: identity.public_key_bytes(),
                private,
            }))
        }

        fn handle(&'static self) -> usize {
            self as *const Self as usize
        }
    }

    unsafe extern "C" fn sign(
        signer_handle: usize,
        _did: *const c_char,
        _key_type: *const c_char,
        payload_ptr: *const u8,
        payload_len: usize,
        out_signature_ptr: *mut u8,
        out_signature_capacity: usize,
        out_signature_len: *mut usize,
    ) -> c_int {
        let key = &*(signer_handle as *const HostKey);
        let payload = std::slice::from_raw_parts(payload_ptr, payload_len);
        let Ok(signature) = key.private.sign(payload) else {
            return 2;
        };
        if signature.len() > out_signature_capacity {
            return 3;
        }
        std::ptr::copy_nonoverlapping(signature.as_ptr(), out_signature_ptr, signature.len());
        *out_signature_len = signature.len();
        0
    }

    /// A replica whose identity's key stays on the host grants the reader its
    /// genesis names all the same, though the node keeps no raw identity.
    #[test]
    #[mantra_macros::req_test("defra.node_options.genesis_readers")]
    fn a_replica_whose_identity_is_a_remote_signer_grants_the_reader_its_genesis_names() {
        let key = HostKey::new();
        let did = cstr(&key.did);
        let public = cstr(&hex::encode(&key.public));
        let key_type = cstr("secp256r1");
        let registered = register_remote_hex(
            did.as_ptr(),
            public.as_ptr(),
            key_type.as_ptr(),
            key.handle(),
            sign,
        );
        assert_eq!(
            registered.status,
            0,
            "{}",
            crate::test_support::text(registered.error)
        );
        let addressee = registered.identity_ptr;

        let author = new_identity();
        let stranger = new_identity();
        let source = p2p_node(NodeInitOptions {
            identity_ptr: author,
            disable_signing: 0,
            ..local_options()
        });
        let readers = cstr("Note=addressee");
        let granted = p2p_node(NodeInitOptions {
            genesis_readers: readers.as_ptr(),
            identity_ptr: addressee,
            ..local_options()
        });

        assert_eq!(notes(granted, addressee), notes(source, author));
        replicate(source, granted);
        create_addressed_note(source, author, addressee);
        eventually_reads(granted, addressee);
        assert_eq!(
            notes_of(granted, stranger),
            json!([]),
            "a stranger read a registered note"
        );

        close(source);
        close(granted);
        defra_identity_free(author);
        defra_identity_free(stranger);
        defra_identity_free(addressee);
    }
}
