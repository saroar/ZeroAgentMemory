//! Windows handle and security checks for the local memory store.
//! Callers validate path spelling and ancestors before accessing children.
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

#[cfg(windows)]
mod acl;
#[cfg(windows)]
mod fs;
#[cfg(any(windows, test))]
mod policy;

#[cfg(windows)]
pub use fs::{
    NO_FOLLOW, check_no_directory_streams, create_private, directory, equal_ignore_case,
    local_ntfs, move_through, open_attributes, private_file,
};
