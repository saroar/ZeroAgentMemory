//! Unix ownership and path checks for private project files.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use uuid::Uuid;

use super::{Stamp, StorageError, io, lock_error};

pub(super) type Owner = u32;

pub(super) fn create_directory(path: &Path) -> std::io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

pub(super) fn owner_of(path: &Path) -> Result<Owner, StorageError> {
    Ok(fs::symlink_metadata(path).map_err(io)?.uid())
}

pub(super) fn same_file(file: &File, path: &Path, owner: Owner) -> Result<bool, StorageError> {
    let held = file.metadata().map_err(io)?;
    let named = check_file(path, owner)?;
    Ok((held.dev(), held.ino()) == (named.dev(), named.ino()))
}

impl Stamp {
    pub(super) fn from_file(file: &File) -> Result<Self, StorageError> {
        Ok(Self::of(&file.metadata().map_err(io)?))
    }

    fn of(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            bytes: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
        }
    }

    pub(super) fn read(path: &Path, owner: u32) -> Result<Self, StorageError> {
        check_file(path, owner).map(|meta| Self::of(&meta))
    }
}

/// Returns the owner after checking type, mode, links and ancestors.
pub(super) fn check_directory(directory: &Path) -> Result<u32, StorageError> {
    check_canonical(directory)?;
    let meta = fs::symlink_metadata(directory).map_err(io)?;
    if !meta.is_dir() || meta.mode() & 0o777 != 0o700 {
        return Err(StorageError::UnsafePath);
    }
    // Retirement renames the entire directory. Hold its shared lock through
    // probe removal so no probe can appear in the retired directory.
    let dir = File::open(directory).map_err(io)?;
    dir.try_lock_shared().map_err(lock_error)?;
    let held = dir.metadata().map_err(io)?;
    let current = fs::symlink_metadata(directory).map_err(io)?;
    if (held.dev(), held.ino()) != (meta.dev(), meta.ino())
        || (held.dev(), held.ino()) != (current.dev(), current.ino())
    {
        return Err(StorageError::StoreChanged);
    }
    // A new file belongs to this process, which reveals its user ID safely.
    let probe = directory.join(format!(".probe-{}", Uuid::new_v4().simple()));
    let file = new_private_file(&probe).map_err(io)?;
    let owner = file.metadata().map(|meta| meta.uid());
    fs::remove_file(&probe).map_err(io)?;
    if owner.map_err(io)? == meta.uid() {
        Ok(meta.uid())
    } else {
        Err(StorageError::UnsafePath)
    }
}

/// Use path-based checks. Closing a separately opened database descriptor
/// could release SQLite's process-wide record locks.
#[cfg(target_os = "macos")]
fn check_acl(path: &Path, _directory: bool) -> Result<(), StorageError> {
    let rules = exacl::getfacl(path, None).map_err(|_| StorageError::UnsafePath)?;
    // macOS commonly protects a home folder with a deny-delete entry.
    if rules.iter().any(|entry| entry.allow) {
        return Err(StorageError::UnsafePath);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_acl(path: &Path, directory: bool) -> Result<(), StorageError> {
    use rustix::{fs::lgetxattr_query, io::Errno};

    // Even a masked entry could survive a later mode change. Refuse default
    // ACLs too, before any child can inherit them. A failed query is not
    // evidence of absence.
    let absent = |name: &str| matches!(lgetxattr_query(path, name), Err(Errno::NODATA));
    if !absent("system.posix_acl_access") || (directory && !absent("system.posix_acl_default")) {
        return Err(StorageError::UnsafePath);
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn check_acl(_path: &Path, _directory: bool) -> Result<(), StorageError> {
    Err(StorageError::UnsafePath)
}

/// Only the directory owner and root may control the path. A sticky
/// temporary directory may accept other writers without permitting rename.
pub(super) fn check_canonical(path: &Path) -> Result<(), StorageError> {
    if fs::canonicalize(path).map_err(io)? != path {
        return Err(StorageError::UnsafePath);
    }
    let owner = fs::symlink_metadata(path).map_err(io)?.uid();
    for ancestor in path.ancestors() {
        let meta = fs::symlink_metadata(ancestor).map_err(io)?;
        let mode = meta.mode();
        if !meta.is_dir()
            || (meta.uid() != 0 && meta.uid() != owner)
            || (mode & 0o022 != 0 && mode & 0o1000 == 0)
        {
            return Err(StorageError::UnsafePath);
        }
        check_acl(ancestor, true)?;
    }
    Ok(())
}

pub(super) fn check_file(path: &Path, owner: u32) -> Result<fs::Metadata, StorageError> {
    let meta = fs::symlink_metadata(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => StorageError::NotInitialized,
        _ => StorageError::Io,
    })?;
    let private =
        meta.is_file() && meta.uid() == owner && meta.nlink() == 1 && meta.mode() & 0o7777 == 0o600;
    if private {
        check_acl(path, false)?;
        Ok(meta)
    } else {
        Err(StorageError::UnsafePath)
    }
}

pub(super) fn open_private(
    path: &Path,
    owner: u32,
    options: &OpenOptions,
) -> Result<File, StorageError> {
    let expected = check_file(path, owner)?;
    let file = options.open(path).map_err(io)?;
    let opened = file.metadata().map_err(io)?;
    if (opened.dev(), opened.ino()) == (expected.dev(), expected.ino()) {
        Ok(file)
    } else {
        Err(StorageError::UnsafePath)
    }
}

/// Fails if anything, including a dangling link, already has this name.
pub(super) fn new_private_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}
