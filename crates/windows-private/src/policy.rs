//! Parse Windows ACLs without following pointers. The wire-format checks and
//! access decisions also run in the test suite on non-Windows build hosts.
#![forbid(unsafe_code)]

use std::fmt;

const HEADER: usize = 8;
const OBJECT_INHERIT: u8 = 0x01;
const INHERIT_ONLY: u8 = 0x08;

#[cfg(windows)]
const _: () = {
    use windows_sys::Win32::Security::{ACL, INHERIT_ONLY_ACE, OBJECT_INHERIT_ACE};
    assert!(HEADER == size_of::<ACL>());
    assert!(OBJECT_INHERIT as u32 == OBJECT_INHERIT_ACE);
    assert!(INHERIT_ONLY as u32 == INHERIT_ONLY_ACE);
};

// Accounts below S-1-5, the authority of Windows itself.
const SYSTEM: &[u32] = &[18];
const ADMINISTRATORS: &[u32] = &[32, 544];
const TRUSTED_INSTALLER: &[u32] = &[
    80, 956008885, 3418522649, 1831038044, 1853292631, 2271478464,
];

// The two plain kinds of entry. Others carry conditions or object types.
const ALLOWED: u8 = 0;
const DENIED: u8 = 1;

/// The owner and every entry of an access list.
pub(crate) struct Access {
    owner: Sid,
    entries: Vec<Entry>,
}

struct Entry {
    allows: bool,
    flags: u8,
    rights: u32,
    sid: Sid,
}

impl Access {
    /// Fails unless every entry fits and simply allows or denies.
    pub(crate) fn parse(owner: &[u8], dacl: &[u8], specific: fn(u32) -> u32) -> Option<Self> {
        if !matches!(dacl.first(), Some(2 | 4)) || usize::from(word(dacl, 2)?) < dacl.len() {
            return None;
        }
        let count = word(dacl, 4)?;
        let mut rest = dacl.get(HEADER..)?;
        let entries = (0..count).map(|_| {
            let size = usize::from(word(rest, 2)?);
            if size < 16 || size % 4 != 0 {
                return None;
            }
            let (entry, tail) = rest.split_at_checked(size)?;
            rest = tail;
            let allows = match *entry.first()? {
                ALLOWED => true,
                DENIED => false,
                _ => return None,
            };
            Some(Entry {
                allows,
                flags: *entry.get(1)?,
                rights: specific(u32::from_le_bytes(*entry.get(4..)?.first_chunk()?)),
                sid: Sid::parse(entry.get(8..)?)?,
            })
        });
        let entries = entries.collect::<Option<_>>()?;
        // The adapter supplied exactly AclBytesInUse, excluding spare space.
        if !rest.is_empty() {
            return None;
        }
        Some(Self {
            entries,
            owner: Sid::parse(owner)?,
        })
    }

    /// Whether nobody else gets in, now or through what files here inherit. This
    /// does not judge entries that deny, see `may_deny_files`.
    pub(crate) fn is_private(
        &self,
        user: &Sid,
        directory: bool,
        elevated: bool,
        file_rights: u32,
    ) -> bool {
        let trusted = |sid: &Sid| sid == user || sid.is(SYSTEM) || sid.is(ADMINISTRATORS);
        // What an elevated account creates may belong to the administrators.
        let owned =
            self.owner == *user || (elevated && !directory && self.owner.is(ADMINISTRATORS));
        let mut entries = self.entries.iter();
        owned
            && entries.all(|entry| !entry.allows || trusted(&entry.sid))
            && (!directory || self.passes_to_files(user, file_rights))
    }

    /// Whether files that `SQLite` creates here inherit all rights for the user.
    /// With no entry to inherit they would get the default list of the token
    /// instead, which may admit others.
    fn passes_to_files(&self, user: &Sid, file_rights: u32) -> bool {
        let mut rights = 0;
        for entry in &self.entries {
            if entry.allows && entry.flags & OBJECT_INHERIT != 0 && entry.sid == *user {
                rights |= entry.rights;
            }
        }
        rights & file_rights == file_rights
    }

