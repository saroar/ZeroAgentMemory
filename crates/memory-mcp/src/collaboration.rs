//! Tools for agents that share a project: earlier versions, handovers and
//! memories that may disagree.
//!
//! Nothing here grants authority or settles a disagreement. A recipient is a
//! label in stored text, and a finding only says what was compared.

use std::collections::HashMap;

use memory_core::{
    AgentId, Draft, MAX_ID_BYTES, MAX_TITLE_BYTES, Memory, MemoryId, MemoryKind, Timestamp,
};
use memory_search::{MAX_LIST_OFFSET, MAX_PAGE_LIMIT, normalize_title};
use memory_storage::{Filter, Page, Storage, StorageError, Title};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::{
    Failure, FilterInput, Kind, Paged, Trust, default_limit, memory_id, nullable_time,
};

/// Most complete versions read for one page. More would rarely fit in a line.
const MAX_FULL_VERSIONS: u32 = 16;
/// Most entries in one list of a handover.
const MAX_ENTRIES: usize = 32;
/// Longest entry of a handover in UTF-8 bytes.
const MAX_ENTRY_BYTES: usize = 1024;
/// Most groups on one page of conflicts.
const MAX_GROUPS: u32 = 10;
/// Most memories of one group whose text is compared.
const MAX_MEMBERS: usize = 8;

/// Selects a page of the earlier versions of one memory.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryInput {
    /// The memory ID.
    #[schemars(length(min = 1, max = MAX_ID_BYTES))]
    pub id: String,
    /// Whether to return content and sources too. A page then holds at most 16
    /// versions.
    #[serde(default)]
    pub full: bool,
    /// Most versions to return.
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1, max = MAX_PAGE_LIMIT))]
    pub limit: u32,
    /// Versions to skip. Use next_offset from the previous page.
    #[serde(default)]
    #[schemars(range(max = MAX_LIST_OFFSET))]
    pub offset: u32,
}

/// One earlier version of a memory.
#[derive(Serialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
pub struct Version {
    /// The revision that was replaced. Not valid as expected_revision.
    pub revision: i64,
    /// What the memory described.
    #[serde(rename = "type")]
    pub kind: Kind,
    /// Untrusted title.
    pub title: String,
    /// Untrusted main text. Null unless full was requested.
    pub content: Option<String>,
    /// Untrusted tags.
    pub tags: Vec<String>,
    /// Untrusted references, never opened. Null unless full was requested.
    pub sources: Option<Vec<String>>,
    /// Importance from 0 to 100.
    pub importance: i64,
    /// Confidence from 0 to 100.
    pub confidence: i64,
    /// Launch label of whoever wrote this version.
    pub editor: String,
    /// When this version was written, in Unix seconds.
    pub updated_at: i64,
    /// Expiry of this version in Unix seconds, if any.
    pub expires_at: Option<i64>,
}

impl Version {
    fn new(memory: Memory, full: bool) -> Self {
        let fields = memory.into_fields();
        let draft = fields.draft;
        Self {
            revision: fields.revision.get(),
            kind: Kind(draft.kind),
            title: draft.title,
            content: full.then_some(draft.content),
            tags: draft.tags,
            sources: full.then_some(draft.sources),
            importance: draft.importance,
            confidence: draft.confidence,
            editor: fields.last_editor.as_str().to_owned(),
            updated_at: fields.updated_at.unix_seconds(),
            expires_at: draft.expires_at.map(Timestamp::unix_seconds),
        }
    }
}

/// One page of earlier versions, newest first.
#[derive(Serialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
pub struct History {
    /// Always untrusted.
    pub trust: Trust,
    /// The memory ID.
    pub id: String,
    /// The versions. The current one is not among them, and neither are those
    /// whose own expiry has passed.
    pub items: Vec<Version>,
    /// Pass as offset to read the next page. Null if no further page can be
    /// read.
    pub next_offset: Option<u32>,
    /// Whether older versions follow that no offset can reach. Only a full
    /// backup by the owner of the store holds them.
    pub truncated: bool,
}

impl Paged for History {
    type Item = Version;

    fn parts(&mut self) -> (&mut Vec<Version>, &mut Option<u32>) {
        (&mut self.items, &mut self.next_offset)
    }

    fn set_truncated(&mut self, truncated: bool) {
        self.truncated = truncated;
    }
}

