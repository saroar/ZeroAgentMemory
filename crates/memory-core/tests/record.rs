//! Behavior of validated records through the public API.

use memory_core::{
    AgentId, Draft, Error, Field, MAX_CONTENT_BYTES, MAX_ID_BYTES, MAX_SAFE_INTEGER,
    MAX_SOURCE_BYTES, MAX_SOURCES, MAX_TAG_BYTES, MAX_TAGS, MAX_TITLE_BYTES, Memory, MemoryFields,
    MemoryId, MemoryKind, ProjectId, Reason, Revision, Scope, Timestamp, Visibility, WorkspaceId,
};

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds).unwrap()
}

fn rev(value: i64) -> Revision {
    Revision::new(value).unwrap()
}

fn agent(name: &str) -> AgentId {
    AgentId::new(name).unwrap()
}

fn scope(workspace: &str, project: &str) -> Scope {
    Scope {
        workspace: WorkspaceId::new(workspace).unwrap(),
        project: ProjectId::new(project).unwrap(),
    }
}

fn home() -> Scope {
    scope("workspace", "project")
}

fn draft() -> Draft {
    Draft {
        kind: MemoryKind::ArchitecturalDecision,
        title: "Use one store per project".into(),
        content: "Separate files simplify audit.\nRevisit after measurements.".into(),
        tags: vec!["storage".into(), "sqlite".into()],
        sources: vec!["ARCHITECTURE.md".into()],
        importance: 80,
        confidence: 90,
        expires_at: None,
    }
}

fn create(now: i64, draft: Draft) -> Result<Memory, Error> {
    let id = MemoryId::new("memory-1").unwrap();
    Memory::create(id, home(), agent("author"), at(now), draft)
}

/// Created at 100 and expiring at 200.
fn expiring() -> Memory {
    let expires_at = Some(at(200));
    create(
        100,
        Draft {
            expires_at,
            ..draft()
        },
    )
    .unwrap()
}

fn invalid(field: Field, reason: Reason) -> Result<(), Error> {
    Err(Error::InvalidField { field, reason })
}

#[test]
fn identifiers_enforce_grammar_and_length() {
    let longest = "a".repeat(MAX_ID_BYTES);
    for valid in ["a", "7", "Agent_1-x", "a--__", &longest] {
        assert_eq!(MemoryId::new(valid).unwrap().as_str(), valid);
    }

    let too_long = "a".repeat(MAX_ID_BYTES + 1);
    for bad in [
        "", "_a", "-a", " a", "a ", "a b", "a.b", "a/b", "../a", "a\0", "a\n", "é", "aé", &too_long,
    ] {
        assert_eq!(MemoryId::new(bad), Err(Error::InvalidIdentifier));
        assert_eq!(WorkspaceId::new(bad), Err(Error::InvalidIdentifier));
        assert_eq!(ProjectId::new(bad), Err(Error::InvalidIdentifier));
        assert_eq!(AgentId::new(bad), Err(Error::InvalidIdentifier));
    }
}

#[test]
fn integers_stay_in_the_json_safe_range() {
    assert_eq!(MAX_SAFE_INTEGER, 9_007_199_254_740_991);
    for valid in [0, 1, MAX_SAFE_INTEGER] {
        assert_eq!(at(valid).unix_seconds(), valid);
    }
    for bad in [i64::MIN, -1, MAX_SAFE_INTEGER + 1, i64::MAX] {
        let result = Timestamp::from_unix_seconds(bad);
        assert_eq!(result, Err(Error::InvalidTimestamp));
    }
    for valid in [1, 2, MAX_SAFE_INTEGER] {
        assert_eq!(rev(valid).get(), valid);
    }
    for bad in [i64::MIN, -1, 0, MAX_SAFE_INTEGER + 1, i64::MAX] {
        assert_eq!(Revision::new(bad), Err(Error::InvalidRevision));
    }
}

#[test]
fn names_round_trip_and_reject_unknown_values() {
    for (index, kind) in MemoryKind::ALL.into_iter().enumerate() {
        assert_eq!(kind.as_str().parse(), Ok(kind));
        assert!(!MemoryKind::ALL[..index].contains(&kind));
        assert!(create(1, Draft { kind, ..draft() }).is_ok());
    }
    for bad in ["", "Bug_Discovery", "bug discovery", "bug_discovery "] {
        assert_eq!(bad.parse::<MemoryKind>(), Err(Error::UnknownKind));
    }

    assert_eq!("project".parse(), Ok(Visibility::Project));
    for bad in ["", "Project", "private", "workspace", "global"] {
        let result = bad.parse::<Visibility>();
        assert_eq!(result, Err(Error::UnsupportedVisibility));
    }
}