    /// Whether files created here inherit an entry that denies any of these
    /// rights. Only the system knows if that entry concerns this process.
    pub(crate) fn may_deny_files(&self, file_rights: u32) -> bool {
        self.entries.iter().any(|entry| {
            !entry.allows && entry.flags & OBJECT_INHERIT != 0 && entry.rights & file_rights != 0
        })
    }

    /// Whether others can only pass through. An entry that is only inherited has
    /// no effect here, and whatever inherits it on the path is checked itself.
    pub(crate) fn protects_path(&self, user: &Sid, pass_through: u32) -> bool {
        let trusted = |sid: &Sid| {
            sid == user || sid.is(SYSTEM) || sid.is(ADMINISTRATORS) || sid.is(TRUSTED_INSTALLER)
        };
        trusted(&self.owner)
            && self.entries.iter().all(|entry| {
                !entry.allows
                    || entry.flags & INHERIT_ONLY != 0
                    || trusted(&entry.sid)
                    || entry.rights & !pass_through == 0
            })
    }
}

/// A security identifier.
#[derive(PartialEq, Eq)]
pub(crate) struct Sid {
    authority: u32,
    parts: Vec<u32>,
}

impl Sid {
    /// Ignores what follows the identifier. Authorities have 48 bits, but none
    /// that is in use needs more than 32.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let [1, count, 0, 0, a, b, c, d, parts @ ..] = bytes else {
            return None;
        };
        if *count > 15 {
            return None;
        }
        let (parts, _) = parts.get(..4 * usize::from(*count))?.as_chunks::<4>();
        Some(Self {
            authority: u32::from_be_bytes([*a, *b, *c, *d]),
            parts: parts.iter().map(|part| u32::from_le_bytes(*part)).collect(),
        })
    }

    /// Whether this is `S-1-5` followed by these parts.
    fn is(&self, parts: &[u32]) -> bool {
        self.authority == 5 && self.parts == parts
    }
}

