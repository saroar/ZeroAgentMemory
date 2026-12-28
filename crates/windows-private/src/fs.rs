//! File identity, volume and metadata operations.

use super::acl;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_TYPE_DISK,
    FileStreamInfo, FindClose, FindFirstStreamW, FindStreamInfoStandard, GetDriveTypeW,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType,
    GetFinalPathNameByHandleW, GetVolumeInformationW, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, READ_CONTROL, WIN32_FIND_STREAM_DATA,
};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

/// Open the final component itself, including when a link was substituted.
pub const NO_FOLLOW: u32 = FILE_FLAG_OPEN_REPARSE_POINT;

pub(super) fn wide(path: &Path) -> io::Result<Vec<u16>> {
    // Native create, rename and stream calls must accept long paths even when
    // a short project name is replaced with a longer, unique staging name.
    let mut name = Vec::new();
    match path.components().next() {
        Some(Component::Prefix(prefix)) if path.is_absolute() => match prefix.kind() {
            Prefix::Disk(_) => name.extend(r"\\?\".encode_utf16()),
            Prefix::VerbatimDisk(_) => {}
            _ => return Err(ErrorKind::InvalidInput.into()),
        },
        _ => return Err(ErrorKind::InvalidInput.into()),
    }
    name.extend(path.as_os_str().encode_wide().map(|unit| {
        if unit == u16::from(b'/') {
            u16::from(b'\\')
        } else {
            unit
        }
    }));
    if name.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }
    name.push(0);
    Ok(name)
}

/// Compare names without locale rules or multi-character case expansions.
pub fn equal_ignore_case(left: &str, right: &str) -> io::Result<bool> {
    let a: Vec<_> = left.encode_utf16().collect();
    let b: Vec<_> = right.encode_utf16().collect();
    let len = |s: &[u16]| i32::try_from(s.len()).map_err(|_| ErrorKind::InvalidInput);
    let (a_len, b_len) = (len(&a)?, len(&b)?);
    if a_len == 0 || b_len == 0 {
        return Ok(a_len == b_len);
    }
    // SAFETY: both UTF-16 buffers are live and their exact lengths are provided.
    match unsafe { CompareStringOrdinal(a.as_ptr(), a_len, b.as_ptr(), b_len, 1) } {
        0 => Err(io::Error::last_os_error()),
        order => Ok(order == CSTR_EQUAL),
    }
}

/// Accept only fixed drive letters on NTFS with persistent access control.
pub fn local_ntfs(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    let mut name = [0u16; 32];
    let mut flags = 0;
    // SAFETY: root is NUL terminated. Writable outputs are live and disjoint,
    // the length counts UTF-16 units, and unused optional outputs are null.
    let ok = unsafe {
        GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED
            && GetVolumeInformationW(
                root.as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                name.as_mut_ptr(),
                name.len() as u32,
            ) != 0
    };
    ok && flags & FILE_PERSISTENT_ACLS != 0 && name[..5].iter().copied().eq("NTFS\0".encode_utf16())
}

/// Obtain metadata without asking for data access to SQLite's open files.
pub fn open_attributes(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(NO_FOLLOW | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

fn information(file: &File, directory: bool) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the File owns the live handle and info is an initialized out buffer.
    unsafe {
        if GetFileType(handle) != FILE_TYPE_DISK {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(info)
}

/// Check a directory handle, including the final resolved path. Reject aliases
/// such as substituted drive roots, which would hide ancestors from the walk.
pub fn directory(path: &Path, private: bool) -> io::Result<()> {
    let file = open_attributes(path)?;
    information(&file, true)?;
    let input = path.to_str().ok_or(ErrorKind::InvalidInput)?;
    let normalized = input
        .strip_prefix(r"\\?\")
        .unwrap_or(input)
        .replace('/', r"\");
    let mut name = vec![0u16; normalized.encode_utf16().count() + 5];
    let capacity = u32::try_from(name.len()).map_err(|_| ErrorKind::InvalidInput)?;
    // SAFETY: file stays live. The supplied capacity is the exact number of
    // writable UTF-16 units and the flags request a normalized DOS name.
    let count =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), name.as_mut_ptr(), capacity, 0) };
    if count == 0 || count >= capacity {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let final_path =
        String::from_utf16(&name[..count as usize]).map_err(|_| ErrorKind::InvalidData)?;
    let resolved = final_path
        .strip_prefix(r"\\?\")
        .ok_or(ErrorKind::PermissionDenied)?;
    if !equal_ignore_case(resolved, &normalized)? {
        return Err(ErrorKind::PermissionDenied.into());
    }
    acl::check(&file, true, private)
}

/// Check before retirement. A directory can have named data streams that
/// read_dir cannot see. Only a definite "no streams" permits removal.
pub fn check_no_directory_streams(path: &Path) -> io::Result<()> {
    let path = wide(path)?;
    let mut stream = WIN32_FIND_STREAM_DATA::default();
    // SAFETY: path is a live NUL-terminated buffer. The output structure
    // matches the requested standard stream information level.
    let search = unsafe {
        FindFirstStreamW(
            path.as_ptr(),
            FindStreamInfoStandard,
            std::ptr::from_mut(&mut stream).cast(),
            0,
        )
    };
    if search == INVALID_HANDLE_VALUE {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            Ok(())
        } else {
            Err(error)
        };
    }
    // SAFETY: a successful search returns one owned find handle.
    unsafe { FindClose(search) };
    Err(ErrorKind::PermissionDenied.into())
}

/// Renaming or deleting a file also moves or destroys all of its named streams.
/// Query the open file so a second stream cannot pass as an ordinary database.
fn single_stream(file: &File) -> io::Result<()> {
    #[repr(align(8))]
    struct Buffer([u8; 256]);
    let mut buffer = Buffer([0; 256]);
    // SAFETY: FileStreamInfo requires eight-byte alignment. The writable buffer
    // is initialized, passed with its exact byte length and never traversed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStreamInfo,
            buffer.0.as_mut_ptr().cast(),
            buffer.0.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // The first DWORD (NextEntryOffset) is zero only for the last stream.
    if buffer.0[..4] != [0; 4] {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// Return the volume serial and file index after verifying the open handle.
pub fn private_file(file: &File) -> io::Result<(u64, u64)> {
    let info = information(file, false)?;
    acl::check(file, false, true)?;
    single_stream(file)?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), index))
}

/// Create the directory with private inheritable permissions in one call.
pub fn create_private(path: &Path) -> io::Result<()> {
    acl::create(path)
}

/// Rename without allowing copy-and-delete fallback or deferred execution.
/// Only an offline restore requests replacement of an existing destination.
pub fn move_through(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let from = wide(from)?;
    let to = wide(to)?;
    let flags = MOVEFILE_WRITE_THROUGH
        | if replace {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
    // SAFETY: both UTF-16 buffers are NUL terminated and live for the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
