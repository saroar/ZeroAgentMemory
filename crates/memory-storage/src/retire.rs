//! Permanent, offline removal of exactly one private project store.

use std::fs;
#[cfg(unix)]
use std::fs::{DirBuilder, File};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use memory_core::Scope;
use uuid::Uuid;

#[cfg(unix)]
use super::lock_error;
use super::{DATABASE, LOCK, Location, Stamp, io, same_file};
use crate::worker::Worker;
use crate::{Grant, SqliteStorage, StorageError, ops, schema};

impl SqliteStorage {
    /// Identifies this store even before its first restore. Capture this value
    /// when confirming a project deletion, before closing the inspection handle.
    pub async fn store_generation(&self) -> Result<String, StorageError> {
        self.worker.submit(ops::Store::store_generation).await
    }

    /// Permanently removes one closed project directory, including its history.
    ///
    /// The caller must have a deletion grant and supply the current store
    /// generation. Backups and other projects are separate. On
    /// [`StorageError::OutcomeUnknown`], check the parent for a private
    /// `.zam-retired-*` directory before attempting any further maintenance.
    pub async fn delete_project(
        directory: PathBuf,
        grant: Grant,
        expected_generation: String,
    ) -> Result<(), StorageError> {
        if !grant.allow_permanent_delete {
            return Err(StorageError::DeletionNotGranted);
        }
        let worker = Worker::start(1, || Ok(())).await?;
        let result = worker
            .submit(move |_| retire(&directory, &grant.scope, &expected_generation))
            .await;
        worker.close().await;
        result
    }
}

impl Location {
    /// An opener might have obtained its descriptor just before a retirement.
    /// After locking, confirm that it protects the directory at this path.
    pub(super) fn check_lock(&self) -> Result<(), StorageError> {
        if !same_file(&self.lock, &self.directory.join(LOCK), self.owner)? {
            return Err(StorageError::StoreChanged);
        }
        Ok(())
    }

    /// Check only fixed names. No unknown file, journal or symlink may be
    /// swept along with the project.
    fn check_retirement(
        &self,
        #[cfg(unix)] directory_lock: &File,
        original: &Stamp,
    ) -> Result<(), StorageError> {
        #[cfg(unix)]
        {
            let held = directory_lock.metadata().map_err(io)?;
            let named = fs::symlink_metadata(&self.directory).map_err(io)?;
            if (held.dev(), held.ino()) != (named.dev(), named.ino()) {
                return Err(StorageError::StoreChanged);
            }
            if !named.is_dir() || named.uid() != self.owner || named.mode() & 0o777 != 0o700 {
                return Err(StorageError::UnsafePath);
            }
        }
        #[cfg(windows)]
        {
            super::check_directory(&self.directory)?;
            windows_private::check_no_directory_streams(&self.directory)
                .map_err(|_| StorageError::UnsafePath)?;
        }
        self.check_lock()?;
        // The lock is used solely for advisory locking. Bytes here belong
        // to something else, even if the filename and permissions match.
        if self.lock.metadata().map_err(io)?.len() != 0 {
            return Err(StorageError::UnsafePath);
        }
        if Stamp::read(&self.database(), self.owner)? != *original {
            return Err(StorageError::StoreChanged);
        }
        for entry in fs::read_dir(&self.directory).map_err(io)? {
            let name = entry.map_err(io)?.file_name();
            if name != DATABASE && name != LOCK {
                return Err(StorageError::UnsafePath);
            }
        }
        Ok(())
    }
}

