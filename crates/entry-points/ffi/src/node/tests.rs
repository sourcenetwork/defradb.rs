use std::ffi::CStr;

use super::*;
use crate::test_support::{add_collection, close, cstr, local_options, node_with, ok_json, query};
use crate::types::defra_new_node_result_free;

fn refused(options: NodeInitOptions) -> String {
    let result = unsafe { defra_new_node_or_error(options) };
    result.expect_err("the node must not start")
}

/// `defra_node_new`'s error, or its handle.
unsafe fn defra_new_node_or_error(options: NodeInitOptions) -> Result<usize, String> {
    let mut result = defra_node_new(options);
    if result.status == 0 {
        return Ok(result.node_ptr);
    }
    let error = CStr::from_ptr(result.error).to_string_lossy().into_owned();
    defra_new_node_result_free(&mut result);
    Err(error)
}

#[test]
fn options_report_what_the_node_runs_with_and_redact_secrets() {
    let key = [7u8; 32];
    let node = node_with(NodeInitOptions {
        disable_signing: 0,
        searchable_encryption_key: key.as_ptr(),
        searchable_encryption_key_len: key.len() as i32,
        max_transaction_retries: 9,
        ..local_options()
    });
    let options = ok_json(defra_node_options(node));
    assert_eq!(options["DisableP2P"], true);
    assert_eq!(options["DB"]["EnableSigning"], true);
    assert_eq!(options["DB"]["MaxTxnRetries"], 9);
    assert_eq!(options["DB"]["SearchableEncryptionKey"], "<redacted>");
    assert_eq!(options["Store"]["BadgerInMemory"], true);
    close(node);
}

/// Options the caller leaves unset report the value the node resolved them
/// to, never null.
#[test]
fn unset_options_report_the_defaults_the_node_runs_with() {
    let node = node_with(local_options());
    let options = ok_json(defra_node_options(node));
    assert_eq!(
        options["DB"]["MaxTxnRetries"],
        db::DEFAULT_MAX_TXN_RETRIES,
        "{options}"
    );
    assert_eq!(
        options["Store"]["BadgerFileSize"],
        storage::RegolithStoreOptions::default()
            .engine
            .get_target_file_size(),
        "{options}"
    );
    close(node);
}

#[test]
fn an_option_not_supported_yet_fails_the_node_instead_of_being_ignored() {
    let address = cstr("127.0.0.1:9181");
    let error = refused(NodeInitOptions {
        http_address: address.as_ptr(),
        ..local_options()
    });
    assert!(
        error.contains("not supported yet") && error.contains("HTTP"),
        "{error}"
    );

    let error = refused(NodeInitOptions {
        lens_pool_size: 4,
        ..local_options()
    });
    assert!(error.contains("lens_pool_size"), "{error}");
}

#[cfg(feature = "p2p")]
#[test]
fn a_negative_block_sync_timeout_fails_the_node() {
    let error = refused(NodeInitOptions {
        disable_p2p: 0,
        p2p_block_sync_timeout_ms: -1,
        ..local_options()
    });
    assert!(error.contains("p2p_block_sync_timeout_ms"), "{error}");
}

/// The report shows the block sync timeout the caller set, not a fixed
/// value, and its `P2P` section names pinc's settings with the keys
/// `defradb start`'s `/node/options` uses, each address redacted. Go's
/// libp2p keys (`ListenAddresses`, `EnablePubSub`, `EnableRelay`) are gone.
#[cfg(feature = "p2p")]
#[test]
#[mantra_macros::req_test("defra.cli.pinc.node_options")]
fn options_report_pinc_settings_in_the_shape_the_cli_reports() {
    let listen = cstr("127.0.0.1:0");
    let public = cstr("203.0.113.7:9171");
    let allowed = cstr(PEER_ID);
    let node = node_with(NodeInitOptions {
        disable_p2p: 0,
        listening_addresses: listen.as_ptr(),
        pinc_public_addrs: public.as_ptr(),
        pinc_allowed_peers: allowed.as_ptr(),
        p2p_block_sync_timeout_ms: 5_000,
        enable_relay: 1,
        ..local_options()
    });
    let options = ok_json(defra_node_options(node));
    assert_eq!(
        options["DB"]["P2PBlockSyncTimeout"], 5_000_000_000u64,
        "{options}"
    );
    assert_eq!(
        options["P2P"],
        serde_json::json!({
            "BindAddress": "<redacted>",
            "PublicAddresses": ["<redacted>"],
            "BootstrapPeers": [],
            "Hubs": [],
            "AllowedPeers": ["<redacted>"],
            "EnableClearBackoffOnRetry": false,
            "PrivateKey": null,
        }),
    );
    close(node);
}

