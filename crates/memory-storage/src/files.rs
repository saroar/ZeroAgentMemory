//! Private store directory: fixed names, owner-only modes, no links.
//!
//! The owner must keep the parent directories trustworthy. Use a private
//! directory on a trusted local filesystem.

#[cfg(unix)]
#[path = "unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[path = "retire.rs"]
mod retire;
#[cfg(any(test, windows))]
#[path = "windows_path.rs"]
mod windows_path;

use platform::{
    Owner, check_canonical, check_directory, check_file, create_directory, new_private_file,
    open_private, owner_of, same_file,
};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::StorageError;

const DATABASE: &str = "memory.db";
const WAL: &str = "memory.db-wal";
const SIDECARS: [&str; 3] = [WAL, "memory.db-shm", "memory.db-journal"];
const LOCK: &str = "memory.lock";
/// Where a restore prepares the replacement, on the same file system. Fixed, so
/// that an interrupted restore can be identified and inspected.
const RESTORE: &str = ".zam-restore";
/// SQLite's default page size. Creation writes the first page to the database
/// and everything else to the log until it commits.
const FIRST_PAGE_BYTES: u64 = 4096;

/// A checked directory together with the lock held while the store is open.
pub(crate) struct Location {
    directory: PathBuf,
    owner: Owner,
    lock: File,
    /// Whether [`Location::create`] made the database file.
    fresh: bool,
}

