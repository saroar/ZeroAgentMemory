//! Validated memory records and deterministic revision transitions.
//!
//! The crate performs no I/O. The caller supplies the trusted scope, author or
//! editor provenance, clock reading and opaque record ID. Transitions borrow a
//! [`Memory`] and return a new one, so a failed transition changes nothing.
//!
//! Validation covers shape, size and consistency only. **It does not detect
//! secrets.** Scan [`Draft::text_fields`] with a separate policy before
//! persisting a draft. Source references are inert text and are never opened.
//!
//! Errors carry no supplied values, and `Debug` output for records, drafts,
//! identifiers, timestamps and revisions omits their contents.

use std::{error, fmt, str::FromStr};

/// Maximum identifier length in bytes.
pub const MAX_ID_BYTES: usize = 64;
/// Maximum title length in UTF-8 bytes.
pub const MAX_TITLE_BYTES: usize = 256;
/// Maximum content length in UTF-8 bytes.
pub const MAX_CONTENT_BYTES: usize = 16_384;
/// Maximum number of tags.
pub const MAX_TAGS: usize = 16;
/// Maximum length of one tag in UTF-8 bytes.
pub const MAX_TAG_BYTES: usize = 64;
/// Maximum number of source references.
pub const MAX_SOURCES: usize = 16;
/// Maximum length of one source reference in UTF-8 bytes.
pub const MAX_SOURCE_BYTES: usize = 512;
/// Maximum importance or confidence.
pub const MAX_SCORE: i64 = 100;
/// Largest integer that JSON consumers can represent exactly, 2^53 - 1.
pub const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

macro_rules! opaque_debug {
    ($($name:ident),+ $(,)?) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    )+};
}

opaque_debug!(
    WorkspaceId,
    ProjectId,
    MemoryId,
    AgentId,
    Timestamp,
    Revision,
    Draft,
    MemoryFields,
    Memory,
);

/// Why an operation was refused. Never contains a supplied value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Error {
    /// An identifier is empty, too long or uses a forbidden character.
    InvalidIdentifier,
    /// A timestamp is outside `0..=MAX_SAFE_INTEGER`.
    InvalidTimestamp,
    /// A revision is outside `1..=MAX_SAFE_INTEGER`.
    InvalidRevision,
    /// A memory type name is not recognized.
    UnknownKind,
    /// A visibility other than project was requested.
    UnsupportedVisibility,
    /// A draft field failed validation.
    InvalidField {
        /// The field that failed.
        field: Field,
        /// The rule it broke.
        reason: Reason,
    },
    /// Stored provenance, times and revision contradict each other.
    InconsistentMetadata,
    /// The record is absent, expired or outside the granted scope.
    NotFound,
    /// The expected revision is not current. Read the record again.
    Conflict,
    /// The record has reached the largest supported revision.
    RevisionLimit,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidIdentifier => "invalid identifier",
            Self::InvalidTimestamp => "timestamp out of range",
            Self::InvalidRevision => "revision out of range",
            Self::UnknownKind => "unknown memory type",
            Self::UnsupportedVisibility => "unsupported visibility",
            Self::InvalidField { field, reason } => return write!(f, "{field} {reason}"),
            Self::InconsistentMetadata => "inconsistent record metadata",
            Self::NotFound => "memory not found",
            Self::Conflict => "revision conflict",
            Self::RevisionLimit => "revision limit reached",
        };
        f.write_str(message)
    }
}

impl error::Error for Error {}

/// A draft field named by an error or a scan result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    /// The title.
    Title,
    /// The main text.
    Content,
    /// Any tag, or the tag list.
    Tags,
    /// Any source reference, or the source list.
    Sources,
    /// The importance score.
    Importance,
    /// The confidence score.
    Confidence,
    /// The expiry time.
    Expiry,
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Title => "title",
            Self::Content => "content",
            Self::Tags => "tags",
            Self::Sources => "sources",
            Self::Importance => "importance",
            Self::Confidence => "confidence",
            Self::Expiry => "expiry",
        })
    }
}

/// The validation rule a field broke.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// Empty or only whitespace.
    Blank,
    /// Longer than the byte limit.
    TooLong,
    /// Contains a NUL character.
    ContainsNul,
    /// Contains a control character, such as a newline or tab.
    ContainsControl,
    /// Starts or ends with whitespace.
    OuterWhitespace,
    /// Repeats an earlier entry.
    Duplicate,
    /// Has too many entries.
    TooMany,
    /// Outside the permitted integer range.
    OutOfRange,
    /// At or before the record's latest edit or access.
    NotInFuture,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Blank => "must not be blank",
            Self::TooLong => "exceeds the byte limit",
            Self::ContainsNul => "contains a NUL character",
            Self::ContainsControl => "contains a control character",
            Self::OuterWhitespace => "has leading or trailing whitespace",
            Self::Duplicate => "contains a duplicate",
            Self::TooMany => "has too many entries",
            Self::OutOfRange => "is out of range",
            Self::NotInFuture => "must be later than the latest edit and access",
        })
    }
}

