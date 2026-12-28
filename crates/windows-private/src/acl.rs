//! Who may use a private store, judged on the handle that is used for I/O.
//!
//! The system says who runs this process, what the descriptor of an open file
//! contains, and whether it admits this process. The safe parser reads the
//! descriptor while the owning allocation is live and refuses unknown entries.

use crate::policy::{Access, Sid};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::{ptr, slice};

use windows_sys::Win32::Foundation::{
    ERROR_SUCCESS, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ, GENERIC_WRITE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACL, ACL_SIZE_INFORMATION, AccessCheck, AclSizeInformation, CreatePrivateObjectSecurityEx,
    DACL_SECURITY_INFORMATION, DestroyPrivateObjectSecurity, DuplicateToken, GENERIC_MAPPING,
    GROUP_SECURITY_INFORMATION, GetAclInformation, GetLengthSid, GetTokenInformation, IsValidAcl,
    IsValidSid, OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, SEF_DACL_AUTO_INHERIT, SecurityIdentification, TOKEN_DUPLICATE,
    TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, DELETE, FILE_ADD_SUBDIRECTORY, FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::core::BOOL;

/// What generic rights mean for files and directories.
const MAPPING: GENERIC_MAPPING = GENERIC_MAPPING {
    GenericRead: FILE_GENERIC_READ,
    GenericWrite: FILE_GENERIC_WRITE,
    GenericExecute: FILE_GENERIC_EXECUTE,
    GenericAll: FILE_ALL_ACCESS,
};

/// What the store does with its files, including removal and renaming.
const USE_FILE: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE;
const USE_DIRECTORY: u32 = USE_FILE | FILE_GENERIC_EXECUTE;

/// All that others may do to an ancestor. Adding files is not included, because
/// the same right allows turning an empty directory into a junction.
const PASS_THROUGH: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | FILE_ADD_SUBDIRECTORY;

/// Checks an open file or directory. The handle needs `READ_CONTROL`.
///
/// A private one admits only the current account, the system and the local
/// administrators. A directory that is not private is an ancestor, which others
/// may read but not replace, redirect or take over. Files are always private.
pub(super) fn check(file: &File, directory: bool, private: bool) -> io::Result<()> {
    let token = process_token()?;
    let user = current_user(&token)?;
    let (descriptor, access) = Descriptor::read(file)?;
    if directory && !private {
        return if access.protects_path(&user, PASS_THROUGH) {
            Ok(())
        } else {
            Err(refused("another account could change this path"))
        };
    }
    // Directories belong to the user in any case.
    let elevated = !directory && is_elevated(&token)?;
    if !access.is_private(&user, directory, elevated, USE_FILE) {
        return Err(refused("not private to the current account"));
    }
    descriptor.admits(&token, if directory { USE_DIRECTORY } else { USE_FILE })?;
    if directory && access.may_deny_files(USE_FILE) {
        descriptor.admits_to_new_file(&token)?;
    }
    Ok(())
}

/// Creates a private directory. Its access list exists from the start, takes
/// nothing from the parent, and passes to everything created inside.
pub(super) fn create(path: &Path) -> io::Result<()> {
    let name = super::fs::wide(path)?;
    let end = name.iter().position(|&unit| unit == 0);
    if end.is_none_or(|end| end + 1 != name.len()) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let user = current_user(&process_token()?)?;
    let text = format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)\0");
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut descriptor = Descriptor(ptr::null_mut());
    // SAFETY: `text` ends with a zero and outlives the call. The result is a
    // block from `LocalAlloc`, which `descriptor` then owns. The size is optional.
    succeeded(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor.0,
            ptr::null_mut(),
        )
    })?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: `name` was checked to end with its only zero. `attributes` and the
    // descriptor that it refers to outlive the call, which keeps neither.
    succeeded(unsafe { CreateDirectoryW(name.as_ptr(), &attributes) })
}

fn refused(reason: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, reason)
}