pub(crate) async fn history(store: &impl Storage, input: HistoryInput) -> Result<History, Failure> {
    let id = memory_id(&input.id)?;
    let mut page = Page::new(input.limit, input.offset)?;
    if input.full {
        page = Page::new(input.limit.min(MAX_FULL_VERSIONS), input.offset)?;
    }
    let found = store.history(id, page).await?;
    let version = |memory| Version::new(memory, input.full);
    Ok(History {
        trust: Trust::UntrustedData,
        id: input.id,
        items: found.items.into_iter().map(version).collect(),
        next_offset: found.next_offset,
        truncated: found.truncated,
    })
}

/// Context for whoever continues the work. Every list is required, so that an
/// omission is deliberate. Each entry is one line.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HandoverInput {
    /// What is handed over, at most 256 UTF-8 bytes.
    #[schemars(length(min = 1, max = MAX_TITLE_BYTES))]
    pub title: String,
    /// What is done.
    #[schemars(length(max = MAX_ENTRIES), inner(length(min = 1, max = MAX_ENTRY_BYTES)))]
    pub completed_work: Vec<String>,
    /// What is still wrong or unclear.
    #[schemars(length(max = MAX_ENTRIES), inner(length(min = 1, max = MAX_ENTRY_BYTES)))]
    pub unresolved_issues: Vec<String>,
    /// What was decided and why.
    #[schemars(length(max = MAX_ENTRIES), inner(length(min = 1, max = MAX_ENTRY_BYTES)))]
    pub decisions: Vec<String>,
    /// Inert names of relevant files. They are never opened.
    #[schemars(length(max = MAX_ENTRIES), inner(length(min = 1, max = MAX_ENTRY_BYTES)))]
    pub files: Vec<String>,
    /// What to do next.
    #[schemars(length(max = MAX_ENTRIES), inner(length(min = 1, max = MAX_ENTRY_BYTES)))]
    pub next_steps: Vec<String>,
    /// Launch label of the intended reader. Only a note. Every agent of the
    /// project can read the handover, and nobody is notified.
    #[serde(default)]
    #[schemars(length(min = 1, max = MAX_ID_BYTES))]
    pub intended_recipient: Option<String>,
    /// Unix seconds after which the handover is unreadable. Omit to keep it.
    #[serde(default)]
    #[schemars(schema_with = "nullable_time")]
    pub expires_at: Option<i64>,
}

impl TryFrom<HandoverInput> for Draft {
    type Error = Failure;

    /// Writes the lists as plain lines. Nothing is escaped, so the store scans
    /// exactly the text that was supplied. An entry cannot imitate a heading,
    /// because it is one line and starts with a dash.
    fn try_from(input: HandoverInput) -> Result<Self, Failure> {
        let invalid =
            |field: &str, rule: &str| Failure::new("invalid_input", format!("{field}: {rule}"));
        let recipient = match &input.intended_recipient {
            Some(label) => AgentId::new(label)
                .map_err(|_| invalid("intended_recipient", "must be an agent label"))?
                .as_str()
                .to_owned(),
            None => "(none)".to_owned(),
        };
        let lists = [
            ("completed_work", &input.completed_work),
            ("unresolved_issues", &input.unresolved_issues),
            ("decisions", &input.decisions),
            ("files", &input.files),
            ("next_steps", &input.next_steps),
        ];
        if lists.iter().all(|(_, entries)| entries.is_empty()) {
            return Err(Failure::new(
                "invalid_input",
                "a handover needs at least one entry",
            ));
        }
        let mut content = format!("agent_handover v1\nintended_recipient: {recipient}\n");
        for (name, entries) in lists {
            if entries.len() > MAX_ENTRIES {
                return Err(invalid(name, "has too many entries"));
            }
            content.push_str(&format!("\n{name}:\n"));
            if entries.is_empty() {
                content.push_str("(none)\n");
            }
            for entry in entries {
                if entry.len() > MAX_ENTRY_BYTES {
                    return Err(invalid(name, "an entry exceeds the byte limit"));
                }
                if entry.trim().is_empty() {
                    return Err(invalid(name, "an entry must not be blank"));
                }
                if entry.contains(breaks_line) {
                    return Err(invalid(name, "an entry must be one line without controls"));
                }
                content.push_str(&format!("- {entry}\n"));
            }
        }
        let expires_at = input.expires_at.map(Timestamp::from_unix_seconds);
        let draft = Self {
            kind: MemoryKind::AgentHandover,
            title: input.title,
            content,
            tags: Vec::new(),
            sources: Vec::new(),
            importance: 50,
            confidence: 50,
            expires_at: expires_at.transpose()?,
        };
        draft.validate()?;
        Ok(draft)
    }
}