macro_rules! identifier {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        ///
        /// Starts with an ASCII letter or digit, continues with ASCII letters,
        /// digits, `_` or `-`, and is at most [`MAX_ID_BYTES`] long.
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// Validates and copies an identifier.
            pub fn new(value: &str) -> Result<Self, Error> {
                let valid = value.len() <= MAX_ID_BYTES
                    && value.starts_with(|c: char| c.is_ascii_alphanumeric())
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
                if valid {
                    Ok(Self(value.to_owned()))
                } else {
                    Err(Error::InvalidIdentifier)
                }
            }

            /// Returns the identifier text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    )+};
}

identifier! {
    /// A workspace granted by the launcher.
    WorkspaceId,
    /// A project granted by the launcher.
    ProjectId,
    /// An opaque record ID generated by the caller.
    MemoryId,
    /// A trusted provenance label for an author or editor.
    AgentId,
}

/// The workspace and project a trusted launcher granted.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    /// The granted workspace.
    pub workspace: WorkspaceId,
    /// The granted project.
    pub project: ProjectId,
}

/// Whole Unix seconds in UTC, within `0..=MAX_SAFE_INTEGER`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    /// Validates Unix seconds.
    pub fn from_unix_seconds(seconds: i64) -> Result<Self, Error> {
        if (0..=MAX_SAFE_INTEGER).contains(&seconds) {
            Ok(Self(seconds))
        } else {
            Err(Error::InvalidTimestamp)
        }
    }

    /// Returns Unix seconds.
    pub fn unix_seconds(self) -> i64 {
        self.0
    }
}

/// A positive edit counter, within `1..=MAX_SAFE_INTEGER`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(i64);

impl Revision {
    /// The revision of a newly created record.
    pub const FIRST: Self = Self(1);

    /// Validates a revision number.
    pub fn new(value: i64) -> Result<Self, Error> {
        if (1..=MAX_SAFE_INTEGER).contains(&value) {
            Ok(Self(value))
        } else {
            Err(Error::InvalidRevision)
        }
    }

    /// Returns the revision number.
    pub fn get(self) -> i64 {
        self.0
    }

    fn next(self) -> Result<Self, Error> {
        Self::new(self.0 + 1).map_err(|_| Error::RevisionLimit)
    }
}

/// What a memory describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryKind {
    /// A decision about system structure.
    ArchitecturalDecision,
    /// An agreed project practice.
    ProjectConvention,
    /// A newly found defect.
    BugDiscovery,
    /// How a defect was fixed.
    BugResolution,
    /// A decision about how something was built.
    ImplementationDecision,
    /// An approach that did not work.
    FailedApproach,
    /// The outcome of a test.
    TestingResult,
    /// Technical reference material.
    TechnicalDocumentation,
    /// A preference stated by the user.
    UserPreference,
    /// The state of ongoing work.
    TaskProgress,
    /// Something learned through research.
    ResearchFinding,
    /// Context passed between agents.
    AgentHandover,
    /// Any other project knowledge.
    GeneralProjectKnowledge,
}

impl MemoryKind {
    /// Every supported type.
    pub const ALL: [Self; 13] = [
        Self::ArchitecturalDecision,
        Self::ProjectConvention,
        Self::BugDiscovery,
        Self::BugResolution,
        Self::ImplementationDecision,
        Self::FailedApproach,
        Self::TestingResult,
        Self::TechnicalDocumentation,
        Self::UserPreference,
        Self::TaskProgress,
        Self::ResearchFinding,
        Self::AgentHandover,
        Self::GeneralProjectKnowledge,
    ];

    /// Returns the stable name used for storage. Parse it with [`FromStr`].
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ArchitecturalDecision => "architectural_decision",
            Self::ProjectConvention => "project_convention",
            Self::BugDiscovery => "bug_discovery",
            Self::BugResolution => "bug_resolution",
            Self::ImplementationDecision => "implementation_decision",
            Self::FailedApproach => "failed_approach",
            Self::TestingResult => "testing_result",
            Self::TechnicalDocumentation => "technical_documentation",
            Self::UserPreference => "user_preference",
            Self::TaskProgress => "task_progress",
            Self::ResearchFinding => "research_finding",
            Self::AgentHandover => "agent_handover",
            Self::GeneralProjectKnowledge => "general_project_knowledge",
        }
    }
}

impl FromStr for MemoryKind {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self, Error> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == name)
            .ok_or(Error::UnknownKind)
    }
}