impl Location {
    /// Prepares a directory for a new store and creates an empty database file,
    /// or accepts one that an interrupted creation may have left. The caller
    /// must check that it holds nothing. Holds the lock exclusively until
    /// [`Location::share`].
    pub(crate) fn create(directory: &Path) -> Result<Self, StorageError> {
        #[cfg(windows)]
        platform::validate_path(directory)?;
        if !directory.is_absolute() {
            return Err(StorageError::UnsafePath);
        }
        // Resolve the parent first so nothing is created through a link.
        let parent_path = directory.parent().ok_or(StorageError::UnsafePath)?;
        check_canonical(parent_path)?;
        // Opened first so nothing is created that cannot be synced below.
        #[cfg(unix)]
        let parent = File::open(parent_path).map_err(io)?;
        match create_directory(directory) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(io(error)),
            _ => {}
        }
        let owner = check_directory(directory)?;
        let database = directory.join(DATABASE);
        let lock_path = directory.join(LOCK);
        let fresh = !exists(&database)?;
        if !fresh {
            // An interrupted creation leaves a lock and at most one page.
            let size = check_file(&database, owner)?.len();
            if size > FIRST_PAGE_BYTES || !exists(&lock_path)? {
                return Err(StorageError::AlreadyInitialized);
            }
        }
        let lock = match new_private_file(&lock_path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                open_checked(&lock_path, owner)?
            }
            other => other.map_err(io)?,
        };
        lock.try_lock().map_err(|error| match lock_error(error) {
            // The holder is using or still creating that store.
            StorageError::Busy if !fresh => StorageError::AlreadyInitialized,
            other => other,
        })?;
        let location = Self {
            directory: directory.to_owned(),
            owner,
            lock,
            fresh,
        };
        location.check_lock()?;
        if fresh {
            for name in SIDECARS {
                // Never attach a leftover journal to a new database.
                if exists(&directory.join(name))? {
                    return Err(StorageError::UnsafePath);
                }
            }
            // Closed again before SQLite opens it. Closing a descriptor later
            // would drop the advisory locks SQLite holds on the same file.
            new_private_file(&database).map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => StorageError::AlreadyInitialized,
                _ => io(error),
            })?;
        } else {
            location.check_files()?;
            location.is_empty()?;
        }
        #[cfg(unix)]
        {
            File::open(directory)
                .and_then(|dir| dir.sync_all())
                .map_err(io)?;
            parent.sync_all().map_err(io)?;
        }
        #[cfg(windows)]
        {
            location.check_files()?;
            location.lock.sync_all().map_err(io)?;
            OpenOptions::new()
                .write(true)
                .open(&database)
                .and_then(|db| db.sync_all())
                .map_err(io)?;
        }
        Ok(location)
    }

    /// Checks an initialized directory and takes the lock shared.
    pub(crate) fn existing(directory: &Path) -> Result<Self, StorageError> {
        Self::locked(directory, false)
    }

    /// Like [`Location::existing`], but keeps every other process out until it
    /// is dropped, and refuses a store that was not closed cleanly.
    pub(crate) fn exclusive(directory: &Path) -> Result<Self, StorageError> {
        let location = Self::locked(directory, true)?;
        location.check_closed()?;
        Ok(location)
    }

    fn locked(directory: &Path, exclusive: bool) -> Result<Self, StorageError> {
        #[cfg(windows)]
        {
            platform::validate_path(directory)?;
            // Reject reparse points before looking up the final component.
            check_canonical(directory.parent().ok_or(StorageError::UnsafePath)?)?;
        }
        if !directory.is_absolute() {
            return Err(StorageError::UnsafePath);
        }
        if !exists(directory)? {
            return Err(StorageError::NotInitialized);
        }
        let owner = check_directory(directory)?;
        let lock_path = directory.join(LOCK);
        // A client leaves the lock of a store that is still being created alone.
        // Exclusive use looks at the database only once it holds the lock.
        if !exists(&lock_path)? || !exclusive && !exists(&directory.join(DATABASE))? {
            return Err(StorageError::NotInitialized);
        }
        let lock = open_checked(&lock_path, owner)?;
        let held = if exclusive {
            lock.try_lock()
        } else {
            lock.try_lock_shared()
        };
        held.map_err(lock_error)?;
        let location = Self {
            directory: directory.to_owned(),
            owner,
            lock,
            fresh: false,
        };
        location.check_files()?;
        if location.is_empty()? {
            // Only an interrupted creation leaves this. It can be repeated.
            return Err(StorageError::NotInitialized);
        }
        Ok(location)
    }

    /// Whether the database file has no bytes. SQLite deletes the log of such a
    /// file as soon as it reads it, and after a truncation that log may be the
    /// only copy of the records. Creation never leaves one, so refuse the pair.
    fn is_empty(&self) -> Result<bool, StorageError> {
        let empty = check_file(&self.database(), self.owner)?.len() == 0;
        if empty && exists(&self.directory.join(WAL))? {
            return Err(StorageError::UnsafePath);
        }
        Ok(empty)
    }

    /// Absolute, so SQLite cannot read it as a `file:` URI.
    pub(crate) fn database(&self) -> PathBuf {
        self.directory.join(DATABASE)
    }

    /// An overlapping read may leave an empty WAL until the last close.
    /// Preserve any bytes. SQLite alone owns cleanup and its last-writer lock.
    pub(crate) fn has_wal_data(&self) -> Result<bool, StorageError> {
        let path = self.directory.join(WAL);
        match check_file(&path, self.owner) {
            Ok(meta) => Ok(meta.len() != 0),
            Err(StorageError::NotInitialized) => Ok(false),
            Err(StorageError::UnsafePath) if !exists(&path)? => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Checks the database and whichever sidecars exist.
    pub(crate) fn check_files(&self) -> Result<(), StorageError> {
        self.check_lock()?;
        check_file(&self.database(), self.owner)?;
        for name in SIDECARS {
            let path = self.directory.join(name);
            match check_file(&path, self.owner) {
                // Sidecars come and go with other processes' connections.
                Ok(_) | Err(StorageError::NotInitialized) => {}
                // The sidecar may disappear between the mode and ACL reads.
                Err(StorageError::UnsafePath) if !exists(&path)? => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Checks that the database is complete without any journal. A journal may
    /// hold the only copy of some records, so it is refused and never removed.
    pub(crate) fn check_closed(&self) -> Result<(), StorageError> {
        self.check_files()?;
        check_no_sidecars(&self.database())
    }

    /// Makes room for a replacement. Only call this on an exclusive location,
    /// and leave pre-existing contents for the operator to inspect.
    pub(crate) fn stage(&self) -> Result<Staging, StorageError> {
        let directory = self.directory.join(RESTORE);
        if exists(&directory)? {
            return Err(StorageError::UnsafePath);
        }
        Staging::create(directory)
    }

    /// Atomically replaces the closed database that `original` describes. Only
    /// call this on an exclusive location. The database is unchanged unless
    /// this succeeds or the outcome is unknown.
    pub(crate) fn replace(&self, staged: &Staging, original: &Stamp) -> Result<(), StorageError> {
        // Opened first so nothing is replaced that cannot be synced below.
        #[cfg(unix)]
        let directory = File::open(&self.directory).map_err(io)?;
        self.check_closed()?;
        if Stamp::read(&self.database(), self.owner)? != *original {
            return Err(StorageError::StoreChanged);
        }
        #[cfg(unix)]
        {
            fs::rename(staged.database(), self.database()).map_err(io)?;
            directory
                .sync_all()
                .map_err(|_| StorageError::OutcomeUnknown)
        }
        #[cfg(windows)]
        platform::move_path(&staged.database(), &self.database(), true)
    }

    /// Replaces the exclusive lock from creation with a shared one.
    pub(crate) fn share(&self) -> Result<(), StorageError> {
        self.lock.unlock().map_err(io)?;
        self.lock.try_lock_shared().map_err(lock_error)?;
        self.check_lock()
    }

    /// Removes the files of a store whose creation failed, unless they were
    /// there before. Only call this while still holding the exclusive lock from
    /// [`Location::create`].
    pub(crate) fn discard(&self) {
        if !self.fresh {
            return;
        }
        for name in SIDECARS.into_iter().chain([DATABASE]) {
            let _ = fs::remove_file(self.directory.join(name));
        }
    }
}

/// Transfers live outside all project stores. Never open a live database as a
/// regular file, since closing the descriptor could release SQLite's locks.
fn transfer_parent(path: &Path) -> Result<&Path, StorageError> {
    #[cfg(windows)]
    platform::validate_path(path)?;
    let parent = path
        .parent()
        .filter(|_| path.is_absolute() && path.file_name().is_some())
        .ok_or(StorageError::UnsafePath)?;
    check_directory(parent)?;
    if exists(&parent.join(LOCK))? {
        return Err(StorageError::UnsafePath);
    }
    Ok(parent)
}

pub(crate) fn transfer_input(path: &Path) -> Result<File, StorageError> {
    let artifact = Artifact::new(path)?;
    let path = artifact.path();
    let owner = owner_of(&artifact.parent)?;
    open_private(path, owner, OpenOptions::new().read(true))
}

/// An owner-only snapshot file outside every project store.
pub(crate) struct Artifact {
    parent: PathBuf,
    path: PathBuf,
}

impl Artifact {
    /// Checks the directory and the name, but not whether the file exists.
    pub(crate) fn new(path: &Path) -> Result<Self, StorageError> {
        let parent = transfer_parent(path)?;
        let name = path.file_name().ok_or(StorageError::UnsafePath)?;
        // SQLite would take a file with such a name for another file's journal.
        let lowercase = name.to_string_lossy().to_ascii_lowercase();
        if lowercase == LOCK
            || lowercase == DATABASE
            || suffixes().any(|suffix| lowercase.ends_with(suffix))
        {
            return Err(StorageError::UnsafePath);
        }
        for ancestor in parent.ancestors().skip(1) {
            if ancestor_has_lock(&ancestor.join(LOCK))? {
                return Err(StorageError::UnsafePath);
            }
        }
        let artifact = Self {
            parent: parent.to_owned(),
            // Without the trailing slash or dot that `path` may have.
            path: parent.join(name),
        };
        check_no_sidecars(&artifact.path)?;
        Ok(artifact)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Fails early if the name is taken. [`Staging::publish`] decides.
    pub(crate) fn check_vacant(&self) -> Result<(), StorageError> {
        if exists(&self.path)? {
            Err(StorageError::UnsafePath)
        } else {
            Ok(())
        }
    }

    /// Makes a private place for a copy, on the same file system.
    pub(crate) fn stage(&self) -> Result<Staging, StorageError> {
        let name = format!(".zam-staging-{}", Uuid::new_v4().simple());
        Staging::create(self.parent.join(name))
    }
}

/// A database being prepared or checked in a private directory of its own. The
/// directory is laid out like a store, so the copy can be opened like one, and
/// whatever SQLite puts next to it stays inside. Dropping this removes it all.
pub(crate) struct Staging {
    directory: PathBuf,
    owner: Owner,
}

impl Staging {
    fn create(directory: PathBuf) -> Result<Self, StorageError> {
        create_directory(&directory).map_err(io)?;
        let owner = owner_of(&directory)?;
        let staging = Self { directory, owner };
        for name in [LOCK, DATABASE] {
            new_private_file(&staging.directory.join(name)).map_err(io)?;
        }
        Ok(staging)
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn database(&self) -> PathBuf {
        self.directory.join(DATABASE)
    }

    /// Copies a closed database byte for byte, without opening it in SQLite or
    /// changing it. Fails if it changes or gains a journal meanwhile.
    pub(crate) fn copy_from(&self, path: &Path) -> Result<Stamp, StorageError> {
        let mut source = match open_private(path, self.owner, OpenOptions::new().read(true)) {
            // Not a store, so do not suggest that it needs initializing.
            Err(StorageError::NotInitialized) => return Err(StorageError::Io),
            other => other?,
        };
        let before = Stamp::from_file(&source)?;
        let mut copy = OpenOptions::new()
            .write(true)
            .open(self.database())
            .map_err(io)?;
        std::io::copy(&mut source, &mut copy).map_err(io)?;
        check_no_sidecars(path)?;
        if Stamp::read(path, self.owner)? == before {
            Ok(before)
        } else {
            Err(StorageError::StoreChanged)
        }
    }

    /// Flushes a copy that SQLite has closed. Fails if SQLite left a journal,
    /// because then the database alone may be incomplete.
    pub(crate) fn seal(&self) -> Result<(), StorageError> {
        check_no_sidecars(&self.database()).map_err(|_| StorageError::Io)?;
        File::options()
            .read(true)
            .write(cfg!(windows))
            .open(self.database())
            .and_then(|file| file.sync_all())
            .map_err(io)
    }

    /// Gives a sealed copy its permanent name and fails if that is taken. The
    /// name never refers to an incomplete file, and does not exist on failure.
    #[cfg(windows)]
    pub(crate) fn publish(&self, target: &Artifact) -> Result<(), StorageError> {
        check_no_sidecars(&target.path)?;
        check_file(&self.database(), self.owner)?;
        platform::move_path(&self.database(), &target.path, false)?;
        check_file(&target.path, self.owner)
            .map(|_| ())
            .map_err(|_| StorageError::OutcomeUnknown)
    }

    #[cfg(unix)]
    pub(crate) fn publish(&self, target: &Artifact) -> Result<(), StorageError> {
        // Opened first so nothing is published that cannot be synced below.
        let parent = File::open(&target.parent).map_err(io)?;
        check_no_sidecars(&target.path)?;
        // Unlike a rename, this never replaces anything.
        fs::hard_link(self.database(), &target.path).map_err(|error| match error.kind() {
            ErrorKind::AlreadyExists => StorageError::UnsafePath,
            _ => io(error),
        })?;
        // A file with a second link would be refused later.
        let finished = fs::remove_file(self.database())
            .map_err(io)
            .and_then(|()| check_file(&target.path, self.owner))
            .and_then(|_| parent.sync_all().map_err(io));
        if finished.is_err() {
            let _ = fs::remove_file(&target.path);
        }
        finished
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        for name in SIDECARS.into_iter().chain([DATABASE, LOCK]) {
            let path = self.directory.join(name);
            if check_file(&path, self.owner).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_dir(&self.directory);
    }
}

/// Tells whether a closed file was replaced or written to.
#[derive(PartialEq, Eq)]
pub(crate) struct Stamp {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
}

/// What SQLite appends to a database name for its journals.
fn suffixes() -> impl Iterator<Item = &'static str> {
    SIDECARS.into_iter().map(|name| &name[DATABASE.len()..])
}

/// Fails if SQLite would find a journal for this database.
fn check_no_sidecars(database: &Path) -> Result<(), StorageError> {
    for suffix in suffixes() {
        let mut sidecar = database.as_os_str().to_owned();
        sidecar.push(suffix);
        if exists(Path::new(&sidecar))? {
            return Err(StorageError::UnsafePath);
        }
    }
    Ok(())
}

fn open_checked(path: &Path, owner: Owner) -> Result<File, StorageError> {
    open_private(path, owner, OpenOptions::new().read(true).write(true))
}

// Other Windows users can create a directory, but not a lock file, on some
// trusted ancestors such as the drive root. Do not treat it as a store marker.
fn ancestor_has_lock(path: &Path) -> Result<bool, StorageError> {
    #[cfg(windows)]
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            use std::os::windows::fs::FileTypeExt;

            // Junctions also carry the directory bit. Never traverse one to
            // inspect its target while looking for an ancestor's lock file.
            Ok(!meta.is_dir() && !meta.file_type().is_symlink_dir())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(StorageError::Io),
    }
    #[cfg(unix)]
    exists(path)
}

fn exists(path: &Path) -> Result<bool, StorageError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(StorageError::Io),
    }
}

pub(crate) fn io(error: std::io::Error) -> StorageError {
    match error.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => StorageError::StorageFull,
        _ => StorageError::Io,
    }
}

fn lock_error(error: TryLockError) -> StorageError {
    match error {
        TryLockError::WouldBlock => StorageError::Busy,
        TryLockError::Error(_) => StorageError::Io,
    }
}