impl fmt::Display for Sid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "S-1-{}", self.authority)?;
        self.parts.iter().try_for_each(|part| write!(f, "-{part}"))
    }
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &[u32] = &[21, 1001];
    const OTHER: &[u32] = &[21, 1002];
    const READ: u32 = 1;
    const WRITE: u32 = 2;
    const DELETE: u32 = 0x10000;
    const USE: u32 = READ | WRITE | DELETE;

    fn sid(parts: &[u32]) -> Vec<u8> {
        let mut bytes = vec![1, parts.len() as u8, 0, 0, 0, 0, 0, 5];
        bytes.extend(parts.iter().flat_map(|part| part.to_le_bytes()));
        bytes
    }

    fn user() -> Sid {
        Sid::parse(&sid(USER)).unwrap()
    }

    fn acl(entries: &[(&[u32], u8, u32)]) -> Vec<u8> {
        let mut bytes = vec![2, 0, 0, 0, entries.len() as u8, 0, 0, 0];
        for &(parts, flags, mask) in entries {
            let trust = sid(parts);
            bytes.extend([ALLOWED, flags, (8 + trust.len()) as u8, 0]);
            bytes.extend(mask.to_le_bytes());
            bytes.extend(trust);
        }
        let size = (bytes.len() as u16).to_le_bytes();
        bytes[2..4].copy_from_slice(&size);
        bytes
    }

    fn policy(owner: &[u32], entries: &[(&[u32], u8, u32)]) -> Access {
        Access::parse(&sid(owner), &acl(entries), std::convert::identity).unwrap()
    }

    #[test]
    fn sid_round_trip_and_bounds() {
        assert_eq!(user().to_string(), "S-1-5-21-1001");
        assert!(Sid::parse(&sid(&[0; 16])).is_none());
        let mut forged = sid(ADMINISTRATORS);
        forged[7] = 4;
        assert!(!Sid::parse(&forged).unwrap().is(ADMINISTRATORS));
    }

    #[test]
    fn private_children_must_inherit_working_grants() {
        let grant = (USER, OBJECT_INHERIT, USE);
        let valid = [grant, (SYSTEM, 3, USE), (ADMINISTRATORS, 3, USE)];
        assert!(policy(USER, &valid).is_private(&user(), true, false, USE));
        assert!(policy(ADMINISTRATORS, &valid).is_private(&user(), false, true, USE));
        assert!(!policy(ADMINISTRATORS, &valid).is_private(&user(), true, true, USE));
        assert!(!policy(OTHER, &valid).is_private(&user(), false, true, USE));
        assert!(!policy(USER, &[(USER, 0, USE)]).is_private(&user(), true, true, USE));
        assert!(!policy(USER, &[(USER, 3, READ)]).is_private(&user(), true, true, USE));
        for flags in [0, OBJECT_INHERIT | INHERIT_ONLY, 0x10] {
            let rules = policy(USER, &[grant, (OTHER, flags, READ)]);
            assert!(!rules.is_private(&user(), true, true, USE));
            assert!(!rules.is_private(&user(), false, true, USE));
        }
    }

    #[test]
    fn administrators_own_files_only_when_elevated() {
        let grant = [(USER, OBJECT_INHERIT, USE)];
        let shared = policy(ADMINISTRATORS, &grant);
        assert!(shared.is_private(&user(), false, true, USE));
        assert!(!shared.is_private(&user(), false, false, USE));
        for elevated in [false, true] {
            assert!(!shared.is_private(&user(), true, elevated, USE));
            for directory in [false, true] {
                assert!(policy(USER, &grant).is_private(&user(), directory, elevated, USE));
                assert!(!policy(OTHER, &grant).is_private(&user(), directory, elevated, USE));
            }
        }
    }

    /// Like `policy` for a directory of the user, but the first entry denies.
    fn denying(entries: &[(&[u32], u8, u32)]) -> Access {
        let mut bytes = acl(entries);
        bytes[HEADER] = DENIED;
        Access::parse(&sid(USER), &bytes, std::convert::identity).unwrap()
    }

    #[test]
    fn only_relevant_inherited_denies_need_the_system() {
        const GUESTS: &[u32] = &[32, 546];
        let grant = (USER, OBJECT_INHERIT, USE);
        for (flags, rights, relevant) in [
            (OBJECT_INHERIT, READ, true),
            (OBJECT_INHERIT | INHERIT_ONLY, USE, true),
            (OBJECT_INHERIT, 0x40, false),
            (0, USE, false),
            (0x02, USE, false),
        ] {
            for account in [GUESTS, OTHER, USER] {
                let rules = denying(&[(account, flags, rights), grant]);
                assert!(rules.is_private(&user(), true, false, USE));
                assert_eq!(rules.may_deny_files(USE), relevant);
            }
        }
        assert!(!policy(USER, &[grant]).may_deny_files(USE));
    }

    #[test]
    fn denies_neither_grant_rights_nor_excuse_others() {
        let grant = (USER, OBJECT_INHERIT, USE);
        assert!(!denying(&[grant]).is_private(&user(), true, false, USE));
        let rules = denying(&[(OTHER, OBJECT_INHERIT, USE), grant, (OTHER, 0, READ)]);
        assert!(!rules.is_private(&user(), true, false, USE));
    }

    #[test]
    fn ancestors_allow_traversal_but_refuse_tampering() {
        for owner in [USER, SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER] {
            let safe = [(OTHER, 0, READ), (OTHER, INHERIT_ONLY, USE)];
            assert!(policy(owner, &safe).protects_path(&user(), READ));
            for danger in [WRITE, DELETE, 0x40, 0x40000, 0x80000] {
                assert!(!policy(owner, &[(OTHER, 0, danger)]).protects_path(&user(), READ));
            }
        }
        assert!(!policy(OTHER, &[]).protects_path(&user(), READ));
    }

    #[test]
    fn corrupt_or_unknown_entries_never_grant_access() {
        let mut bytes = acl(&[(USER, 3, USE), (OTHER, 3, USE)]);
        let parse = |v: &[u8]| Access::parse(&sid(USER), v, std::convert::identity);
        for end in 0..bytes.len() {
            assert!(parse(&bytes[..end]).is_none());
        }
        bytes[4] = 1;
        assert!(parse(&bytes).is_none());
        bytes[4] = 2;
        bytes[8] = DENIED;
        assert!(!parse(&bytes).unwrap().is_private(&user(), true, true, USE));
        bytes[8] = 9;
        assert!(parse(&bytes).is_none());
        bytes[8] = ALLOWED;
        bytes[10] = 0;
        assert!(parse(&bytes).is_none());
    }
}