/// Who can read a memory. Only project sharing is supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Visibility {
    /// Every caller granted the project.
    Project,
}

impl Visibility {
    /// Returns the stable name used for storage. Parse it with [`FromStr`].
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
        }
    }
}

impl FromStr for Visibility {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self, Error> {
        if name == Self::Project.as_str() {
            Ok(Self::Project)
        } else {
            Err(Error::UnsupportedVisibility)
        }
    }
}

/// The complete set of editable fields.
///
/// A draft is untrusted input. An edit replaces all of it, so start from a
/// clone of the current draft to change a single field.
#[derive(Clone, PartialEq, Eq)]
pub struct Draft {
    /// What the memory describes.
    pub kind: MemoryKind,
    /// A short title, at most [`MAX_TITLE_BYTES`].
    pub title: String,
    /// The main text, at most [`MAX_CONTENT_BYTES`].
    pub content: String,
    /// Up to [`MAX_TAGS`] distinct tags without control characters. Comparison is
    /// exact and case-sensitive.
    pub tags: Vec<String>,
    /// Up to [`MAX_SOURCES`] inert references.
    pub sources: Vec<String>,
    /// Importance from 0 to [`MAX_SCORE`].
    pub importance: i64,
    /// Confidence from 0 to [`MAX_SCORE`].
    pub confidence: i64,
    /// When the memory stops being readable, if ever.
    pub expires_at: Option<Timestamp>,
}

impl Draft {
    /// Checks every rule that does not depend on the clock.
    ///
    /// This does not detect secrets. Expiry is checked against the record's
    /// times when a [`Memory`] is created, edited or rehydrated.
    pub fn validate(&self) -> Result<(), Error> {
        check_text(Field::Title, &self.title, MAX_TITLE_BYTES)?;
        check_text(Field::Content, &self.content, MAX_CONTENT_BYTES)?;

        check(self.tags.len() <= MAX_TAGS, Field::Tags, Reason::TooMany)?;
        for (index, tag) in self.tags.iter().enumerate() {
            check_text(Field::Tags, tag, MAX_TAG_BYTES)?;
            check(tag.trim() == tag, Field::Tags, Reason::OuterWhitespace)?;
            // Tags are indexed as JSON, where an escape would join the next word.
            let control = tag.contains(char::is_control);
            check(!control, Field::Tags, Reason::ContainsControl)?;
            let repeated = self.tags[..index].contains(tag);
            check(!repeated, Field::Tags, Reason::Duplicate)?;
        }

        let few_sources = self.sources.len() <= MAX_SOURCES;
        check(few_sources, Field::Sources, Reason::TooMany)?;
        for source in &self.sources {
            check_text(Field::Sources, source, MAX_SOURCE_BYTES)?;
        }

        for (field, score) in [
            (Field::Importance, self.importance),
            (Field::Confidence, self.confidence),
        ] {
            check((0..=MAX_SCORE).contains(&score), field, Reason::OutOfRange)?;
        }
        Ok(())
    }

    /// Yields all caller-supplied text, including each tag and source.
    pub fn text_fields(&self) -> impl Iterator<Item = (Field, &str)> {
        // Exhaustive so that a new field cannot silently escape scanning.
        let Self {
            kind: _,
            title,
            content,
            tags,
            sources,
            importance: _,
            confidence: _,
            expires_at: _,
        } = self;
        let tags = tags.iter().map(|tag| (Field::Tags, tag.as_str()));
        let sources = sources.iter().map(|text| (Field::Sources, text.as_str()));
        [
            (Field::Title, title.as_str()),
            (Field::Content, content.as_str()),
        ]
        .into_iter()
        .chain(tags)
        .chain(sources)
    }
}

fn check(valid: bool, field: Field, reason: Reason) -> Result<(), Error> {
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidField { field, reason })
    }
}

fn check_text(field: Field, text: &str, max_bytes: usize) -> Result<(), Error> {
    check(text.len() <= max_bytes, field, Reason::TooLong)?;
    check(!text.trim().is_empty(), field, Reason::Blank)?;
    check(!text.contains('\0'), field, Reason::ContainsNul)
}

/// Every persisted field of a record.
///
/// Storage reads these through [`Memory::fields`] and turns them back into a
/// record with [`Memory::rehydrate`]. Holding this type proves nothing about
/// validity. Only [`Memory`] does.
#[derive(Clone, PartialEq, Eq)]
pub struct MemoryFields {
    /// The immutable record ID.
    pub id: MemoryId,
    /// The immutable workspace and project.
    pub scope: Scope,
    /// Who can read the record.
    pub visibility: Visibility,
    /// The immutable original author.
    pub author: AgentId,
    /// The immutable creation time.
    pub created_at: Timestamp,
    /// Who made the latest edit, initially the author.
    pub last_editor: AgentId,
    /// The time of the latest edit, initially the creation time.
    pub updated_at: Timestamp,
    /// The time of the latest recorded access, initially the creation time.
    pub accessed_at: Timestamp,
    /// The edit counter.
    pub revision: Revision,
    /// The editable fields.
    pub draft: Draft,
}

