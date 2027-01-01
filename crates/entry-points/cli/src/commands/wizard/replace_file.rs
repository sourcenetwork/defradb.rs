//! Replaces a file's contents all at once: a failed write leaves the old file
//! as it was, never empty or partial.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(in crate::commands) type WriteOutput<'writer> =
    dyn FnMut(&mut fs::File) -> io::Result<()> + 'writer;

/// Commands can generate the same output concurrently, so each attempt owns
/// a separate staging file. Keep the wizard's link and ownership policy.
pub(in crate::commands) fn replace_output(
    path: &Path,
    write: &mut WriteOutput<'_>,
) -> io::Result<()> {
    let path = target(path)?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut staged = match fs::metadata(&path) {
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular output file",
            ));
        }
        #[cfg(unix)]
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            use std::os::unix::fs::PermissionsExt;

            // Request the ordinary file mode at creation so the OS applies
            // the caller's umask. Never widen an existing schema's staging file.
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(dir)?
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => tempfile::NamedTempFile::new_in(dir)?,
    };
    write(staged.as_file_mut())?;
    staged.as_file().sync_all()?;
    keep_owner(&path, staged.path())?;
    keep_permissions(&path, staged.path())?;
    staged.persist(path).map_err(|failure| failure.error)?;
    Ok(())
}

/// Who may read the file once it is replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// Its owner only, from the moment the new contents exist: for secrets.
    OwnerOnly,
    /// Whoever could read the file it replaces; its owner only if it is new.
    AsBefore,
}

/// Symlinks followed before giving up, as the kernel does (`MAXSYMLINKS`).
const MAX_LINKS: usize = 40;

/// Writes `contents` to a new file beside `path`, syncs it, and renames it
/// over `path`. Readers see the old contents or the new, never part of them.
/// A symlink at `path` stays: the file it points at is the one replaced.
pub(super) fn replace(path: &Path, contents: &str, access: Access) -> io::Result<()> {
    let path = &target(path)?;
    let staging = staging_path(path);
    let replaced = write_new(&staging, contents, access)
        .and_then(|()| keep_owner(path, &staging))
        .and_then(|()| match access {
            Access::OwnerOnly => Ok(()),
            Access::AsBefore => keep_permissions(path, &staging),
        })
        .and_then(|()| fs::rename(&staging, path));
    if replaced.is_err() {
        let _ = fs::remove_file(&staging);
    }
    replaced
}

/// The file `path` names once every symlink on the way is followed. A link
/// whose target does not exist yet names that target, which is then created.
pub(super) fn target(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link = fs::read_link(&path)?;
                path = match path.parent() {
                    Some(dir) => dir.join(link),
                    None => link,
                };
            }
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{} goes through too many symlinks", path.display()),
    ))
}

/// A file beside `path`, so the rename stays on one filesystem.
pub(super) fn staging_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or(OsStr::new("file")));
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

/// Gives `staging` the owner and group `path` has, if `path` exists: a file
/// a service user owns stays theirs when root runs the wizard. Changing the
/// owner takes root; a user who cannot is refused, and the file is kept.
fn keep_owner(path: &Path, staging: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let before = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let staged = fs::metadata(staging)?;
        if (staged.uid(), staged.gid()) != (before.uid(), before.gid()) {
            std::os::unix::fs::chown(staging, Some(before.uid()), Some(before.gid())).map_err(
                |error| {
                    io::Error::new(
                        error.kind(),
                        format!(
                            "could not give the new {} the owner of the old one: {error}",
                            path.display()
                        ),
                    )
                },
            )?;
        }
    }
    #[cfg(not(unix))]
    let _ = (path, staging);
    Ok(())
}

/// Gives `staging` the permissions `path` has, if `path` exists.
fn keep_permissions(path: &Path, staging: &Path) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(metadata) => fs::set_permissions(staging, metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Creates `path`, owner-only on unix, and writes `contents` to disk. The
/// file must be new, so the mode is the one it is created with; a stale one
/// from an earlier run with this process ID is removed first. On Windows an
/// `OwnerOnly` file drops the permissions its directory would hand down
/// before anything is written to it.
fn write_new(path: &Path, contents: &str, access: Access) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_file(path)?;
            options.open(path)?
        }
        opened => opened?,
    };
    #[cfg(windows)]
    {
        if access == Access::OwnerOnly {
            keyring::restrict_file_to_owner(path).map_err(io::Error::other)?;
        }
    }
    #[cfg(not(windows))]
    let _ = access;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
#[path = "../../../tests/wizard/replace_file.rs"]
mod tests;
