use super::*;
use crate::test_support::{close, cstr, err, local_options, node_with, ok};

#[test]
fn a_node_without_p2p_has_no_addresses_but_refuses_peer_calls() {
    let node = node_with(local_options());
    assert_eq!(ok(defra_p2p_info(node, 0)), "null");
    assert_eq!(err(defra_p2p_peer_list(node, 0)), ERR_NO_P2P);
    close(node);
}

#[test]
#[mantra_macros::req_test("defra.node.p2p_peer_admission")]
fn peer_admission_needs_p2p() {
    let node = node_with(local_options());
    let peer = cstr("ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6");
    assert_eq!(
        err(unsafe { defra_p2p_allow_peer(node, peer.as_ptr(), 0) }),
        ERR_NO_P2P
    );
    assert_eq!(
        err(unsafe { defra_p2p_deny_peer(node, peer.as_ptr(), 0) }),
        ERR_NO_P2P
    );
    close(node);
}

#[test]
fn a_filtered_replicator_refuses_filters_that_are_not_json() {
    let node = node_with(local_options());
    let collections = cstr("User");
    let addresses =
        cstr("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:1");
    let filters = cstr("{not json");
    let error = err(unsafe {
        defra_p2p_replicator_add_with_filter(
            node,
            collections.as_ptr(),
            addresses.as_ptr(),
            filters.as_ptr(),
            0,
        )
    });
    assert!(error.contains("filters_json"), "{error}");
    close(node);
}

#[test]
fn a_replicator_retry_needs_p2p() {
    let node = node_with(local_options());
    assert_eq!(err(defra_p2p_replicator_retry(node, 0)), ERR_NO_P2P);
    close(node);
}

#[test]
fn a_node_without_p2p_has_no_shareable_address_yet() {
    let node = node_with(local_options());
    assert_eq!(ok(defra_mobile_shareable_address(node, 0)), "null");
    close(node);
}

#[test]
fn an_invalid_handle_has_no_shareable_address() {
    assert_eq!(
        err(defra_mobile_shareable_address(usize::MAX, 0)),
        crate::target::ERR_INVALID_HANDLE
    );
}

#[test]
fn a_transaction_handle_is_refused_as_a_transaction() {
    let node = node_with(local_options());
    let txn = crate::txn::defra_transaction_create(node, 0);
    assert_eq!(txn.status, 0);
    assert_eq!(
        err(defra_p2p_peer_list(txn.txn_ptr, 0)),
        "not supported: P2P in a transaction"
    );
    crate::txn::defra_transaction_discard(txn.txn_ptr);
    close(node);
}

#[test]
fn the_sync_status_needs_p2p() {
    let node = node_with(local_options());
    assert_eq!(err(defra_mobile_sync_status(node, 0)), ERR_NO_P2P);
    close(node);
}

#[test]
fn a_network_change_is_refused_without_p2p() {
    let node = node_with(local_options());
    assert_eq!(err(defra_mobile_notify_network_change(node, 0)), ERR_NO_P2P);
    close(node);
}

#[test]
fn a_bad_timeout_fails_before_syncing() {
    let node = node_with(local_options());
    let collection = cstr("User");
    let doc_ids = cstr("");
    let timeout = cstr("30");
    let error = err(unsafe {
        defra_p2p_document_sync(
            node,
            collection.as_ptr(),
            doc_ids.as_ptr(),
            timeout.as_ptr(),
            0,
        )
    });
    assert!(error.contains("missing unit"), "{error}");
    close(node);
}

/// Tests that run a node with a transport, which a build without the p2p
/// feature does not have.
#[cfg(feature = "p2p")]
mod pinc {
    use std::ffi::CString;
    use std::time::Duration;

    use serde_json::{json, Value};

    use super::super::*;
    use crate::acp::defra_acp_nac_relationship_add;
    use crate::test_support::{
        add_collection, close, cstr, err, local_options, node_with, ok, ok_json, query, wait_for,
    };
    use crate::types::NodeInitOptions;