#[test]
fn text_limits_count_utf8_bytes() {
    type Set = fn(&mut Draft, String);
    let cases: [(Field, usize, Set); 4] = [
        (Field::Title, MAX_TITLE_BYTES, |d, text| d.title = text),
        (Field::Content, MAX_CONTENT_BYTES, |d, text| {
            d.content = text;
        }),
        (Field::Tags, MAX_TAG_BYTES, |d, text| d.tags = vec![text]),
        (Field::Sources, MAX_SOURCE_BYTES, |d, text| {
            d.sources = vec![text];
        }),
    ];

    for (field, limit, set) in cases {
        let validate = |text: String| {
            let mut draft = draft();
            set(&mut draft, text);
            draft.validate()
        };

        // One, two and four byte characters that fill the limit exactly.
        for unit in ["a", "é", "🦀"] {
            let full = unit.repeat(limit / unit.len());
            assert_eq!(full.len(), limit);
            assert_eq!(validate(full.clone()), Ok(()));
            assert_eq!(validate(full + "a"), invalid(field, Reason::TooLong));
        }
        // The final character straddles the limit although few characters remain.
        let straddling = "a".repeat(limit - 3) + "🦀";
        assert_eq!(validate(straddling), invalid(field, Reason::TooLong));

        // Includes no-break, em and ideographic spaces.
        for blank in ["", " ", "\t\r\n", "\u{a0}\u{2003}\u{3000}"] {
            assert_eq!(validate(blank.into()), invalid(field, Reason::Blank));
        }
        for nul in ["\0", "a\0b", "a\0"] {
            assert_eq!(validate(nul.into()), invalid(field, Reason::ContainsNul));
        }
    }
}

#[test]
fn tags_are_bounded_distinct_and_unpadded() {
    let validate = |tags: Vec<String>| Draft { tags, ..draft() }.validate();
    let numbered = |count: usize| (0..count).map(|n| format!("tag-{n}")).collect();

    assert_eq!(validate(vec![]), Ok(()));
    assert_eq!(validate(numbered(MAX_TAGS)), Ok(()));
    let too_many = invalid(Field::Tags, Reason::TooMany);
    assert_eq!(validate(numbered(MAX_TAGS + 1)), too_many);

    for padded in [" a", "a ", "a\n", "\u{3000}a", "a\u{a0}"] {
        let result = validate(vec![padded.into()]);
        assert_eq!(result, invalid(Field::Tags, Reason::OuterWhitespace));
    }

    for control in ["code\nreview", "a\tb", "a\r\nb", "a\u{1b}b", "a\u{7f}b"] {
        let result = validate(vec!["ok".into(), control.into()]);
        assert_eq!(result, invalid(Field::Tags, Reason::ContainsControl));
    }
    assert_eq!(validate(vec!["code review".into(), "é 🦀".into()]), Ok(()));

    let repeated = validate(vec!["a".into(), "b".into(), "a".into()]);
    assert_eq!(repeated, invalid(Field::Tags, Reason::Duplicate));
    let distinct = validate(vec!["a b".into(), "A b".into()]);
    assert_eq!(distinct, Ok(()), "comparison is case-sensitive");
}

#[test]
fn sources_are_bounded_and_scores_are_percentages() {
    let sources = |count| Draft {
        sources: vec!["https://example.com/a?b=c#d".into(); count],
        ..draft()
    };
    assert_eq!(sources(0).validate(), Ok(()));
    assert_eq!(sources(MAX_SOURCES).validate(), Ok(()));
    let too_many = invalid(Field::Sources, Reason::TooMany);
    assert_eq!(sources(MAX_SOURCES + 1).validate(), too_many);

    for score in [i64::MIN, -1, 0, 100, 101, i64::MAX] {
        let importance = Draft {
            importance: score,
            ..draft()
        };
        let confidence = Draft {
            confidence: score,
            ..draft()
        };
        let expected = |field| match score {
            0 | 100 => Ok(()),
            _ => invalid(field, Reason::OutOfRange),
        };
        assert_eq!(importance.validate(), expected(Field::Importance));
        assert_eq!(confidence.validate(), expected(Field::Confidence));
    }
}

