//! `defradb-convert` run on a Go node's archived store, the fixtures of
//! [`super::convert`], by the test itself (`defra.backup.convert`). Each
//! conversion also requires every file of the store to be left as it was.

use integration_test::actions::{
    Actions, ConvertGoStore, GetCollections, ImportBackup, Parallel, Request, VerifyBackup,
};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use serde_json::json;

use super::convert::{expected_collections, fixture, go_documents, node, on, run, unordered};

/// The stamp `tools/go-convert/fixtures.sh` converts with, so a conversion of
/// the same store with it is the fixture's `store.car`.
const CREATED: u64 = 1_700_000_000_000;

/// Past Badger's ten-day data key rotation period, twice over.
const OLD: &str = "480h";
const FRESH: &str = "0s";

/// The encrypted fixture's store converted as a user converts it, with
/// `--include-keys`, into the backup `file`.
fn encrypted(file: &str) -> ConvertGoStore {
    let secret =
        std::fs::read_to_string(fixture("encrypted", "secret")).expect("read the fixture's secret");
    ConvertGoStore {
        archive: fixture("encrypted", "node.tar.zst"),
        secret: secret.trim().to_owned(),
        include_keys: true,
        created: Some(CREATED),
        file: file.into(),
        ..Default::default()
    }
}

/// The CID of the encrypted fixture's `store.car`.
fn committed_cid() -> String {
    let committed = std::fs::read(fixture("encrypted", "store.car")).expect("read store.car");
    defra_core::block::generate_cid_from_bytes(&committed)
        .expect("hash store.car")
        .to_string()
}

/// The encrypted fixture's store, its data key made `age` old and required to be
/// past the rotation period on disk, or below it, as `past_rotation` says,
/// converts to the fixture's backup, which verifies, imports, and answers every
/// query as the Go node did.
fn converts_and_restores(age: &str, past_rotation: bool) {
    let mut actions: Vec<Actions> = vec![
        ConvertGoStore {
            data_key_age: Some(age.into()),
            data_key_past_rotation: past_rotation,
            expected_data: json!({ "cid": committed_cid() }),
            ..encrypted("converted.car")
        }
        .into(),
        VerifyBackup {
            files: vec!["converted.car".into()],
            signatures: true,
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
        node("db0"),
        ImportBackup {
            file: "converted.car".into(),
            expected_data: json!({}),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            expected_data: expected_collections("encrypted"),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ];
    for (request, data, identity) in go_documents("encrypted") {
        actions.push(
            Request {
                request: request.into(),
                expected_data: unordered(data),
                common: Common {
                    identity_seed: identity,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
        );
    }
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.convert.go.data_key")]
fn a_store_with_an_old_data_key_converts_and_restores() {
    converts_and_restores(OLD, true);
}

#[test]
#[mantra_macros::req_test("defra.backup.convert.go.data_key")]
fn a_store_with_a_fresh_data_key_converts_and_restores() {
    converts_and_restores(FRESH, false);
}

/// Three conversions of one store with one stamp, its data key as archived, old
/// and fresh, are one file byte for byte.
#[test]
#[mantra_macros::req_test("defra.backup.convert.go.data_key")]
fn a_store_converts_to_the_same_bytes_whatever_the_age_of_its_data_key() {
    let convert = |file: &str, age: Option<&str>| ConvertGoStore {
        data_key_age: age.map(str::to_owned),
        data_key_past_rotation: age == Some(OLD),
        created: Some(1_800_000_000_000),
        ..encrypted(file)
    };
    run(vec![
        ConvertGoStore {
            common: Common {
                capture: captures([("cid", "/cid")]),
                ..Default::default()
            },
            ..convert("archived.car", None)
        }
        .into(),
        ConvertGoStore {
            expected_data: json!({ "cid": m::r("cid") }),
            ..convert("old.car", Some(OLD))
        }
        .into(),
        ConvertGoStore {
            expected_data: json!({ "cid": m::r("cid") }),
            ..convert("fresh.car", Some(FRESH))
        }
        .into(),
    ]);
}

/// Conversions run side by side, each into a backup of its own, are each the
/// fixture's backup: neither takes the other's file for one of its own.
#[test]
#[mantra_macros::req_test("defra.backup.convert")]
fn stores_convert_side_by_side() {
    let cid = committed_cid();
    let convert = |file: &str| {
        ConvertGoStore {
            expected_data: json!({ "cid": cid }),
            ..encrypted(file)
        }
        .into()
    };
    run(vec![Parallel {
        actions: vec![convert("first.car"), convert("second.car")],
        ..Default::default()
    }
    .into()]);
}

/// A backup path inside the node's root is refused, and the store is left as it
/// was.
#[test]
#[mantra_macros::req_test("defra.backup.convert.go.refusals")]
fn a_backup_path_inside_the_node_root_is_refused() {
    run(vec![ConvertGoStore {
        inside_root: true,
        expected_error: Some(
            "backup path <root>/store.car is inside the source store <root>, which conversion \
             never changes: choose a path outside it"
                .into(),
        ),
        whole_error: true,
        ..encrypted("store.car")
    }
    .into()]);
}

/// A backup path that reaches into the node's root through a symlinked
/// directory is refused the same.
#[test]
#[mantra_macros::req_test("defra.backup.convert.go.refusals")]
fn a_backup_path_through_a_symlink_into_the_node_root_is_refused() {
    run(vec![ConvertGoStore {
        through_symlink: true,
        expected_error: Some(
            "backup path <link>/store.car is inside the source store <root>, which conversion \
             never changes: choose a path outside it"
                .into(),
        ),
        whole_error: true,
        ..encrypted("store.car")
    }
    .into()]);
}

/// A keyring password that is not the node's opens nothing. The text after the
/// colon is the Go keyring's own.
#[test]
#[mantra_macros::req_test("defra.backup.convert.go.refusals")]
fn a_wrong_keyring_secret_is_refused() {
    run(vec![ConvertGoStore {
        secret: "not the node's password".into(),
        expected_error: Some(
            "read the at-rest encryption key (is DEFRA_KEYRING_SECRET the node's keyring \
             password?): "
                .into(),
        ),
        ..encrypted("refused.car")
    }
    .into()]);
}

#[test]
#[mantra_macros::req_test("defra.backup.convert.go.keys")]
fn an_encrypted_document_without_include_keys_is_refused() {
    run(vec![ConvertGoStore {
        include_keys: false,
        expected_error: Some(
            "the backup would hold plaintext encryption keys: convert with --include-keys to \
             allow it"
                .into(),
        ),
        whole_error: true,
        ..encrypted("refused.car")
    }
    .into()]);
}
