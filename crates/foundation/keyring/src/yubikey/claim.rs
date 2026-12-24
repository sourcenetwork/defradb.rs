//! Claim-file discovery and admission for a single PIV device.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use crate::Result;

/// A caller's temporary-directory settings must never split the device lock.
pub(super) fn lock_path(serial: u32) -> Result<PathBuf> {
    #[cfg(unix)]
    let root = PathBuf::from("/tmp");
    #[cfg(windows)]
    let root = dirs_sys::known_folder(windows_sys::Win32::UI::Shell::FOLDERID_ProgramData)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            crate::Error::YubiKey("cannot locate the machine ProgramData folder".into())
        })?;
    Ok(root.join(format!("defradb-yubikey-{serial}.lock")))
}

/// Never change an existing file's permissions. A root-provisioned file
/// allows cooperating service accounts to take the same read-only lock.
#[cfg(unix)]
pub(super) fn open_claim(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    use rustix::fs::OFlags;

    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let file = match File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(flags)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            File::options().read(true).custom_flags(flags).open(path)?
        }
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || (meta.uid() != 0 && meta.uid() != rustix::process::geteuid().as_raw())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsafe YubiKey claim file",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
pub(super) fn open_claim(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };

    // Permit concurrent opens for locking but deny deletion while held.
    let mut options = File::options();
    options
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    let file = match options.clone().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => options.open(path)?,
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsafe YubiKey claim file",
        ));
    }
    Ok(file)
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;

    #[test]
    fn existing_claim_permissions_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claim");
        let file = open_claim(&path).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        drop(file);
        fs::set_permissions(&path, Permissions::from_mode(0o400)).unwrap();
        let claim = open_claim(&path).unwrap();
        claim.try_lock().unwrap();
        assert_eq!(
            claim.metadata().unwrap().permissions().mode() & 0o777,
            0o400
        );
    }

    #[test]
    fn a_redirected_claim_never_changes_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("private");
        fs::write(&target, b"private").unwrap();
        fs::set_permissions(&target, Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("symlink");
        symlink(&target, &link).unwrap();
        assert!(open_claim(&link).is_err());
        let hard = dir.path().join("hardlink");
        fs::hard_link(&target, &hard).unwrap();
        assert!(open_claim(&hard).is_err());
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(target).unwrap(), b"private");
    }

    #[test]
    fn a_claim_refuses_a_directory_or_fifo_without_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        assert!(open_claim(dir.path()).is_err());
        let fifo = dir.path().join("fifo");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        assert!(open_claim(&fifo).is_err());
    }
}