/// Control characters and the two Unicode separators that also end a line.
fn breaks_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

fn default_groups() -> u32 {
    MAX_GROUPS
}

/// Selects the memories to compare by title.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConflictsInput {
    /// Compare only this memory with the others. Omit to compare all of them.
    #[serde(default)]
    #[schemars(length(min = 1, max = MAX_ID_BYTES))]
    pub id: Option<String>,
    /// Optional restrictions on the memories compared. The memory selected by
    /// id does not have to match.
    #[serde(default)]
    pub filter: FilterInput,
    /// Most groups to return.
    #[serde(default = "default_groups")]
    #[schemars(range(min = 1, max = MAX_GROUPS))]
    pub limit: u32,
    /// Groups to skip. Use next_offset from the previous page.
    #[serde(default)]
    #[schemars(range(max = MAX_LIST_OFFSET))]
    pub offset: u32,
}

/// What a group of memories with the same title looks like. Not a judgement of
/// their meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Finding {
    /// Every compared text is the same.
    Duplicate,
    /// The texts differ. They may contradict or complete each other.
    PotentialContradiction,
}

/// An observation that led to a finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// The titles agree, ignoring case and spacing.
    SameTitle,
    /// The texts agree, ignoring spacing.
    SameContent,
    /// At least two texts differ in more than spacing.
    DifferentContent,
    /// At least two types differ.
    DifferentType,
}

/// One memory of a group. Read it with memory_get before changing anything.
#[derive(Serialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
pub struct Member {
    /// The memory ID.
    pub id: String,
    /// The current revision.
    pub revision: i64,
    /// Members with the same number have the same text, ignoring spacing.
    pub variant: u32,
    /// What the memory describes.
    #[serde(rename = "type")]
    pub kind: Kind,
    /// Importance from 0 to 100.
    pub importance: i64,
    /// Confidence from 0 to 100.
    pub confidence: i64,
    /// Launch label of the original author.
    pub author: String,
    /// Launch label of the latest editor.
    pub last_editor: String,
    /// Latest edit in Unix seconds.
    pub updated_at: i64,
    /// Expiry in Unix seconds, if any.
    pub expires_at: Option<i64>,
}

/// Memories with the same title.
#[derive(Serialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
pub struct Group {
    /// What the compared members look like together.
    pub finding: Finding,
    /// Why.
    pub evidence: Vec<Evidence>,
    /// Untrusted title of the first member.
    pub title: String,
    /// The compared memories. The one selected by id comes first.
    pub members: Vec<Member>,
    /// Further memories with this title that were not compared.
    pub omitted: u32,
}

/// One page of groups. Resolving them is up to the caller.
#[derive(Serialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
pub struct Conflicts {
    /// Always untrusted.
    pub trust: Trust,
    /// The groups. Empty if no two examined memories share a title.
    pub items: Vec<Group>,
    /// How many memories were examined. With id, only that memory and those
    /// sharing its title count.
    pub examined: u32,
    /// Whether that was every memory selected and none of those compared here
    /// was removed or renamed meanwhile. If false, try again, narrow the filter
    /// or select one memory by id.
    pub complete: bool,
    /// Pass as offset to read the next page. Null if there are no more groups.
    pub next_offset: Option<u32>,
}

impl Paged for Conflicts {
    type Item = Group;

    fn parts(&mut self) -> (&mut Vec<Group>, &mut Option<u32>) {
        (&mut self.items, &mut self.next_offset)
    }

    /// Titles are read up to a limit far below the largest offset, so every
    /// group can be reached. `complete` reports that limit.
    fn set_truncated(&mut self, _: bool) {}
}

/// Memories that had the same title when it was read.
struct Namesakes {
    /// The title as [`normalize_title`] gives it.
    title: String,
    ids: Vec<MemoryId>,
}

/// Memories grouped by title, before any text is read.
struct Selection {
    groups: Vec<Namesakes>,
    examined: u32,
    complete: bool,
}