/// A record whose fields have been validated together.
#[derive(Clone, PartialEq, Eq)]
pub struct Memory(MemoryFields);

impl Memory {
    /// Creates revision 1. Does not detect secrets.
    pub fn create(
        id: MemoryId,
        scope: Scope,
        author: AgentId,
        now: Timestamp,
        draft: Draft,
    ) -> Result<Self, Error> {
        Self::rehydrate(MemoryFields {
            id,
            scope,
            visibility: Visibility::Project,
            last_editor: author.clone(),
            author,
            created_at: now,
            updated_at: now,
            accessed_at: now,
            revision: Revision::FIRST,
            draft,
        })
    }

    /// Rebuilds a record from stored fields, preserving all metadata.
    ///
    /// Expired records load successfully so that maintenance can inspect them.
    /// Callers that serve reads must still use [`Memory::access`] or
    /// [`Memory::check_readable`].
    pub fn rehydrate(fields: MemoryFields) -> Result<Self, Error> {
        fields.draft.validate()?;

        let ordered =
            fields.created_at <= fields.updated_at && fields.created_at <= fields.accessed_at;
        let unedited =
            fields.updated_at == fields.created_at && fields.last_editor == fields.author;
        if !ordered || (fields.revision == Revision::FIRST && !unedited) {
            return Err(Error::InconsistentMetadata);
        }

        let latest = fields.updated_at.max(fields.accessed_at);
        let live = fields.draft.expires_at.is_none_or(|expiry| expiry > latest);
        check(live, Field::Expiry, Reason::NotInFuture)?;
        Ok(Self(fields))
    }

    /// Returns every field for reading or storage.
    pub fn fields(&self) -> &MemoryFields {
        &self.0
    }

    /// Consumes the record and returns its fields.
    pub fn into_fields(self) -> MemoryFields {
        self.0
    }

    /// Returns [`Error::NotFound`] if the scope differs or `now >= expires_at`.
    ///
    /// The two cases are indistinguishable to the caller.
    pub fn check_readable(&self, scope: &Scope, now: Timestamp) -> Result<(), Error> {
        let expired = self.0.draft.expires_at.is_some_and(|expiry| now >= expiry);
        if self.0.scope != *scope || expired {
            Err(Error::NotFound)
        } else {
            Ok(())
        }
    }

    /// Records a read without changing the revision or edit time.
    pub fn access(&self, scope: &Scope, now: Timestamp) -> Result<Self, Error> {
        self.check_readable(scope, now)?;
        let mut fields = self.0.clone();
        fields.accessed_at = self.effective_time(now);
        Self::rehydrate(fields)
    }

    /// Replaces the draft and advances the revision, even if nothing differs.
    ///
    /// Checks readability first, then the expected revision, then the complete
    /// new record. If the clock moved backwards, the edit takes the latest time
    /// already on the record. A new expiry must be later than that time. Does
    /// not detect secrets.
    pub fn edit(
        &self,
        scope: &Scope,
        expected: Revision,
        editor: AgentId,
        now: Timestamp,
        draft: Draft,
    ) -> Result<Self, Error> {
        self.check_current(scope, expected, now)?;
        Self::rehydrate(MemoryFields {
            id: self.0.id.clone(),
            scope: self.0.scope.clone(),
            visibility: self.0.visibility,
            author: self.0.author.clone(),
            created_at: self.0.created_at,
            last_editor: editor,
            updated_at: self.effective_time(now),
            accessed_at: self.0.accessed_at,
            revision: self.0.revision.next()?,
            draft,
        })
    }

    /// Checks that this record may be permanently purged.
    ///
    /// An expired record returns [`Error::NotFound`], like any other operation.
    /// This is a logical guard. The caller must establish the authority to
    /// delete, and the store must repeat the conditions in its transaction.
    pub fn check_purge(
        &self,
        scope: &Scope,
        expected: Revision,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.check_current(scope, expected, now)
    }

    fn check_current(
        &self,
        scope: &Scope,
        expected: Revision,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.check_readable(scope, now)?;
        if self.0.revision == expected {
            Ok(())
        } else {
            Err(Error::Conflict)
        }
    }

    /// The clock reading, or the latest recorded time if the clock went back.
    fn effective_time(&self, now: Timestamp) -> Timestamp {
        now.max(self.0.updated_at).max(self.0.accessed_at)
    }
}