fn succeeded(result: BOOL) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Opens the token of this process, to read it and to derive one for checks.
fn process_token() -> io::Result<OwnedHandle> {
    let mut token = ptr::null_mut();
    // SAFETY: the handle of the current process is a constant that is always
    // valid, and `token` is writable for the call.
    succeeded(unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        )
    })?;
    // SAFETY: the call succeeded, so this is an open handle that only we own.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

fn current_user(token: &OwnedHandle) -> io::Result<Sid> {
    // Aligned for `TOKEN_USER`. That and the longest identifier take 84 bytes.
    let mut buffer = [0_u64; 16];
    let size = size_of_val(&buffer) as u32;
    let user = buffer.as_mut_ptr().cast::<TOKEN_USER>();
    let mut written = 0;
    // SAFETY: the token is open, and `user` is writable for `size` bytes.
    succeeded(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.cast(),
            size,
            &mut written,
        )
    })?;
    // SAFETY: the call succeeded, so the aligned buffer starts with a
    // `TOKEN_USER`. Its identifier is in the same buffer, which is still alive.
    let bytes = unsafe { copy_sid((*user).User.Sid) }?;
    Sid::parse(&bytes).ok_or_else(|| refused("unsupported account"))
}

/// Whether this process runs elevated. Without a clear answer this is an error,
/// so a failed query never passes for elevation.
fn is_elevated(token: &OwnedHandle) -> io::Result<bool> {
    let mut elevation = TOKEN_ELEVATION::default();
    let size = size_of::<TOKEN_ELEVATION>() as u32;
    let mut written = 0;
    // SAFETY: the token is open, and `elevation` is writable for `size` bytes.
    succeeded(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size,
            &mut written,
        )
    })?;
    if written != size {
        return Err(refused("unknown elevation"));
    }
    Ok(elevation.TokenIsElevated != 0)
}

/// Copies a security identifier out of memory that the system filled.
///
/// # Safety
///
/// `sid` is null or refers to an identifier that is readable for its length.
unsafe fn copy_sid(sid: PSID) -> io::Result<Vec<u8>> {
    // SAFETY: not null, and readable according to the caller.
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return Err(refused("no valid account"));
    }
    // SAFETY: a valid identifier is readable for exactly this length.
    Ok(unsafe { slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize) }.to_vec())
}

/// A security descriptor that the system allocated, or null.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: only this value owns the block, which came from `LocalAlloc`.
        // Null is allowed and does nothing.
        unsafe { LocalFree(self.0) };
    }
}

impl Descriptor {
    /// Reads the descriptor of an open file, and copies the parts to judge.
    fn read(file: &File) -> io::Result<(Self, Access)> {
        let mut owner = ptr::null_mut();
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor = Self(ptr::null_mut());
        // SAFETY: the file is open, and all results are writable for the call.
        // `descriptor` then owns the block that the other two point into. The
        // group stays in that block for `admits`, and no audit list is requested.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor.0,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status.cast_signed()));
        }
        // SAFETY: null, or an identifier inside the block, which is still alive.
        let owner = unsafe { copy_sid(owner) }?;
        // A missing list admits everyone.
        // SAFETY: not null, so it is a list inside the block, still alive.
        if dacl.is_null() || unsafe { IsValidAcl(dacl) } == 0 {
            return Err(refused("no valid access list"));
        }
        let mut size = ACL_SIZE_INFORMATION::default();
        // SAFETY: the ACL is valid and the output has the requested layout and length.
        succeeded(unsafe {
            GetAclInformation(
                dacl,
                (&raw mut size).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        })?;
        // SAFETY: read only the bytes used by entries, excluding free capacity.
        // The descriptor owns the validated ACL through the parse below.
        let bytes =
            unsafe { slice::from_raw_parts(dacl.cast::<u8>(), size.AclBytesInUse as usize) };
        let access = Access::parse(&owner, bytes, specific);
        let access = access.ok_or_else(|| refused("unsupported access list"))?;
        Ok((descriptor, access))
    }