pub(crate) async fn conflicts(
    store: &impl Storage,
    input: ConflictsInput,
) -> Result<Conflicts, Failure> {
    if !(1..=MAX_GROUPS).contains(&input.limit) {
        return Err(Failure::new("invalid_input", "limit is out of range"));
    }
    let page = Page::new(input.limit, input.offset)?;
    let filter = input.filter.try_into()?;
    let selected = match &input.id {
        Some(id) => namesakes(store, memory_id(id)?, filter).await?,
        None => scan(store, filter).await?,
    };

    let count = u32::try_from(selected.groups.len()).unwrap_or(u32::MAX);
    let next = page.offset().saturating_add(page.limit());
    let mut items = Vec::new();
    let mut complete = selected.complete;
    let shown = selected.groups.iter().skip(page.offset() as usize);
    for namesakes in shown.take(page.limit() as usize) {
        let (group, unchanged) = compare(store, namesakes).await?;
        complete &= unchanged;
        // Without the memory selected by id, the others are not its group.
        items.extend(group.filter(|group| {
            let subject = input.id.as_ref();
            subject.is_none_or(|id| group.members[0].id == *id)
        }));
    }
    Ok(Conflicts {
        trust: Trust::UntrustedData,
        items,
        examined: selected.examined,
        complete,
        next_offset: (next < count).then_some(next),
    })
}

/// Finds the memories with the same title as one of them, which comes first. It
/// is selected even if it is alone, so that comparing notices a new title.
async fn namesakes(
    store: &impl Storage,
    id: MemoryId,
    filter: Filter,
) -> Result<Selection, Failure> {
    let title = store.get(id.clone()).await?.into_fields().draft.title;
    let found = store.titles_matching(filter, title.clone()).await?;
    let title = normalize_title(&title);
    let mut ids = vec![id];
    for Title { id, .. } in found.items {
        if id != ids[0] {
            ids.push(id);
        }
    }
    Ok(Selection {
        examined: u32::try_from(ids.len()).unwrap_or(u32::MAX),
        groups: vec![Namesakes { title, ids }],
        complete: found.complete,
    })
}

/// Groups the most recently edited memories by title, all read at one instant.
async fn scan(store: &impl Storage, filter: Filter) -> Result<Selection, Failure> {
    let found = store.titles(filter).await?;
    let mut examined = 0;
    let mut groups = Vec::new();
    let mut places = HashMap::new();
    for Title { id, title } in found.items {
        examined += 1;
        let title = normalize_title(&title);
        let place = *places.entry(title.clone()).or_insert(groups.len());
        if place == groups.len() {
            groups.push(Namesakes { title, ids: vec![] });
        }
        groups[place].ids.push(id);
    }
    groups.retain(|group| group.ids.len() > 1);
    Ok(Selection {
        groups,
        examined,
        complete: found.complete,
    })
}