fn retire(directory: &Path, scope: &Scope, expected_generation: &str) -> Result<(), StorageError> {
    let mut location = Location::exclusive(directory)?;
    // An opener checks ownership by writing a short-lived probe before
    // acquiring the store lock. Never move a directory during that probe.
    #[cfg(unix)]
    let directory_lock = File::open(directory).map_err(io)?;
    #[cfg(unix)]
    directory_lock.try_lock().map_err(lock_error)?;
    let original = Stamp::read(&location.database(), location.owner)?;
    location.check_retirement(
        #[cfg(unix)]
        &directory_lock,
        &original,
    )?;
    {
        let mut conn = schema::connect(&location.database())?;
        schema::verify(&mut conn, schema::MIGRATIONS, scope)?;
        schema::set_durable(&conn)?;
        schema::check_secure_delete(&conn)?;
        if ops::generation(&conn)? != expected_generation {
            return Err(StorageError::StoreChanged);
        }
        conn.close().map_err(|_| StorageError::Io)?;
    }
    location.check_retirement(
        #[cfg(unix)]
        &directory_lock,
        &original,
    )?;

    let parent = directory.parent().ok_or(StorageError::UnsafePath)?;

    let staged = parent.join(format!(".zam-retired-{}", Uuid::new_v4().simple()));
    #[cfg(windows)]
    stage_closed_files(&location, &staged)?;
    #[cfg(unix)]
    let parent_file = {
        let parent_file = File::open(parent).map_err(io)?;
        // Reserve an empty destination with create-new semantics. On Unix a
        // directory rename atomically replaces this empty directory.
        DirBuilder::new().mode(0o700).create(&staged).map_err(io)?;
        if let Err(error) = fs::rename(directory, &staged) {
            let _ = fs::remove_dir(&staged);
            return Err(io(error));
        }

        parent_file
    };

    // From here the original name may refer to a new project. Never touch it,
    // even on failure. Persist the move before unlinking the first file.
    location.directory = staged;
    let cleanup = || -> Result<(), StorageError> {
        #[cfg(unix)]
        parent_file.sync_all().map_err(io)?;
        location.check_retirement(
            #[cfg(unix)]
            &directory_lock,
            &original,
        )?;
        fs::remove_file(location.database()).map_err(io)?;
        #[cfg(windows)]
        drop(location.lock);
        fs::remove_file(location.directory.join(LOCK)).map_err(io)?;
        fs::remove_dir(&location.directory).map_err(io)?;
        #[cfg(unix)]
        parent_file.sync_all().map_err(io)?;
        Ok(())
    };
    cleanup().map_err(|_| StorageError::OutcomeUnknown)
}

/// NTFS can refuse a directory rename while a child handle is open. Move the
/// closed database first, so an unrelated reader can veto removal before the
/// store changes. Keep the exclusive, share-delete lock until both names move.
#[cfg(windows)]
fn stage_closed_files(location: &Location, staged: &Path) -> Result<(), StorageError> {
    use super::platform::{create_directory, move_path};

    create_directory(staged).map_err(io)?;
    if let Err(error) = move_path(&location.database(), &staged.join(DATABASE), false) {
        let _ = fs::remove_dir(staged);
        return Err(error);
    }
    // Another handle can deny delete sharing on either the lock or the
    // directory. Roll back under the exclusive lock, never replacing a name.
    let restore_database = || {
        location.check_lock()?;
        move_path(&staged.join(DATABASE), &location.database(), false)?;
        location.check_closed()?;
        fs::remove_dir(staged).map_err(io)
    };
    let lock = location.directory.join(LOCK);
    if let Err(error) = move_path(&lock, &staged.join(LOCK), false) {
        restore_database().map_err(|_| StorageError::OutcomeUnknown)?;
        return Err(error);
    }
    if let Err(error) = fs::remove_dir(&location.directory) {
        super::check_directory(&location.directory).map_err(|_| StorageError::OutcomeUnknown)?;
        let mut entries =
            fs::read_dir(&location.directory).map_err(|_| StorageError::OutcomeUnknown)?;
        if entries.next().is_some() {
            return Err(StorageError::OutcomeUnknown);
        }
        drop(entries);
        move_path(&staged.join(LOCK), &lock, false)
            .and_then(|()| restore_database())
            .map_err(|_| StorageError::OutcomeUnknown)?;
        return Err(io(error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locking_an_old_descriptor_does_not_protect_a_new_store_at_the_same_path() {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let root = builder.prefix("retirement-").tempdir().unwrap();
        let parent = root.path().canonicalize().unwrap();
        let project = parent.join("project");
        let retired = Location::create(&project).unwrap();
        retired.lock.unlock().unwrap();

        #[cfg(unix)]
        fs::rename(&project, parent.join("retired")).unwrap();
        #[cfg(windows)]
        stage_closed_files(&retired, &parent.join("retired")).unwrap();
        let replacement = Location::create(&project).unwrap();
        retired.lock.try_lock().unwrap();
        assert_eq!(retired.check_lock(), Err(StorageError::StoreChanged));
        replacement.check_lock().unwrap();
    }
}