#[cfg(feature = "p2p")]
const PEER_ID: &str = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6";

#[test]
fn invalid_options_fail_the_node() {
    let intervals = cstr("5,-1");
    let error = refused(NodeInitOptions {
        replicator_retry_intervals: intervals.as_ptr(),
        ..local_options()
    });
    assert!(error.contains("negative"), "{error}");

    let store_type = cstr("cassandra");
    let path = cstr("unused");
    let error = refused(NodeInitOptions {
        store_type: store_type.as_ptr(),
        db_path: path.as_ptr(),
        ..local_options()
    });
    assert!(error.contains("unknown store type"), "{error}");

    let error = refused(NodeInitOptions {
        enable_node_acp: 1,
        ..local_options()
    });
    assert!(
        error.contains("can not start nac without identity"),
        "{error}"
    );
}

#[test]
fn a_persistent_node_keeps_its_data_across_a_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = cstr(&directory.path().to_string_lossy());
    // Go's store name means regolith.
    let store_type = cstr("badger");
    let options = || NodeInitOptions {
        db_path: path.as_ptr(),
        store_type: store_type.as_ptr(),
        ..local_options()
    };

    let node = node_with(options());
    add_collection(node, "type User { name: String }");
    query(
        node,
        r#"mutation { add_User(input: {name: "kept"}) { _docID } }"#,
    );
    close(node);

    let node = node_with(options());
    assert_eq!(
        query(node, "{ User { name } }")["data"]["User"][0]["name"],
        "kept"
    );
    close(node);
}

#[test]
fn an_encrypted_store_reopens_only_with_its_key() {
    let directory = tempfile::tempdir().unwrap();
    let path = cstr(&directory.path().to_string_lossy());
    let key = [3u8; 32];
    let options = |key: &[u8]| NodeInitOptions {
        db_path: path.as_ptr(),
        store_encryption_key: key.as_ptr(),
        store_encryption_key_len: key.len() as i32,
        ..local_options()
    };

    let node = node_with(options(&key));
    add_collection(node, "type User { name: String }");
    close(node);

    let node = node_with(options(&key));
    close(node);

    let other = [9u8; 32];
    refused(options(&other));

    let short = [1u8; 16];
    let error = refused(options(&short));
    assert!(error.contains("32 bytes"), "{error}");
}

/// A node a C host gave a limit of one second stops a write whose embedding
/// provider never answers, and reads and writes after it as before.
#[test]
#[mantra_macros::req_test("defra.node.query_timeout.ffi")]
fn a_write_past_the_hosts_query_timeout_is_stopped() {
    // Nothing accepts, so a connection opens and no answer ever comes.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/api", silent.local_addr().unwrap());
    let node = node_with(NodeInitOptions {
        query_timeout_secs: 1,
        ..local_options()
    });
    add_collection(
        node,
        &format!(
            r#"type Book {{
                text: String
                text_v: [Float32!] @embedding(fields: ["text"], provider: "ollama", model: "m", url: "{url}")
            }}
            type Note {{ text: String }}"#
        ),
    );

    let start = std::time::Instant::now();
    let stopped = query(
        node,
        r#"mutation { add_Book(input: {text: "War and Peace"}) { _docID } }"#,
    );
    assert_eq!(
        stopped["errors"][0]["message"],
        "query execution timed out after 1 second; raise or turn off the node's query timeout: \
         api.query_timeout in its config, with_query_timeout on its NodeBuilder, or \
         query_timeout_secs in its C options",
        "{stopped}"
    );
    let waited = start.elapsed();
    assert!(waited < std::time::Duration::from_secs(10), "{waited:?}");

    let books = query(node, "query { Book { text } }");
    assert_eq!(books["data"]["Book"], serde_json::json!([]), "{books}");
    let note = query(
        node,
        r#"mutation { add_Note(input: {text: "a"}) { text } }"#,
    );
    assert_eq!(note["data"]["add_Note"][0]["text"], "a", "{note}");
    // The close waits for the call the stopped write left behind.
    drop(silent);
    close(node);
}

#[test]
fn query_timeout_secs_sets_the_query_timeout() {
    let timeout = |secs| {
        let options = NodeInitOptions {
            query_timeout_secs: secs,
            ..NodeInitOptions::default()
        };
        unsafe { options::read(&options) }
            .map(|setup| setup.config.query_timeout)
            .unwrap()
    };
    assert_eq!(timeout(0), None);
    assert_eq!(timeout(5), Some(std::time::Duration::from_secs(5)));
    assert_eq!(timeout(-1), Some(std::time::Duration::ZERO));
}