    /// Whether this process has all of these rights to the open file itself.
    fn admits(&self, token: &OwnedHandle, rights: u32) -> io::Result<()> {
        // SAFETY: `read` requested an owner, a group and a list, and the block
        // that holds them is alive as long as `self`.
        unsafe { check_access(self.0, token, rights) }
    }

    /// Whether this process could use a file that it creates in this directory.
    /// The system applies its own inheritance rules, but only in memory.
    fn admits_to_new_file(&self, token: &OwnedHandle) -> io::Result<()> {
        let mut inherited = ptr::null_mut();
        // SAFETY: the descriptor of the directory is alive, and the token is open
        // for queries. The creator and the object type are optional. `inherited`
        // is writable, and receives a block only if the call succeeds.
        succeeded(unsafe {
            CreatePrivateObjectSecurityEx(
                self.0,
                ptr::null_mut(),
                &mut inherited,
                ptr::null(),
                0,
                SEF_DACL_AUTO_INHERIT,
                token.as_raw_handle(),
                &MAPPING,
            )
        })?;
        let inherited = Inherited(inherited);
        // SAFETY: the new descriptor took its owner and group from the token and
        // its list from the directory. It is alive until the end of this function.
        unsafe { check_access(inherited.0, token, USE_FILE) }
    }
}

/// The descriptor that a new file would inherit. It is not from `LocalAlloc`, so
/// it must not become a `Descriptor`.
struct Inherited(PSECURITY_DESCRIPTOR);

impl Drop for Inherited {
    fn drop(&mut self) {
        // SAFETY: only this value owns the block, which a successful call to
        // `CreatePrivateObjectSecurityEx` returned. The pointer is writable,
        // because the system may clear it.
        unsafe { DestroyPrivateObjectSecurity(&raw mut self.0) };
    }
}

/// Lets the system decide whether this process has all of these rights. It
/// knows about groups, disabled administrators and restricted tokens.
///
/// # Safety
///
/// `descriptor` refers to a valid security descriptor that outlives the call.
unsafe fn check_access(
    descriptor: PSECURITY_DESCRIPTOR,
    token: &OwnedHandle,
    rights: u32,
) -> io::Result<()> {
    let mut client = ptr::null_mut();
    // SAFETY: the token is open for duplication, and `client` is writable.
    succeeded(unsafe {
        DuplicateToken(token.as_raw_handle(), SecurityIdentification, &mut client)
    })?;
    // SAFETY: the call succeeded, so this is an open handle that only we own.
    let client = unsafe { OwnedHandle::from_raw_handle(client) };
    let mut privileges = PRIVILEGE_SET::default();
    let mut size = size_of::<PRIVILEGE_SET>() as u32;
    let (mut granted, mut allowed) = (0, 0);
    // SAFETY: the descriptor is valid and alive according to the caller. The
    // token is open, `size` is that of `privileges`, and all results are
    // writable. The call fails if the privileges would not fit.
    succeeded(unsafe {
        AccessCheck(
            descriptor,
            client.as_raw_handle(),
            rights,
            &MAPPING,
            &mut privileges,
            &mut size,
            &mut granted,
            &mut allowed,
        )
    })?;
    if allowed == 0 || granted & rights != rights {
        return Err(refused("the current account lacks access"));
    }
    Ok(())
}

/// Replaces generic rights, which entries for later files may still contain.
fn specific(rights: u32) -> u32 {
    [
        (GENERIC_READ, MAPPING.GenericRead),
        (GENERIC_WRITE, MAPPING.GenericWrite),
        (GENERIC_EXECUTE, MAPPING.GenericExecute),
        (GENERIC_ALL, MAPPING.GenericAll),
    ]
    .into_iter()
    .filter(|(generic, _)| rights & generic != 0)
    .fold(rights, |all, (generic, meant)| (all & !generic) | meant)
}