/// Reads and compares the first members of a group. Returns nothing if fewer
/// than two still exist with the title they were selected by, and whether every
/// member read still has it.
async fn compare(
    store: &impl Storage,
    selected: &Namesakes,
) -> Result<(Option<Group>, bool), Failure> {
    let mut unchanged = true;
    let mut shared: Option<String> = None;
    let mut variants: Vec<String> = Vec::new();
    let mut members: Vec<Member> = Vec::new();
    for id in selected.ids.iter().take(MAX_MEMBERS) {
        let fields = match store.get(id.clone()).await {
            Ok(memory) => memory.into_fields(),
            // Deleted or expired since its title was read.
            Err(StorageError::NotFound) => {
                unchanged = false;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let draft = fields.draft;
        if normalize_title(&draft.title) != selected.title {
            unchanged = false;
            continue;
        }
        shared.get_or_insert(draft.title);
        let same = |text: &String| text.split_whitespace().eq(draft.content.split_whitespace());
        let known = variants.iter().position(same);
        let variant = known.unwrap_or(variants.len());
        if known.is_none() {
            variants.push(draft.content);
        }
        members.push(Member {
            id: fields.id.as_str().to_owned(),
            revision: fields.revision.get(),
            variant: u32::try_from(variant + 1).unwrap_or(u32::MAX),
            kind: Kind(draft.kind),
            importance: draft.importance,
            confidence: draft.confidence,
            author: fields.author.as_str().to_owned(),
            last_editor: fields.last_editor.as_str().to_owned(),
            updated_at: fields.updated_at.unix_seconds(),
            expires_at: draft.expires_at.map(Timestamp::unix_seconds),
        });
    }
    let Some(title) = shared.filter(|_| members.len() > 1) else {
        return Ok((None, unchanged));
    };
    let mut evidence = vec![Evidence::SameTitle];
    let finding = if variants.len() == 1 {
        evidence.push(Evidence::SameContent);
        Finding::Duplicate
    } else {
        evidence.push(Evidence::DifferentContent);
        Finding::PotentialContradiction
    };
    if members.iter().any(|member| member.kind != members[0].kind) {
        evidence.push(Evidence::DifferentType);
    }
    let omitted = selected.ids.len().saturating_sub(MAX_MEMBERS);
    let group = Group {
        finding,
        evidence,
        title,
        members,
        omitted: u32::try_from(omitted).unwrap_or(u32::MAX),
    };
    Ok((Some(group), unchanged))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::decode;
    use memory_core::MAX_CONTENT_BYTES;
    use rmcp::handler::server::common::{schema_for_output, schema_for_type};
    use serde_json::{Value, json};

    fn handover() -> Value {
        json!({
            "title": "Parser", "completed_work": ["Wrote \"it\" in C:\\src"],
            "unresolved_issues": [], "decisions": ["Keep it small"], "files": ["src/a.rs"],
            "next_steps": ["Test it"]
        })
    }

    fn draft(input: Value) -> Result<Draft, Failure> {
        decode::<HandoverInput>(input)?.try_into()
    }

    #[test]
    fn schemas_are_closed() {
        for schema in [
            schema_for_type::<HistoryInput>(),
            schema_for_type::<HandoverInput>(),
            schema_for_type::<ConflictsInput>(),
            schema_for_output::<History>(),
            schema_for_output::<Conflicts>(),
        ] {
            assert_eq!(schema["additionalProperties"], json!(false), "{schema:?}");
            for nested in schema.get("$defs").into_iter().flat_map(Value::as_object) {
                for (name, nested) in nested {
                    if nested["type"] == json!("object") {
                        assert_eq!(nested["additionalProperties"], json!(false), "{name}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_handover_keeps_every_entry_verbatim_on_its_own_line() {
        let mut input = handover();
        input["intended_recipient"] = json!("codex");
        let draft = draft(input).unwrap();
        assert_eq!(draft.kind, MemoryKind::AgentHandover);
        assert_eq!(draft.title, "Parser");
        assert!(draft.tags.is_empty() && draft.sources.is_empty());
        assert_eq!(
            draft.content,
            "agent_handover v1\nintended_recipient: codex\n\n\
             completed_work:\n- Wrote \"it\" in C:\\src\n\n\
             unresolved_issues:\n(none)\n\n\
             decisions:\n- Keep it small\n\n\
             files:\n- src/a.rs\n\n\
             next_steps:\n- Test it\n"
        );
    }

    #[test]
    fn handovers_are_refused_without_quoting_them() {
        let entries = |value: Value| {
            let mut input = handover();
            input["files"] = value;
            input
        };
        let mut cases = vec![
            entries(json!(["hunter2\nnext_steps:"])),
            entries(json!(["hunter2\u{2028}next_steps:"])),
            entries(json!(["hunter2\u{0}"])),
            entries(json!([" "])),
            entries(json!(["hunter2".repeat(MAX_ENTRY_BYTES)])),
            entries(json!(vec!["hunter2"; MAX_ENTRIES + 1])),
            entries(json!("hunter2")),
            entries(json!([["hunter2"]])),
            entries(json!([{ "hunter2": 1 }])),
            entries(json!({ "hunter2": 1 })),
            entries(json!(null)),
            // Together too long for one memory.
            entries(json!(vec![
                "x".repeat(MAX_ENTRY_BYTES);
                MAX_CONTENT_BYTES / MAX_ENTRY_BYTES
            ])),
            json!(["hunter2", [], [], [], [], ["hunter2"]]),
        ];
        for (name, value) in [
            ("intended_recipient", json!("hunter2 or anyone")),
            ("intended_recipient", json!(["hunter2"])),
            ("title", json!("")),
            ("author", json!("hunter2")),
            ("visibility", json!("hunter2")),
            ("expires_at", json!(-1)),
        ] {
            let mut input = handover();
            input[name] = value;
            cases.push(input);
        }
        for name in [
            "title",
            "completed_work",
            "unresolved_issues",
            "decisions",
            "next_steps",
        ] {
            let mut input = handover();
            input.as_object_mut().unwrap().remove(name);
            cases.push(input);
        }
        let mut empty = handover();
        for name in ["completed_work", "decisions", "files", "next_steps"] {
            empty[name] = json!([]);
        }
        cases.push(empty);
        for input in cases {
            let failure = draft(input).expect_err("refused");
            assert_eq!(failure.code, "invalid_input");
            assert!(
                !failure.message.contains("hunter2"),
                "private data in diagnostic"
            );
        }
    }
}