#[test]
fn text_fields_cover_every_supplied_string() {
    let draft = draft();
    let fields: Vec<_> = draft.text_fields().collect();
    assert_eq!(
        fields,
        [
            (Field::Title, draft.title.as_str()),
            (Field::Content, draft.content.as_str()),
            (Field::Tags, "storage"),
            (Field::Tags, "sqlite"),
            (Field::Sources, "ARCHITECTURE.md"),
        ]
    );
}

#[test]
fn create_sets_initial_metadata() {
    let memory = create(100, draft()).unwrap();
    let fields = memory.fields();
    assert_eq!(fields.id.as_str(), "memory-1");
    assert_eq!(fields.scope, home());
    assert_eq!(fields.visibility, Visibility::Project);
    assert_eq!(fields.author, agent("author"));
    assert_eq!(fields.last_editor, agent("author"));
    assert_eq!(fields.created_at, at(100));
    assert_eq!(fields.updated_at, at(100));
    assert_eq!(fields.accessed_at, at(100));
    assert_eq!(fields.revision, Revision::FIRST);
    assert_eq!(fields.draft, draft());

    let blank = Draft {
        title: " ".into(),
        ..draft()
    };
    let expected = invalid(Field::Title, Reason::Blank);
    assert_eq!(create(100, blank).map(drop), expected);
}

#[test]
fn edit_replaces_the_draft_and_preserves_identity() {
    let original = create(100, draft()).unwrap();
    let before = original.clone();
    let replacement = Draft {
        kind: MemoryKind::BugResolution,
        title: "Replaced".into(),
        content: "New text".into(),
        tags: vec![],
        sources: vec![],
        importance: 0,
        confidence: 1,
        expires_at: Some(at(500)),
    };

    let edited = original
        .edit(
            &home(),
            Revision::FIRST,
            agent("editor"),
            at(150),
            replacement.clone(),
        )
        .unwrap();

    assert_eq!(original, before, "transitions do not mutate their input");
    let expected = MemoryFields {
        last_editor: agent("editor"),
        updated_at: at(150),
        revision: rev(2),
        draft: replacement,
        ..before.into_fields()
    };
    assert_eq!(edited.into_fields(), expected);
}

#[test]
fn unchanged_edit_still_advances_the_revision() {
    let first = create(100, draft()).unwrap();
    let second = first
        .edit(&home(), rev(1), agent("author"), at(100), draft())
        .unwrap();
    assert_eq!(second.fields().revision, rev(2));
    assert_eq!(second.fields().draft, first.fields().draft);
}

#[test]
fn stale_or_future_revisions_conflict() {
    let first = create(100, draft()).unwrap();
    let edit = |memory: &Memory, expected| {
        memory.edit(&home(), expected, agent("editor"), at(110), draft())
    };
    let second = edit(&first, rev(1)).unwrap();

    for wrong in [rev(1), rev(3), rev(MAX_SAFE_INTEGER)] {
        assert_eq!(edit(&second, wrong), Err(Error::Conflict));
        let purge = second.check_purge(&home(), wrong, at(110));
        assert_eq!(purge, Err(Error::Conflict));
    }
    assert_eq!(second.check_purge(&home(), rev(2), at(110)), Ok(()));
}

#[test]
fn conflict_is_reported_before_draft_errors() {
    let memory = create(100, draft()).unwrap();
    let bad = Draft {
        importance: 101,
        ..draft()
    };
    let edit = |expected| memory.edit(&home(), expected, agent("e"), at(100), bad.clone());
    assert_eq!(edit(rev(9)), Err(Error::Conflict));
    let expected = invalid(Field::Importance, Reason::OutOfRange);
    assert_eq!(edit(rev(1)).map(drop), expected);
}

#[test]
fn replay_in_another_scope_looks_absent() {
    let memory = create(100, draft()).unwrap();
    for other in [
        scope("other", "project"),
        scope("workspace", "other"),
        scope("project", "workspace"),
        scope("Workspace", "project"),
    ] {
        // Both the current and a wrong revision must look the same.
        for expected in [rev(1), rev(7)] {
            let edit = memory.edit(&other, expected, agent("e"), at(100), draft());
            assert_eq!(edit, Err(Error::NotFound));
            let purge = memory.check_purge(&other, expected, at(100));
            assert_eq!(purge, Err(Error::NotFound));
        }
        assert_eq!(memory.access(&other, at(100)), Err(Error::NotFound));
        let readable = memory.check_readable(&other, at(100));
        assert_eq!(readable, Err(Error::NotFound));
    }
}