    /// A pinc node on a free loopback port.
    fn p2p_node() -> usize {
        let listen = cstr("127.0.0.1:0");
        node_with(NodeInitOptions {
            disable_p2p: 0,
            listening_addresses: listen.as_ptr(),
            ..local_options()
        })
    }

    /// A valid pinc peer id no node in these tests runs with: a node started
    /// with it alone admits nobody that dials.
    const UNRELATED_PEER: &str = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6";

    /// The loopback address other peers reach `node` at.
    fn address(node: usize) -> String {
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

    /// The peer id `address` names.
    fn peer_id(address: &str) -> &str {
        address.split('@').next().unwrap_or_default()
    }

    /// Dials `address` from `node`, tolerating either outcome of a refused
    /// dial: the call can fail, or answer before the peer's refusal lands and
    /// the peer closes the session at once. The caller asserts what the node
    /// being dialled admits.
    fn dial(node: usize, address: &CString) {
        let _ = crate::test_support::take(unsafe { defra_p2p_connect(node, address.as_ptr(), 0) });
    }

    /// How many peers `node` is connected to.
    fn connected(node: usize) -> usize {
        ok_json(defra_p2p_peer_list(node, 0))
            .as_array()
            .map_or(0, Vec::len)
    }

    /// `pinc_public_addrs` reach the node: its peer info lists them ahead
    /// of the loopback address it binds.
    #[test]
    #[mantra_macros::req_test("defra.cli.pinc.public_addrs")]
    fn a_public_address_is_listed_first() {
        let listen = cstr("127.0.0.1:0");
        let public = cstr("203.0.113.7:9171");
        let node = node_with(NodeInitOptions {
            disable_p2p: 0,
            listening_addresses: listen.as_ptr(),
            pinc_public_addrs: public.as_ptr(),
            ..local_options()
        });
        address(node);
        let info = ok_json(defra_p2p_info(node, 0));
        assert!(
            info[0]
                .as_str()
                .is_some_and(|addr| addr.ends_with("@203.0.113.7:9171")),
            "{info}"
        );
        close(node);
    }

    /// Polls `read` until it answers `want`, or fails after 20 seconds.
    fn eventually<R>(want: Value, read: R)
    where
        R: EventuallyCallback,
    {
        wait_for(Duration::from_secs(20), || {
            let got = read();
            if got == want {
                Ok(())
            } else {
                Err(format!("wanted {want}, still {got}"))
            }
        })
    }

    /// A host that leaves `listening_addresses` empty gets a node bound on
    /// loopback: its peer info lists a loopback address, which a node bound
    /// on every interface never lists.
    #[test]
    fn a_node_that_names_no_listening_address_binds_loopback() {
        let node = node_with(NodeInitOptions {
            disable_p2p: 0,
            ..local_options()
        });
        address(node);
        close(node);
    }

    #[test]
    fn a_replicator_pushes_documents_to_its_peer() {
        let source = p2p_node();
        let target = p2p_node();
        for node in [source, target] {
            add_collection(node, "type User { name: String }");
        }

        let collections = cstr("User");
        let target_address = cstr(&address(target));
        ok(unsafe {
            defra_p2p_replicator_add(source, collections.as_ptr(), target_address.as_ptr(), 0)
        });
        let replicators = ok_json(defra_p2p_replicator_list(source, 0));
        assert_eq!(
            replicators.as_array().map(Vec::len),
            Some(1),
            "{replicators}"
        );
        assert!(
            replicators[0]["Addresses"].is_array(),
            "Go's client.Replicator shape: {replicators}"
        );

        query(
            source,
            r#"mutation { add_User(input: {name: "replicated"}) { _docID } }"#,
        );
        eventually(json!([{"name": "replicated"}]), || {
            query(target, "{ User { name } }")["data"]["User"].clone()
        });

        ok(defra_p2p_replicator_retry(source, 0));
        assert_eq!(
            query(target, "{ User { name } }")["data"]["User"],
            json!([{"name": "replicated"}]),
            "a retry pass re-pushes nothing twice"
        );

        close(source);
        close(target);
    }

    /// A replicator with a filter pushes only the documents it selects.
    #[test]
    fn a_filtered_replicator_pushes_only_what_its_filter_selects() {
        let source = p2p_node();
        let target = p2p_node();
        for node in [source, target] {
            // A replication filter field must be immutable, so a filtered
            // replica cannot be stranded by an update.
            add_collection(node, "type User { name: String @immutable }");
        }

        let collections = cstr("User");
        let target_address = cstr(&address(target));
        let filters = cstr(r#"{"User": {"Field": "name", "Value": "kept"}}"#);
        ok(unsafe {
            defra_p2p_replicator_add_with_filter(
                source,
                collections.as_ptr(),
                target_address.as_ptr(),
                filters.as_ptr(),
                0,
            )
        });
        for name in ["skipped", "kept"] {
            query(
                source,
                &format!(r#"mutation {{ add_User(input: {{name: "{name}"}}) {{ _docID }} }}"#),
            );
        }
        eventually(json!([{"name": "kept"}]), || {
            query(target, "{ User { name } }")["data"]["User"].clone()
        });

        close(source);
        close(target);
    }

    #[test]
    fn p2p_collections_are_added_listed_and_removed() {
        let node = p2p_node();
        let created = add_collection(node, "type User { name: String }");
        let collection_id = created[0]["CollectionID"]
            .as_str()
            .unwrap_or("User")
            .to_string();

        let collections = cstr("User");
        ok(unsafe { defra_p2p_collection_add(node, collections.as_ptr(), 0) });
        let listed = ok_json(defra_p2p_collection_list(node, 0));
        assert_eq!(
            listed.as_array().map(Vec::len),
            Some(1),
            "{listed} ({collection_id})"
        );

        ok(unsafe { defra_p2p_collection_delete(node, collections.as_ptr(), 0) });
        assert_eq!(ok_json(defra_p2p_collection_list(node, 0)), json!([]));
        close(node);
    }

    /// A sync the network refuses answers with the refusal's text alone, as
    /// Go's and every other client's does.
    #[test]
    fn a_refused_sync_reads_as_the_other_clients_do() {
        let node = p2p_node();
        let created = add_collection(node, "type User { name: String }");
        let collection_id = cstr(created[0]["CollectionID"].as_str().unwrap_or_default());
        let no_timeout = cstr("");
        let error = err(unsafe {
            defra_p2p_collection_sync_branchable(
                node,
                collection_id.as_ptr(),
                no_timeout.as_ptr(),
                0,
            )
        });
        assert_eq!(error, "collection is not branchable");
        close(node);
    }

    #[test]
    fn peers_connect_and_disconnect() {
        let first = p2p_node();
        let second = p2p_node();

        let second_address = cstr(&address(second));
        ok(unsafe { defra_p2p_connect(first, second_address.as_ptr(), 0) });
        let peers = ok_json(defra_p2p_peer_list(first, 0));
        assert_eq!(peers.as_array().map(Vec::len), Some(1), "{peers}");

        ok(unsafe { defra_p2p_disconnect(first, second_address.as_ptr(), 0) });
        close(first);
        close(second);
    }

    /// A peer the node's explicit allowlist refuses is let in when a host
    /// admits it at runtime, without a restart, and no other peer is.
    #[test]
    #[mantra_macros::req_test("defra.node.p2p_peer_admission")]
    fn a_peer_the_allowlist_refuses_connects_once_allowed_at_runtime() {
        let node_a = p2p_node();
        let node_c = p2p_node();
        let listen = cstr("127.0.0.1:0");
        let unrelated = cstr(UNRELATED_PEER);
        let node_b = node_with(NodeInitOptions {
            disable_p2p: 0,
            listening_addresses: listen.as_ptr(),
            pinc_allowed_peers: unrelated.as_ptr(),
            ..local_options()
        });
        let address_a = address(node_a);
        let peer_a = cstr(peer_id(&address_a));
        let address_b = cstr(&address(node_b));

        // The allowlist refuses node_a before admission. Whether the dial
        // fails at once or comes up for a moment before the peer closes it,
        // node_b never admits the peer.
        dial(node_a, &address_b);
        eventually(json!(0), || json!(connected(node_b)));
        eventually(json!(0), || json!(connected(node_a)));

        ok(unsafe { defra_p2p_allow_peer(node_b, peer_a.as_ptr(), 0) });
        ok(unsafe { defra_p2p_connect(node_a, address_b.as_ptr(), 0) });
        eventually(json!(1), || json!(connected(node_a)));
        eventually(json!(1), || json!(connected(node_b)));

        // Admission widened the allowlist by exactly one peer.
        dial(node_c, &address_b);
        eventually(json!(0), || json!(connected(node_c)));
        assert_eq!(connected(node_b), 1);

        close(node_a);
        close(node_b);
        close(node_c);
    }

    /// A C node started with an explicitly empty allowlist admits nobody
    /// until the host admits one peer at runtime, and still refuses the rest.
    #[test]
    #[mantra_macros::req_test("defra.node.p2p_peer_admission")]
    fn an_explicitly_empty_allowlist_admits_only_the_peer_allowed_at_runtime() {
        let node_a = p2p_node();
        let node_c = p2p_node();
        let listen = cstr("127.0.0.1:0");
        let node_b = node_with(NodeInitOptions {
            disable_p2p: 0,
            listening_addresses: listen.as_ptr(),
            pinc_allowed_peers: std::ptr::null(),
            pinc_allowed_peers_explicit: 1,
            ..local_options()
        });
        let address_a = address(node_a);
        let peer_a = cstr(peer_id(&address_a));
        let address_b = cstr(&address(node_b));

        dial(node_a, &address_b);
        eventually(json!(0), || json!(connected(node_b)));
        eventually(json!(0), || json!(connected(node_a)));

        ok(unsafe { defra_p2p_allow_peer(node_b, peer_a.as_ptr(), 0) });
        ok(unsafe { defra_p2p_connect(node_a, address_b.as_ptr(), 0) });
        eventually(json!(1), || json!(connected(node_a)));
        eventually(json!(1), || json!(connected(node_b)));

        dial(node_c, &address_b);
        eventually(json!(0), || json!(connected(node_c)));
        assert_eq!(connected(node_b), 1);

        close(node_a);
        close(node_b);
        close(node_c);
    }

    /// A denied peer's connection is cut, it cannot reconnect, and the node
    /// refuses its own dial to the peer too, until it is admitted again.
    #[test]
    #[mantra_macros::req_test("defra.node.p2p_peer_admission")]
    fn a_denied_peer_is_cut_off_and_neither_admitted_nor_dialled() {
        let node_a = p2p_node();
        let node_b = p2p_node();
        let address_a = address(node_a);
        let peer_a = cstr(peer_id(&address_a));
        let address_a = cstr(&address_a);
        let address_b = cstr(&address(node_b));

        ok(unsafe { defra_p2p_connect(node_a, address_b.as_ptr(), 0) });
        eventually(json!(1), || json!(connected(node_b)));

        ok(unsafe { defra_p2p_deny_peer(node_b, peer_a.as_ptr(), 0) });
        eventually(json!(0), || json!(connected(node_b)));
        eventually(json!(0), || json!(connected(node_a)));

        // The denied peer's redial reaches a node that refuses it. node_a's
        // own connect can answer before that refusal lands, so what the denial
        // guarantees is that the barring node never admits the peer.
        dial(node_a, &address_b);
        eventually(json!(0), || json!(connected(node_b)));
        eventually(json!(0), || json!(connected(node_a)));

        // The bar holds in the other direction: node_b refuses its own dial
        // outright, so its reconnect logic cannot undo the denial.
        let outbound = err(unsafe { defra_p2p_connect(node_b, address_a.as_ptr(), 0) });
        assert!(!outbound.is_empty(), "a refused dial reports why");
        assert_eq!(connected(node_b), 0);

        // node_b's allowlist names no peer, so it admits everyone: what brings
        // node_a back is the lift of the denial alone.
        ok(unsafe { defra_p2p_allow_peer(node_b, peer_a.as_ptr(), 0) });
        ok(unsafe { defra_p2p_connect(node_a, address_b.as_ptr(), 0) });
        eventually(json!(1), || json!(connected(node_b)));

        close(node_a);
        close(node_b);
    }

    /// A malformed peer id is refused with the message the node's allowlist
    /// gives that entry at start, not silently ignored.
    #[test]
    #[mantra_macros::req_test("defra.node.p2p_peer_admission")]
    fn a_malformed_peer_id_is_refused_with_the_allowlists_message() {
        let node = p2p_node();
        let malformed = "not-a-peer";
        let startup = defra_pinc::check_allowed_peer(malformed)
            .unwrap_err()
            .to_string();
        assert!(
            startup.starts_with("invalid pinc allowlist entry"),
            "{startup}"
        );
        let peer = cstr(malformed);
        assert_eq!(
            err(unsafe { defra_p2p_allow_peer(node, peer.as_ptr(), 0) }),
            startup
        );
        assert_eq!(
            err(unsafe { defra_p2p_deny_peer(node, peer.as_ptr(), 0) }),
            startup
        );
        close(node);
    }

    /// Denying a peer drops its replicator registration, and admitting the
    /// peer again lifts the bar without restoring the registration.
    #[test]
    #[mantra_macros::req_test("defra.node.p2p_peer_admission")]
    fn a_denial_drops_the_replicator_and_admitting_does_not_restore_it() {
        let source = p2p_node();
        let target = p2p_node();
        for node in [source, target] {
            add_collection(node, "type User { name: String }");
        }
        let collections = cstr("User");
        let target_address = address(target);
        let target_peer = cstr(peer_id(&target_address));
        let target_address = cstr(&target_address);
        ok(unsafe {
            defra_p2p_replicator_add(source, collections.as_ptr(), target_address.as_ptr(), 0)
        });
        assert_eq!(
            ok_json(defra_p2p_replicator_list(source, 0))
                .as_array()
                .map(Vec::len),
            Some(1)
        );

        ok(unsafe { defra_p2p_deny_peer(source, target_peer.as_ptr(), 0) });
        assert_eq!(ok_json(defra_p2p_replicator_list(source, 0)), json!([]));

        ok(unsafe { defra_p2p_allow_peer(source, target_peer.as_ptr(), 0) });
        assert_eq!(ok_json(defra_p2p_replicator_list(source, 0)), json!([]));

        close(source);
        close(target);
    }

    /// Admission and denial check the caller's node permissions: admitting
    /// needs `P2pPeerConnect`, denying needs `P2pPeerDisconnect`, and lifting
    /// a denial needs `P2pPeerDisconnect` as well as `P2pPeerConnect`.
    #[test]
    #[mantra_macros::req_test("defra.node.p2p_peer_admission")]
    fn p2p_peer_admission_checks_the_callers_node_permissions() {
        let owner = identity();
        let admitter = identity();
        let listen = cstr("127.0.0.1:0");
        let node = node_with(NodeInitOptions {
            disable_p2p: 0,
            listening_addresses: listen.as_ptr(),
            identity_ptr: owner,
            enable_node_acp: 1,
            ..local_options()
        });
        let peer = cstr(UNRELATED_PEER);

        for caller in [0, admitter] {
            assert_eq!(
                err(unsafe { defra_p2p_allow_peer(node, peer.as_ptr(), caller) }),
                "not authorized to perform operation. Permission: connect-p2p-peer"
            );
            assert_eq!(
                err(unsafe { defra_p2p_deny_peer(node, peer.as_ptr(), caller) }),
                "not authorized to perform operation. Permission: disconnect-p2p-peer"
            );
        }

        let relation = cstr("connect-p2p-peer");
        let actor = cstr(&ok(crate::identities::defra_identity_did(admitter)));
        ok(unsafe {
            defra_acp_nac_relationship_add(node, owner, relation.as_ptr(), actor.as_ptr())
        });

        ok(unsafe { defra_p2p_allow_peer(node, peer.as_ptr(), admitter) });
        ok(unsafe { defra_p2p_deny_peer(node, peer.as_ptr(), owner) });
        let refused = err(unsafe { defra_p2p_allow_peer(node, peer.as_ptr(), admitter) });
        assert!(
            refused.contains("the peer is revoked") && refused.contains("lifting a revocation"),
            "{refused}"
        );
        assert_eq!(
            err(unsafe { defra_p2p_deny_peer(node, peer.as_ptr(), admitter) }),
            "not authorized to perform operation. Permission: disconnect-p2p-peer"
        );
        ok(unsafe { defra_p2p_allow_peer(node, peer.as_ptr(), owner) });

        close(node);
        for id in [owner, admitter] {
            crate::identities::defra_identity_free(id);
        }
    }

    fn identity() -> usize {
        let result = unsafe { crate::identities::defra_identity_new(std::ptr::null()) };
        assert_eq!(result.status, 0);
        result.identity_ptr
    }

    #[test]
    fn the_shareable_address_is_a_string_or_null() {
        let node = p2p_node();
        let address = ok_json(defra_mobile_shareable_address(node, 0));
        assert!(address.is_string() || address.is_null(), "{address}");
        close(node);
    }

    #[test]
    fn the_sync_status_reports_the_push_backlog() {
        let node = p2p_node();
        let status = ok_json(defra_mobile_sync_status(node, 0));
        assert!(status.get("push_backlog").is_some(), "{status}");
        close(node);
    }

    #[test]
    fn peer_details_answer_for_a_peer_and_refuse_a_bad_id() {
        let node = p2p_node();
        let peer = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6";
        let peer_id = cstr(peer);
        let details = ok_json(unsafe { defra_mobile_peer_details(node, peer_id.as_ptr(), 0) });
        assert_eq!(details["peer_id"], peer, "{details}");
        assert_eq!(details["connected"], false, "{details}");
        assert!(details.get("heads_pushed").is_some(), "{details}");

        let invalid = cstr("/ip4/127.0.0.1");
        err(unsafe { defra_mobile_peer_details(node, invalid.as_ptr(), 0) });
        close(node);
    }

    #[test]
    fn a_network_change_is_accepted_with_p2p() {
        let node = p2p_node();
        ok(defra_mobile_notify_network_change(node, 0));
        close(node);
    }

    /// Go's FFI node keeps its peer key in its store: a node reopened on the
    /// same store answers to the same peer id.
    #[test]
    fn a_persistent_node_keeps_its_peer_id_across_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = cstr(&directory.path().to_string_lossy());
        let listen = cstr("127.0.0.1:0");
        let options = || NodeInitOptions {
            disable_p2p: 0,
            listening_addresses: listen.as_ptr(),
            db_path: path.as_ptr(),
            ..local_options()
        };
        let peer_id = |node: usize| address(node).split('@').next().unwrap().to_string();

        let node = node_with(options());
        let first = peer_id(node);
        close(node);

        let node = node_with(options());
        assert_eq!(peer_id(node), first);
        close(node);
    }

    trait EventuallyCallback: Fn() -> Value {}

    impl<CallbackImplementation> EventuallyCallback for CallbackImplementation where
        CallbackImplementation: Fn() -> Value + ?Sized
    {
    }
}
