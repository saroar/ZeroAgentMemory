//! What the suites need from the operating system: private files, files shared
//! with other accounts, and links. Holds no tests. The unit tests of this crate
//! and the suites of other crates include it by path.
//!
//! On Windows a private file is one that only the current account, the system
//! and the local administrators may use. The tools of the system set that up,
//! because the workspace forbids unsafe code.

// Every suite uses only a part of this.
#![allow(dead_code)]

use std::{
    fs,
    path::{Path, PathBuf},
};

pub use system::*;

/// Makes an empty temporary directory private and returns its real path. The
/// system temporary directory may itself sit behind a link.
pub fn private_root(directory: &Path) -> PathBuf {
    let path = real(directory);
    make_private(&path);
    path
}

/// The path without links or short names. Windows also adds a `\\?\` prefix,
/// which no operator types.
fn real(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap();
    match path.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        Some(plain) => plain.into(),
        None => path,
    }
}

/// Creates a private directory.
pub fn private_dir(path: &Path) {
    fs::create_dir(path).unwrap();
    make_private(path);
}

/// Writes a private file.
pub fn write_private(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::write(path, bytes).unwrap();
    make_private(path);
}

/// Removes a link, but not what it refers to.
pub fn unlink(link: &Path) {
    // Windows removes a junction like an empty directory.
    fs::remove_file(link)
        .or_else(|_| fs::remove_dir(link))
        .unwrap();
}

#[cfg(not(windows))]
mod system {
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        path::Path,
    };

    /// The permission bits, without following a link.
    pub fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    /// Sets the permission bits.
    pub fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Leaves a file or directory to the current account.
    pub fn make_private(path: &Path) {
        set_mode(path, if path.is_dir() { 0o700 } else { 0o600 });
    }

    /// Opens a file or directory to other accounts. Windows ignores `mode`.
    pub fn share(path: &Path, mode: u32) {
        set_mode(path, mode);
    }

    /// Checks files and directories that the store made.
    #[track_caller]
    pub fn assert_private(paths: &[&Path]) {
        for path in paths {
            let meta = fs::symlink_metadata(path).unwrap();
            if meta.is_dir() {
                assert_eq!(mode(path), 0o700, "{path:?}");
            } else {
                assert_eq!((mode(path), meta.nlink()), (0o600, 1), "{path:?}");
            }
        }
    }

    /// Tells a file from another one that later takes its name.
    pub fn identity(path: &Path) -> (u64, u64) {
        let meta = fs::symlink_metadata(path).unwrap();
        (meta.dev(), meta.ino())
    }

    /// Links to a file, which need not exist.
    pub fn link(target: &Path, link: &Path) {
        symlink(target, link).unwrap();
    }

    /// Links to a directory.
    pub fn link_dir(target: &Path, link: &Path) {
        symlink(target, link).unwrap();
    }
}

#[cfg(windows)]
mod system {
    use std::{
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        process::{Command, Output},
        sync::OnceLock,
        time::SystemTime,
    };

    // Security identifiers, because the names depend on the display language.
    /// Every account, even an anonymous one on some systems.
    pub const EVERYONE: &str = "*S-1-1-0";
    /// Every account that has signed in.
    pub const AUTHENTICATED: &str = "*S-1-5-11";
    /// Every ordinary local account.
    pub const USERS: &str = "*S-1-5-32-545";
    const ADMINISTRATORS: &str = "*S-1-5-32-544";
    const SYSTEM: &str = "*S-1-5-18";

    /// Prints who owns each path and every entry of its access list.
    const SHOW_ACCESS: &str = "
        $ErrorActionPreference = 'Stop'
        $sid = [Security.Principal.SecurityIdentifier]
        foreach ($path in $env:ZAM_TEST_PATHS.Split('|')) {
            if ([IO.Directory]::Exists($path)) {
                $acl = [IO.Directory]::GetAccessControl($path)
                'directory ' + $acl.GetOwner($sid).Value
            } else {
                $acl = [IO.File]::GetAccessControl($path)
                'file ' + $acl.GetOwner($sid).Value
            }
            foreach ($rule in $acl.GetAccessRules($true, $true, $sid)) {
                [string]$rule.AccessControlType + ' ' + $rule.IdentityReference.Value
            }
        }";

    /// A program of the system itself. A Unix-like shell may put its own
    /// `whoami` first in the search path.
    fn tool(name: &str) -> Command {
        let root = std::env::var_os("SystemRoot").expect("SystemRoot is set");
        Command::new(Path::new(&root).join("System32").join(name))
    }