#[test]
fn expiry_takes_effect_at_the_exact_second() {
    let memory = expiring();
    assert_eq!(memory.check_readable(&home(), at(199)), Ok(()));
    assert!(memory.access(&home(), at(199)).is_ok());
    assert_eq!(memory.check_purge(&home(), rev(1), at(199)), Ok(()));

    for now in [at(200), at(201), at(MAX_SAFE_INTEGER)] {
        assert_eq!(memory.check_readable(&home(), now), Err(Error::NotFound));
        assert_eq!(memory.access(&home(), now), Err(Error::NotFound));
        for expected in [rev(1), rev(7)] {
            let edit = memory.edit(&home(), expected, agent("e"), now, draft());
            assert_eq!(edit, Err(Error::NotFound));
            let purge = memory.check_purge(&home(), expected, now);
            assert_eq!(purge, Err(Error::NotFound));
        }
    }
}

#[test]
fn new_expiry_must_follow_the_effective_edit() {
    let not_future = invalid(Field::Expiry, Reason::NotInFuture);
    let with_expiry = |seconds| Draft {
        expires_at: Some(at(seconds)),
        ..draft()
    };
    for seconds in [0, 99, 100] {
        assert_eq!(create(100, with_expiry(seconds)).map(drop), not_future);
    }
    assert!(create(100, with_expiry(101)).is_ok());

    let memory = create(100, draft()).unwrap();
    let edit = |now, seconds| {
        let draft = with_expiry(seconds);
        memory.edit(&home(), rev(1), agent("e"), at(now), draft)
    };
    assert_eq!(edit(150, 149).map(drop), not_future);
    assert_eq!(edit(150, 150).map(drop), not_future);
    assert!(edit(150, 151).is_ok());
    // The clock reads 50, but the edit is recorded at 100.
    assert_eq!(edit(50, 100).map(drop), not_future);
    assert!(edit(50, 101).is_ok());
}

#[test]
fn edit_can_extend_or_remove_an_expiry() {
    let memory = expiring();
    let edit = |expires_at| {
        let draft = Draft {
            expires_at,
            ..draft()
        };
        memory
            .edit(&home(), rev(1), agent("e"), at(150), draft)
            .unwrap()
    };
    let extended = edit(Some(at(300)));
    assert_eq!(extended.check_readable(&home(), at(299)), Ok(()));
    let permanent = edit(None);
    let far_future = at(MAX_SAFE_INTEGER);
    assert_eq!(permanent.check_readable(&home(), far_future), Ok(()));
}

#[test]
fn access_changes_only_the_access_time() {
    let memory = create(100, draft()).unwrap();
    let accessed = memory.access(&home(), at(150)).unwrap();
    let expected = MemoryFields {
        accessed_at: at(150),
        ..memory.fields().clone()
    };
    assert_eq!(accessed.fields(), &expected);
}

#[test]
fn times_never_move_backwards() {
    let created = create(100, draft()).unwrap();
    let accessed = created.access(&home(), at(200)).unwrap();

    let earlier_access = accessed.access(&home(), at(50)).unwrap();
    assert_eq!(earlier_access.fields().accessed_at, at(200));

    // The latest recorded time wins even though it came from an access.
    let edited = accessed
        .edit(&home(), rev(1), agent("e"), at(50), draft())
        .unwrap();
    assert_eq!(edited.fields().created_at, at(100));
    assert_eq!(edited.fields().updated_at, at(200));
    assert_eq!(edited.fields().accessed_at, at(200));
    assert_eq!(edited.fields().revision, rev(2));

    let later_edit = edited
        .edit(&home(), rev(2), agent("e"), at(300), draft())
        .unwrap();
    let read_back = later_edit.access(&home(), at(250)).unwrap();
    assert_eq!(read_back.fields().accessed_at, at(300));
}

