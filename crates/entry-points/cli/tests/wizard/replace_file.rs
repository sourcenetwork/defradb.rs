use std::fs;

use super::{replace, staging_path, Access};

#[test]
fn the_new_contents_replace_the_old() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(&path, "old: true\n").unwrap();
    replace(&path, "new: true\n", Access::AsBefore).expect("replace");

    assert_eq!(fs::read_to_string(&path).unwrap(), "new: true\n");
}

#[test]
fn a_failed_write_leaves_the_old_file_whole() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(&path, "keyring:\n  backend: system\n").unwrap();
    // A directory where the staging file goes, which cannot be removed: the
    // new file can never be created.
    fs::create_dir(staging_path(&path)).unwrap();
    fs::write(staging_path(&path).join("in the way"), "").unwrap();

    assert!(replace(&path, "keyring:\n  backend: file\n", Access::AsBefore).is_err());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "keyring:\n  backend: system\n"
    );
}

#[test]
fn no_staging_file_is_left_behind() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    replace(&path, "A=1\n", Access::OwnerOnly).expect("replace");

    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from(".env")]);
}

#[test]
fn a_stale_staging_file_does_not_stop_the_write() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    fs::write(staging_path(&path), "left over").unwrap();
    replace(&path, "A=1\n", Access::OwnerOnly).expect("replace");

    assert_eq!(fs::read_to_string(&path).unwrap(), "A=1\n");
    assert!(!staging_path(&path).exists());
}

#[cfg(unix)]
fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn a_replaced_file_keeps_its_permissions_when_asked_to() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("config.yaml");
    fs::write(&path, "old: true\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    replace(&path, "new: true\n", Access::AsBefore).expect("replace");

    assert_eq!(mode(&path), 0o640);
}

#[cfg(unix)]
#[test]
fn an_owner_only_file_is_owner_only_whatever_it_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".env");
    fs::write(&path, "A=0\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    replace(&path, "A=1\n", Access::OwnerOnly).expect("replace");

    assert_eq!(mode(&path), 0o600);
}

#[cfg(unix)]
#[test]
fn a_symlink_stays_and_the_file_it_points_at_is_replaced() {
    let dir = tempfile::tempdir().expect("temp dir");
    let shared = dir.path().join("shared");
    fs::create_dir(&shared).unwrap();
    let target = shared.join("config.yaml");
    fs::write(&target, "old: true\n").unwrap();
    let link = dir.path().join("config.yaml");
    std::os::unix::fs::symlink("shared/config.yaml", &link).unwrap();
    replace(&link, "new: true\n", Access::AsBefore).expect("replace");

    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), "new: true\n");
    assert!(!staging_path(&target).exists());
}

#[cfg(unix)]
#[test]
fn a_chain_of_symlinks_and_a_dangling_one_are_followed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let target = dir.path().join("secrets.env");
    let middle = dir.path().join("middle");
    let link = dir.path().join(".env");
    std::os::unix::fs::symlink(&target, &middle).unwrap();
    std::os::unix::fs::symlink("middle", &link).unwrap();
    replace(&link, "A=1\n", Access::OwnerOnly).expect("replace");

    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(fs::symlink_metadata(&middle)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), "A=1\n");
    assert_eq!(mode(&target), 0o600);
}

#[cfg(unix)]
#[test]
fn a_symlink_loop_is_an_error_not_a_hang() {
    let dir = tempfile::tempdir().expect("temp dir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::os::unix::fs::symlink(&b, &a).unwrap();
    std::os::unix::fs::symlink(&a, &b).unwrap();

    assert!(replace(&a, "A=1\n", Access::OwnerOnly).is_err());
}
