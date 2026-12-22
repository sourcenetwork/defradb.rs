use std::fs;

use super::{edit_in_place, set_values};

#[test]
fn a_value_is_replaced_keeping_comments_and_layout() {
    let before = "# my node\ndevelopment: true\n\nkeyring:\n    # where keys live\n    backend: system   # was the keychain\n    namespace: defradb\napi:\n  address: 127.0.0.1:9181\n";
    let after = edit_in_place(before, "keyring", "backend", "file").expect("edited");

    assert_eq!(
        after,
        "# my node\ndevelopment: true\n\nkeyring:\n    # where keys live\n    backend: file   # was the keychain\n    namespace: defradb\napi:\n  address: 127.0.0.1:9181\n"
    );
}

#[test]
fn a_missing_key_is_added_at_the_section_indent() {
    let after = edit_in_place(
        "keyring:\n    namespace: defradb\napi: {}\n",
        "keyring",
        "backend",
        "file",
    )
    .expect("edited");

    assert_eq!(
        after,
        "keyring:\n    backend: file\n    namespace: defradb\napi: {}\n"
    );
}

#[test]
fn a_missing_section_is_appended() {
    let after = edit_in_place(
        "# comment\ndevelopment: false\n",
        "keyring",
        "backend",
        "system",
    )
    .expect("edited");

    assert_eq!(
        after,
        "# comment\ndevelopment: false\nkeyring:\n  backend: system\n"
    );
}

#[test]
fn a_key_of_the_same_name_in_another_section_is_left_alone() {
    let before = "other:\n  backend: x\nkeyring:\n  backend: system\n";
    let after = edit_in_place(before, "keyring", "backend", "file").expect("edited");

    assert_eq!(after, "other:\n  backend: x\nkeyring:\n  backend: file\n");
}

#[test]
fn a_section_go_capitalised_is_matched() {
    let after = edit_in_place(
        "Keyring:\n  Backend: system\n",
        "keyring",
        "backend",
        "file",
    )
    .expect("edited");

    assert_eq!(after, "Keyring:\n  backend: file\n");
}

#[test]
fn a_flow_mapping_is_not_edited_by_line() {
    assert_eq!(
        edit_in_place("keyring: {backend: system}\n", "keyring", "backend", "file"),
        None
    );
}

#[test]
fn a_flow_mapping_is_still_set_by_rewriting_the_file() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(&path, "keyring: {backend: system, namespace: defradb}\n").unwrap();
    set_values(&path, "keyring", &[("backend", "file")]).expect("set");

    let written: serde_json::Value =
        serde_saphyr::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["keyring"]["backend"], "file");
    assert_eq!(written["keyring"]["namespace"], "defradb");
}

#[cfg(unix)]
#[test]
fn a_symlinked_config_stays_linked_to_the_file_it_manages() {
    let dir = tempfile::tempdir().expect("temp dir");
    let managed = dir.path().join("managed.yaml");
    fs::write(&managed, "keyring:\n  backend: system\n").unwrap();
    let path = dir.path().join("config.yaml");
    std::os::unix::fs::symlink(&managed, &path).unwrap();
    set_values(&path, "keyring", &[("backend", "file")]).expect("set");

    assert!(fs::symlink_metadata(&path)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_to_string(&managed).unwrap(),
        "keyring:\n  backend: file\n"
    );
}

#[test]
fn the_file_on_disk_keeps_its_comments() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(&path, "# mine\nkeyring:\n  backend: system # here\n").unwrap();
    set_values(&path, "keyring", &[("backend", "file")]).expect("set");

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# mine\nkeyring:\n  backend: file # here\n"
    );
}

#[test]
fn a_capitalised_flow_section_is_updated_not_joined_by_a_lowercase_one() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(&path, "Keyring: {Backend: system, namespace: custom}\n").unwrap();
    set_values(&path, "keyring", &[("backend", "file")]).expect("set");

    let written: serde_json::Value =
        serde_saphyr::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let root = written.as_object().expect("a mapping");
    assert_eq!(root.len(), 1, "{written:?}");
    assert_eq!(written["Keyring"]["Backend"], "file");
    assert_eq!(written["Keyring"]["namespace"], "custom");
    assert_eq!(written["Keyring"].as_object().unwrap().len(), 2);
}

#[test]
fn every_value_is_set_in_one_write_keeping_comments() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(
        &path,
        "# mine\nkeyring:\n  backend: system # here\n  path: keys\n",
    )
    .unwrap();
    set_values(
        &path,
        "keyring",
        &[
            ("backend", "file"),
            ("path", "/srv/defra keys"),
            ("namespace", "team"),
        ],
    )
    .expect("set");

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# mine\nkeyring:\n  namespace: team\n  backend: file # here\n  path: /srv/defra keys\n"
    );
}

#[test]
fn a_value_yaml_would_misread_is_quoted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(&path, "keyring:\n  backend: file\n").unwrap();
    for value in ["keys #1", "a: b", "true", "123", r"C:\keys"] {
        set_values(&path, "keyring", &[("path", value)]).expect("set");
        let read: serde_json::Value =
            serde_saphyr::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read["keyring"]["path"].as_str(), Some(value), "{value}");
        assert_eq!(read["keyring"]["backend"].as_str(), Some("file"));
    }
}

#[test]
fn rewrite_preserves_key_order_and_yaml12_string_scalars() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(
        &path,
        "datastore:\n  path: 1_234\nkeyring: {backend: system, namespace: 007}\napi:\n  address: 127.0.0.1:9181\n",
    )
    .unwrap();
    set_values(&path, "keyring", &[("backend", "file")]).expect("set");

    let text = fs::read_to_string(&path).unwrap();
    let ds_pos = text.find("datastore:").expect("datastore present");
    let kr_pos = text.find("keyring:").expect("keyring present");
    let api_pos = text.find("api:").expect("api present");
    assert!(
        ds_pos < kr_pos && kr_pos < api_pos,
        "order changed:\n{text}"
    );

    let parsed = crate::config::yaml_value::parse_yaml_value(&text).unwrap();
    assert_eq!(
        parsed
            .get("datastore")
            .and_then(|s| s.get("path"))
            .and_then(|v| v.as_str()),
        Some("1_234")
    );
    assert_eq!(
        parsed
            .get("keyring")
            .and_then(|s| s.get("namespace"))
            .and_then(|v| v.as_str()),
        Some("007")
    );
    assert_eq!(
        parsed
            .get("keyring")
            .and_then(|s| s.get("backend"))
            .and_then(|v| v.as_str()),
        Some("file")
    );
}

#[test]
fn long_scalar_value_preserves_comments_in_place() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    let long_path = "/Users/example/Library/Application Support/defradb/nested/directory/structure/for/keyring/keys";
    assert!(long_path.len() > 80);
    fs::write(
        &path,
        "# user comment kept\nkeyring:\n  backend: file\n  path: keys\n",
    )
    .unwrap();
    set_values(&path, "keyring", &[("path", long_path)]).expect("set");

    let text = fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("# user comment kept"),
        "long value triggered rewrite and dropped comments:\n{text}"
    );
    let parsed = crate::config::yaml_value::parse_yaml_value(&text).unwrap();
    assert_eq!(
        parsed
            .get("keyring")
            .and_then(|s| s.get("path"))
            .and_then(|v| v.as_str()),
        Some(long_path)
    );
}