#[test]
fn rehydrate_preserves_every_field() {
    let edited = expiring()
        .access(&home(), at(120))
        .and_then(|memory| {
            let draft = memory.fields().draft.clone();
            memory.edit(&home(), rev(1), agent("editor"), at(130), draft)
        })
        .and_then(|memory| memory.access(&home(), at(140)))
        .unwrap();

    let stored = edited.fields().clone();
    let loaded = Memory::rehydrate(stored).unwrap();
    assert_eq!(loaded, edited);
    // Loading takes no clock, so an expired row still loads but cannot be read.
    let expired = loaded.check_readable(&home(), at(200));
    assert_eq!(expired, Err(Error::NotFound));
}

#[test]
fn rehydrate_rejects_corrupt_rows() {
    let valid = expiring()
        .edit(
            &home(),
            rev(1),
            agent("editor"),
            at(110),
            expiring().fields().draft.clone(),
        )
        .unwrap()
        .into_fields();
    let load = |change: fn(&mut MemoryFields)| {
        let mut fields = valid.clone();
        change(&mut fields);
        Memory::rehydrate(fields).map(drop)
    };

    assert_eq!(load(|_| {}), Ok(()));
    let inconsistent = Err(Error::InconsistentMetadata);
    assert_eq!(load(|f| f.updated_at = at(99)), inconsistent);
    assert_eq!(load(|f| f.accessed_at = at(99)), inconsistent);
    assert_eq!(load(|f| f.created_at = at(111)), inconsistent);
    // Revision 1 cannot carry evidence of an edit.
    assert_eq!(load(|f| f.revision = rev(1)), inconsistent);
    let edited_by_author = |f: &mut MemoryFields| {
        f.revision = rev(1);
        f.last_editor = agent("author");
    };
    assert_eq!(load(edited_by_author), inconsistent);

    let not_future = invalid(Field::Expiry, Reason::NotInFuture);
    assert_eq!(load(|f| f.updated_at = at(200)), not_future);
    assert_eq!(load(|f| f.accessed_at = at(200)), not_future);
    assert_eq!(
        load(|f| f.draft.content.clear()),
        invalid(Field::Content, Reason::Blank)
    );
}

#[test]
fn revision_limit_is_explicit() {
    let mut fields = create(100, draft()).unwrap().into_fields();
    fields.revision = rev(MAX_SAFE_INTEGER);
    let memory = Memory::rehydrate(fields).unwrap();
    let last = rev(MAX_SAFE_INTEGER);
    let edit = memory.edit(&home(), last, agent("e"), at(100), draft());
    assert_eq!(edit, Err(Error::RevisionLimit));
    assert_eq!(memory.check_purge(&home(), last, at(100)), Ok(()));
}

#[test]
fn diagnostics_never_contain_supplied_values() {
    const MARKER: &str = "hunter2";
    const NUMBER: i64 = 4_111_111_111;
    let scope = scope(MARKER, MARKER);
    let draft = Draft {
        kind: MemoryKind::UserPreference,
        title: MARKER.into(),
        content: MARKER.into(),
        tags: vec![MARKER.into()],
        sources: vec![MARKER.into()],
        importance: NUMBER,
        confidence: NUMBER,
        expires_at: Some(at(NUMBER)),
    };
    let rejected = Memory::create(
        MemoryId::new(MARKER).unwrap(),
        scope.clone(),
        agent(MARKER),
        at(NUMBER - 1),
        draft.clone(),
    );
    let accepted = Memory::create(
        MemoryId::new(MARKER).unwrap(),
        scope.clone(),
        agent(MARKER),
        at(NUMBER - 1),
        Draft {
            importance: 1,
            confidence: 1,
            ..draft.clone()
        },
    )
    .unwrap();

    let mut output = format!(
        "{draft:?} {draft:#?} {scope:?} {rejected:?} {accepted:?} {accepted:#?} {:?} {:?} {:?}",
        accepted.fields(),
        at(NUMBER),
        rev(NUMBER),
    );
    for error in [
        rejected.unwrap_err(),
        MemoryId::new("hunter2!").unwrap_err(),
        "hunter2".parse::<MemoryKind>().unwrap_err(),
        "hunter2".parse::<Visibility>().unwrap_err(),
        Timestamp::from_unix_seconds(-NUMBER).unwrap_err(),
        Revision::new(-NUMBER).unwrap_err(),
    ] {
        output += &format!("{error:?} {error}");
    }
    assert!(!output.contains(MARKER), "{output}");
    assert!(!output.contains(&NUMBER.to_string()), "{output}");
    assert!(output.contains("importance is out of range"));
}