    #[track_caller]
    fn succeed(command: &mut Command) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().unwrap();
        let shown = String::from_utf8_lossy(&stdout).into_owned();
        let errors = String::from_utf8_lossy(&stderr);
        assert!(status.success(), "{command:?}: {shown}{errors}");
        shown
    }

    /// The tools take a slash for the start of an option.
    fn backslashes(path: &Path) -> PathBuf {
        path.components().collect()
    }

    /// The security identifier of the current account.
    fn account() -> &'static str {
        static SID: OnceLock<String> = OnceLock::new();
        SID.get_or_init(|| {
            let shown = succeed(tool("whoami.exe").args(["/user", "/fo", "csv", "/nh"]));
            let sid = shown.split('"').find(|part| part.starts_with("S-1-"));
            format!("*{}", sid.expect("the current account has an identifier"))
        })
    }

    fn icacls(path: &Path, args: &[&str]) -> Command {
        let mut command = tool("icacls.exe");
        command.arg(backslashes(path)).args(args);
        command
    }

    /// Leaves a file or directory to the current account, the system and the
    /// local administrators.
    pub fn make_private(path: &Path) {
        let inherit = if path.is_dir() { "(OI)(CI)" } else { "" };
        let [own, system, administrators] =
            [account(), SYSTEM, ADMINISTRATORS].map(|sid| format!("{sid}:{inherit}F"));
        // What an elevated account creates belongs to the administrators.
        succeed(&mut icacls(path, &["/setowner", account()]));
        // Drops entries that `grant` added.
        succeed(&mut icacls(path, &["/reset"]));
        let only = ["/inheritance:r", "/grant:r", &own, &system, &administrators];
        succeed(&mut icacls(path, &only));
    }

    /// Lets every account read a file or directory. Only Unix has a mode.
    pub fn share(path: &Path, _mode: u32) {
        grant(path, EVERYONE, "(RX)");
    }

    /// Adds an entry to the access list, with rights as `icacls` spells them.
    pub fn grant(path: &Path, sid: &str, rights: &str) {
        succeed(&mut icacls(path, &["/grant", &format!("{sid}:{rights}")]));
    }

    /// Denies file reads through inheritance without changing directory access.
    pub fn deny_child_reads(path: &Path, sid: &str) {
        succeed(&mut icacls(path, &["/deny", &format!("{sid}:(OI)(IO)(R)")]));
    }

    /// Makes the administrators the owner. Fails unless this account is
    /// elevated, and then changes nothing.
    pub fn give_to_administrators(path: &Path) -> bool {
        let mut command = icacls(path, &["/setowner", ADMINISTRATORS]);
        command.output().unwrap().status.success()
    }

    /// Checks files and directories that the store made.
    #[track_caller]
    pub fn assert_private(paths: &[&Path]) {
        let mut joined = OsString::new();
        for path in paths {
            if !joined.is_empty() {
                // Not allowed in any file name.
                joined.push("|");
            }
            joined.push(backslashes(path));
        }
        let shown = succeed(
            tool(r"WindowsPowerShell\v1.0\powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", SHOW_ACCESS])
                .env("ZAM_TEST_PATHS", joined),
        );
        let trusted = [account(), SYSTEM, ADMINISTRATORS];
        let mut owners = 0;
        for line in shown.lines() {
            let (what, sid) = line.trim().split_once(' ').expect("a word and an account");
            let sid = format!("*{sid}");
            let private = match what {
                "directory" => sid == account(),
                "file" | "Allow" => trusted.contains(&sid.as_str()),
                // Takes access away.
                "Deny" => true,
                _ => false,
            };
            assert!(private, "{line} in {paths:?}:\n{shown}");
            owners += usize::from(matches!(what, "directory" | "file"));
        }
        assert_eq!(owners, paths.len(), "{shown}");
    }

    /// Tells a file from another one that later takes its name, unless that
    /// happens within seconds, when NTFS may reuse the creation time. Reading
    /// the file ID would need unsafe code.
    pub fn identity(path: &Path) -> SystemTime {
        fs::symlink_metadata(path).unwrap().created().unwrap()
    }

    /// Links to a file, which need not exist. Only some accounts may do that.
    /// For others this makes a junction to the directory of the file, so that
    /// `link` is a reparse point all the same.
    pub fn link(target: &Path, link: &Path) {
        if !mklink(&[], target, link) {
            link_dir(target.parent().unwrap(), link);
        }
    }

    /// Makes a junction, which every account may do.
    pub fn link_dir(target: &Path, link: &Path) {
        assert!(mklink(&["/J"], target, link), "no junction at {link:?}");
    }

    fn mklink(kind: &[&str], target: &Path, link: &Path) -> bool {
        let mut command = tool("cmd.exe");
        command.args(["/D", "/C", "mklink"]).args(kind);
        command.arg(backslashes(link)).arg(backslashes(target));
        command.output().unwrap().status.success() && link.is_symlink()
    }
}
