//! Exporting some collections, importing a backup, and who may do either.

use std::ptr;

use super::{defra_backup_export, defra_backup_import};
use crate::identities::{defra_identity_free, defra_identity_new};
use crate::test_support::{
    add_collection, backup_collections, close, cstr, development_node, development_options, err,
    node, node_with, ok, ok_json, query, query_as,
};
use crate::types::NodeInitOptions;

/// A file in a fresh temporary directory holding `content`.
fn file_with(content: &str) -> (tempfile::TempDir, std::ffi::CString) {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.json");
    std::fs::write(&file, content).unwrap();
    let path = cstr(&file.to_string_lossy());
    (directory, path)
}

#[test]
fn an_export_of_named_collections_holds_only_those() {
    let node = development_node();
    add_collection(
        node,
        "type User { name: String } type Address { city: String }",
    );
    query(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    query(
        node,
        r#"mutation { add_Address(input: {city: "NYC"}) { _docID } }"#,
    );

    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.car");
    let path = cstr(&file.to_string_lossy());
    let collections = cstr("Address");
    ok(unsafe {
        defra_backup_export(
            node,
            path.as_ptr(),
            collections.as_ptr(),
            ptr::null(),
            0,
            ptr::null(),
            0,
        )
    });

    assert_eq!(backup_collections(&file), [("Address".to_string(), 1)]);
    assert!(
        !directory.path().join("backup.car.temp").exists(),
        "the temporary file is renamed"
    );
    close(node);
}

/// A backup exported from one node imports into another, and its documents
/// read back there.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_export_imports_into_another_node() {
    let source = development_node();
    add_collection(source, "type User { name: String }");
    query(
        source,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.car");
    let path = cstr(&file.to_string_lossy());
    ok(unsafe {
        defra_backup_export(
            source,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            0,
        )
    });
    let exported = query(source, "{ User { _docID name } }")["data"]["User"].clone();
    close(source);

    let target = development_node();
    ok(unsafe { defra_backup_import(target, path.as_ptr(), 0) });
    assert_eq!(
        query(target, "{ User { _docID name } }")["data"]["User"],
        exported
    );
    close(target);
}

#[test]
fn an_import_refuses_a_missing_file() {
    let node = development_node();
    let path = cstr("/nonexistent/path/file.car");
    let error = err(unsafe { defra_backup_import(node, path.as_ptr(), 0) });
    assert!(error.contains("failed to open file"), "{error}");
    close(node);
}

/// A JSON backup is not a block backup: it is refused, and nothing of it is
/// written.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.not_a_backup")]
fn an_import_refuses_a_json_backup() {
    let node = development_node();
    add_collection(node, "type User { name: String }");
    let (_directory, path) = file_with(r#"{"User": [{"_docID": "bae-1", "name": "x"}]}"#);
    assert_eq!(
        err(unsafe { defra_backup_import(node, path.as_ptr(), 0) }),
        "the file is not a DefraDB backup"
    );
    assert_eq!(
        query(node, "{ User { name } }")["data"]["User"],
        serde_json::json!([])
    );
    close(node);
}

#[test]
fn backup_refuses_a_transaction_handle() {
    let node = node();
    let txn = crate::txn::defra_transaction_create(node, 0);
    assert_eq!(txn.status, 0);
    let (_directory, path) = file_with("{}");
    err(unsafe { defra_backup_import(txn.txn_ptr, path.as_ptr(), 0) });
    err(unsafe {
        defra_backup_export(
            txn.txn_ptr,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            0,
        )
    });
    crate::txn::defra_transaction_discard(txn.txn_ptr);
    close(node);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn node_access_control_refuses_an_export_or_import_to_a_stranger() {
    let identity = || {
        let result = unsafe { defra_identity_new(ptr::null()) };
        assert_eq!(result.status, 0);
        result.identity_ptr
    };
    let (owner, stranger) = (identity(), identity());
    let node = node_with(NodeInitOptions {
        identity_ptr: owner,
        enable_node_acp: 1,
        ..development_options()
    });
    let sdl = cstr("type User { name: String }");
    ok_json(unsafe { crate::collection::defra_collection_add(node, sdl.as_ptr(), owner) });
    query_as(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
        owner,
    );
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.car");
    let path = cstr(&file.to_string_lossy());

    let export_as = |caller| unsafe {
        defra_backup_export(
            node,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            caller,
        )
    };
    assert_eq!(
        err(export_as(stranger)),
        "not authorized to perform operation. Permission: backup-export"
    );
    assert!(!file.exists(), "a refused export writes no file");

    ok(export_as(owner));
    assert_eq!(backup_collections(&file), [("User".to_string(), 1)]);

    let import_as = |caller| unsafe { defra_backup_import(node, path.as_ptr(), caller) };
    assert_eq!(
        err(import_as(stranger)),
        "not authorized to perform operation. Permission: backup-import"
    );
    ok(import_as(owner));

    close(node);
    defra_identity_free(owner);
    defra_identity_free(stranger);
}

/// A caller without `backup-import` is refused before its file is opened: a
/// path that does not exist is not told to one, so whether a file is there
/// is no more read than its contents.
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_stranger_is_refused_before_a_missing_file_is_opened() {
    let identity = || {
        let result = unsafe { defra_identity_new(ptr::null()) };
        assert_eq!(result.status, 0);
        result.identity_ptr
    };
    let (owner, stranger) = (identity(), identity());
    let node = node_with(NodeInitOptions {
        identity_ptr: owner,
        enable_node_acp: 1,
        ..development_options()
    });
    let missing = cstr("/nonexistent/backup.car");
    assert_eq!(
        err(unsafe { defra_backup_import(node, missing.as_ptr(), stranger) }),
        "not authorized to perform operation. Permission: backup-import"
    );
    close(node);
    defra_identity_free(owner);
    defra_identity_free(stranger);
}

/// An empty format is a block backup, as is `car` in any case; any other is
/// refused before a file is written, as HTTP refuses it.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_export_reads_an_empty_format_as_car_and_refuses_json() {
    let node = development_node();
    add_collection(node, "type User { name: String }");
    let directory = tempfile::tempdir().unwrap();
    let export_as = |name: &str, format: &str| {
        let file = directory.path().join(name);
        let path = cstr(&file.to_string_lossy());
        let format = cstr(format);
        let result = unsafe {
            defra_backup_export(
                node,
                path.as_ptr(),
                ptr::null(),
                format.as_ptr(),
                0,
                ptr::null(),
                0,
            )
        };
        (file, result)
    };
    for (name, format) in [("empty.car", ""), ("car.car", "car"), ("upper.car", "CAR")] {
        let (file, result) = export_as(name, format);
        ok(result);
        assert!(file.exists(), "{format:?}");
    }
    let (file, result) = export_as("json.json", "json");
    assert_eq!(err(result), "unsupported export format: json");
    assert!(!file.exists());
    close(node);
}

/// A node with its store on disk backs it up into the backup directory its
/// `backup_dir` option names, lists and purges those backups; a node with no
/// backup directory, and one with its store in memory, refuse.
#[test]
#[mantra_macros::req_test("defra.backup.store.create")]
#[mantra_macros::req_test("defra.backup.store.memory")]
fn a_node_backs_its_store_up_into_its_backup_directory() {
    use super::{defra_store_backup_create, defra_store_backup_list, defra_store_backup_purge};

    let root = tempfile::tempdir().unwrap();
    let data = cstr(&root.path().join("data").to_string_lossy());
    let backups = cstr(&root.path().join("backups").to_string_lossy());
    let node = node_with(NodeInitOptions {
        db_path: data.as_ptr(),
        backup_dir: backups.as_ptr(),
        ..development_options()
    });
    add_collection(node, "type User { name: String }");
    query(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    assert_eq!(
        ok_json(defra_store_backup_create(node, 0))["id"],
        serde_json::json!(1)
    );
    assert_eq!(
        ok_json(defra_store_backup_create(node, 0))["id"],
        serde_json::json!(2)
    );
    ok(defra_store_backup_purge(node, 1, 0));
    let listed = ok_json(defra_store_backup_list(node, 0));
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed[0]["id"], serde_json::json!(2));
    close(node);

    let undirected = node_with(NodeInitOptions {
        db_path: data.as_ptr(),
        ..development_options()
    });
    assert_eq!(
        err(defra_store_backup_create(undirected, 0)),
        "store backups need a backup directory, and this node was started without one"
    );
    close(undirected);

    let memory = node_with(NodeInitOptions {
        backup_dir: backups.as_ptr(),
        ..development_options()
    });
    assert_eq!(
        err(defra_store_backup_list(memory, 0)),
        "store backups need a store on disk, and this node keeps its store in memory"
    );
    close(memory);
}
