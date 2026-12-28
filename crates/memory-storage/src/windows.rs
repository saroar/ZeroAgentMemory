//! Windows policy for private stores. Check the same handle we use for file I/O.
//! A validated directory must also restrict the ACL inherited by SQLite sidecars.

use std::fs::{self, File, OpenOptions};
use std::io::{self as stdio, ErrorKind};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use windows_private as native;

use super::{Stamp, StorageError, io, windows_path};

/// Evidence that this directory's owner and inheritable ACL were checked.
#[derive(Clone, Copy)]
pub(super) struct Owner;

pub(super) fn validate_path(path: &Path) -> Result<(), StorageError> {
    if !path.to_str().is_some_and(windows_path::supported) || !native::local_ntfs(path) {
        return Err(StorageError::UnsafePath);
    }
    Ok(())
}

pub(super) fn check_canonical(path: &Path) -> Result<(), StorageError> {
    // Check from the root down, before traversing a descendant.
    let parents: Vec<_> = path.ancestors().collect();
    for ancestor in parents.into_iter().rev() {
        native::directory(ancestor, false).map_err(|_| StorageError::UnsafePath)?;
    }
    Ok(())
}

pub(super) fn check_directory(path: &Path) -> Result<Owner, StorageError> {
    check_canonical(path)?;
    owner_of(path)
}

pub(super) fn owner_of(path: &Path) -> Result<Owner, StorageError> {
    native::directory(path, true).map_err(|_| StorageError::UnsafePath)?;
    Ok(Owner)
}

pub(super) fn create_directory(path: &Path) -> stdio::Result<()> {
    native::create_private(path)
}

fn inspect(file: &File) -> Result<Stamp, StorageError> {
    let identity = native::private_file(file).map_err(|_| StorageError::UnsafePath)?;
    let meta = file.metadata().map_err(io)?;
    Ok(Stamp {
        device: identity.0,
        inode: identity.1,
        bytes: meta.len(),
        modified: (meta.last_write_time() as i64, 0),
    })
}

fn checked(path: &Path) -> Result<(File, Stamp), StorageError> {
    let file = native::open_attributes(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => StorageError::NotInitialized,
        _ => StorageError::UnsafePath,
    })?;
    let stamp = inspect(&file)?;
    Ok((file, stamp))
}

pub(super) fn check_file(path: &Path, _: Owner) -> Result<fs::Metadata, StorageError> {
    checked(path)?.0.metadata().map_err(io)
}

pub(super) fn same_file(file: &File, path: &Path, owner: Owner) -> Result<bool, StorageError> {
    let held = inspect(file)?;
    let named = Stamp::read(path, owner)?;
    Ok((held.device, held.inode) == (named.device, named.inode))
}

pub(super) fn open_private(
    path: &Path,
    owner: Owner,
    options: &OpenOptions,
) -> Result<File, StorageError> {
    let before = Stamp::read(path, owner)?;
    let file = options
        .clone()
        .custom_flags(native::NO_FOLLOW)
        .open(path)
        .map_err(io)?;
    if inspect(&file)? != before {
        return Err(StorageError::StoreChanged);
    }
    Ok(file)
}

pub(super) fn new_private_file(path: &Path) -> stdio::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .custom_flags(native::NO_FOLLOW)
        .open(path)?;
    native::private_file(&file)?;
    Ok(file)
}

pub(super) fn move_path(from: &Path, to: &Path, replace: bool) -> Result<(), StorageError> {
    native::move_through(from, to, replace).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => StorageError::UnsafePath,
        _ => io(error),
    })
}

impl Stamp {
    pub(super) fn from_file(file: &File) -> Result<Self, StorageError> {
        inspect(file)
    }

    pub(super) fn read(path: &Path, _: Owner) -> Result<Self, StorageError> {
        Ok(checked(path)?.1)
    }
}
