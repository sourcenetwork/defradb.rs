//! Print dump and the node access control purge, called as a C caller calls
//! them.

use std::ptr;

use crate::acp::{defra_acp_nac_purge, defra_acp_nac_status};
use crate::dump::defra_print_dump;
use crate::identities::{defra_identity_free, defra_identity_new};
use crate::node::defra_node_options;
use crate::test_support::{
    add_collection, close, cstr, development_node, development_options, err, local_options, node,
    node_with, ok, ok_json,
};
use crate::types::NodeInitOptions;

fn new_identity() -> usize {
    let result = unsafe { defra_identity_new(ptr::null()) };
    assert_eq!(result.status, 0);
    result.identity_ptr
}

#[test]
#[mantra_macros::req_test("defra.node_options.development.dump")]
fn print_dump_logs_the_stores_keys() {
    let node = development_node();
    add_collection(node, "type DumpUser { name: String }");
    ok(defra_print_dump(node, 0));
    close(node);
}

#[test]
#[mantra_macros::req_test("defra.node_options.development.dump")]
fn a_node_out_of_development_mode_refuses_the_dump() {
    let node = node();
    add_collection(node, "type DumpUser { name: String }");
    assert_eq!(
        err(defra_print_dump(node, 0)),
        "dump is only available in development mode"
    );
    close(node);
}

#[test]
#[mantra_macros::req_test("defra.node_options.development.nac_purge")]
fn purging_node_access_control_resets_it() {
    let result = unsafe { defra_identity_new(ptr::null()) };
    assert_eq!(result.status, 0);
    let owner = result.identity_ptr;
    let node = node_with(NodeInitOptions {
        identity_ptr: owner,
        enable_node_acp: 1,
        ..development_options()
    });
    assert_eq!(
        ok_json(defra_acp_nac_status(node, owner))["status"],
        "enabled"
    );

    let error = err(defra_acp_nac_purge(node, 0));
    assert!(error.contains("requires an identity"), "{error}");

    ok(defra_acp_nac_purge(node, owner));
    assert_eq!(
        ok_json(defra_acp_nac_status(node, owner))["status"],
        "not configured"
    );
    close(node);
    defra_identity_free(owner);
}

#[test]
#[mantra_macros::req_test("defra.node_options.development.nac_purge")]
fn a_node_out_of_development_mode_keeps_its_node_access_control() {
    let owner = new_identity();
    let node = node_with(NodeInitOptions {
        identity_ptr: owner,
        enable_node_acp: 1,
        ..local_options()
    });

    let refused = err(defra_acp_nac_purge(node, owner));
    assert!(
        refused.contains("NAC purge is only allowed in dev mode"),
        "{refused}"
    );
    assert_eq!(
        ok_json(defra_acp_nac_status(node, owner))["status"],
        "enabled"
    );
    close(node);
    defra_identity_free(owner);
}

#[test]
#[mantra_macros::req_test("defra.node_options.nac_owner")]
fn a_node_acp_owner_owns_node_access_control_without_its_key_on_the_node() {
    let (owner, stranger) = (new_identity(), new_identity());
    let did = crate::state::IDENTITIES
        .get(owner)
        .expect("the owner's identity")
        .did
        .clone();
    let did = cstr(&did);
    let node = node_with(NodeInitOptions {
        node_acp_owner: did.as_ptr(),
        ..local_options()
    });
    assert_eq!(
        ok_json(defra_acp_nac_status(node, owner))["status"],
        "enabled"
    );
    let refused = err(defra_acp_nac_status(node, stranger));
    assert!(refused.contains("not authorized"), "{refused}");
    let options = ok_json(defra_node_options(node));
    assert_eq!(options["NodeACP"]["IsEnabled"], true, "{options}");
    close(node);
    defra_identity_free(owner);
    defra_identity_free(stranger);
}

#[test]
#[mantra_macros::req_test("defra.node_options.development")]
fn development_mode_is_off_unless_the_caller_turns_it_on() {
    let node = node_with(local_options());
    assert_eq!(
        ok_json(defra_node_options(node))["EnableDevelopment"],
        false
    );
    close(node);
    let node = node_with(NodeInitOptions {
        enable_development: 1,
        ..local_options()
    });
    assert_eq!(ok_json(defra_node_options(node))["EnableDevelopment"], true);
    close(node);
}
