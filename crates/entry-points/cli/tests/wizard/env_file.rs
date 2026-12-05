use std::fs;

use super::set;

#[test]
fn a_missing_file_is_created_with_the_variable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    set(&path, "DEFRA_KEYRING_SECRET", "pw").expect("set");

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "DEFRA_KEYRING_SECRET=pw\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn an_existing_value_is_replaced_and_other_lines_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    fs::write(&path, "# comment\nDEFRA_KEYRING_SECRET=old\nOTHER=1").unwrap();
    set(&path, "DEFRA_KEYRING_SECRET", "new").expect("set");

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# comment\nDEFRA_KEYRING_SECRET=new\nOTHER=1\n"
    );
}

#[test]
fn a_new_variable_is_appended() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    fs::write(&path, "OTHER=1\n").unwrap();
    set(&path, "DEFRA_KEYRING_SECRET", "pw").expect("set");

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "OTHER=1\nDEFRA_KEYRING_SECRET=pw\n"
    );
}

#[test]
fn a_value_the_reader_would_cut_is_quoted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    set(&path, "DEFRA_KEYRING_SECRET", r#"a b #c "d" \e"#).expect("set");

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "DEFRA_KEYRING_SECRET=\"a b #c \\\"d\\\" \\\\e\"\n"
    );
}

#[test]
fn every_form_the_reader_accepts_is_replaced_and_duplicates_dropped() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    fs::write(
        &path,
        "export DEFRA_KEYRING_SECRET=one\nOTHER=1\n  DEFRA_KEYRING_SECRET = two\n# DEFRA_KEYRING_SECRET=kept\nDEFRA_KEYRING_SECRET_OLD=3\n",
    )
    .unwrap();
    set(&path, "DEFRA_KEYRING_SECRET", "new").expect("set");

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "DEFRA_KEYRING_SECRET=new\nOTHER=1\n# DEFRA_KEYRING_SECRET=kept\nDEFRA_KEYRING_SECRET_OLD=3\n"
    );
}

#[cfg(unix)]
#[test]
fn a_file_readable_by_others_is_replaced_by_one_only_its_owner_can_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    fs::write(&path, "OTHER=1\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    set(&path, "DEFRA_KEYRING_SECRET", "pw").expect("set");

    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "OTHER=1\nDEFRA_KEYRING_SECRET=pw\n"
    );
}
