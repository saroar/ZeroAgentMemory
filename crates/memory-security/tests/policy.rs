//! Operator patterns: bounds, refusals and how they combine with the built-in
//! checks. All values are synthetic.

use std::time::{Duration, Instant};

use memory_core::{Draft, Field, MAX_CONTENT_BYTES, MemoryKind};
use memory_security::{
    Category, Finding, InvalidPatterns, MAX_PATTERN_BYTES, MAX_PATTERNS, MAX_PATTERNS_BYTES,
    SecretPolicy, preview, scan,
};

fn draft(content: &str) -> Draft {
    Draft {
        kind: MemoryKind::GeneralProjectKnowledge,
        title: "Notes".into(),
        content: content.into(),
        tags: vec!["demo".into()],
        sources: vec!["docs/notes.md".into()],
        importance: 50,
        confidence: 50,
        expires_at: None,
    }
}

fn policy(lines: &str) -> SecretPolicy {
    SecretPolicy::with_patterns(lines.as_bytes()).expect("usable patterns")
}

#[track_caller]
fn assert_refused(expected: InvalidPatterns, lines: impl AsRef<[u8]>) {
    let refused = SecretPolicy::with_patterns(lines.as_ref()).err();
    assert_eq!(refused, Some(expected));
}

fn finding(category: Category, field: Field) -> Finding {
    Finding { category, field }
}

#[test]
fn patterns_add_to_the_built_in_checks_and_never_replace_them() {
    let policy = policy("ACME-[0-9]{6}\n(?i)project zephyr\n");
    let supplied = finding(Category::OperatorPattern, Field::Content);
    for text in ["see ACME-123456", "Project ZEPHYR", "a\nACME-123456\nb"] {
        assert_eq!(policy.preview(&draft(text)), [supplied], "{text}");
        assert_eq!(policy.scan(&draft(text)), Err(supplied));
        // The default policy and the plain functions stay as they were.
        assert_eq!(SecretPolicy::default().scan(&draft(text)), Ok(()));
        assert_eq!(preview(&draft(text)), []);
        assert_eq!(scan(&draft(text)), Ok(()));
    }
    for text in ["Nothing here.", "acme-123456", "ACME-12345"] {
        assert_eq!(policy.scan(&draft(text)), Ok(()), "{text}");
    }

    let built_in = finding(Category::CredentialAssignment, Field::Content);
    assert_eq!(policy.scan(&draft("password=hunter2")), Err(built_in));
    let both = draft("ACME-123456 password=hunter2 ACME-654321");
    assert_eq!(policy.preview(&both), [built_in, supplied]);
}

#[test]
fn a_match_only_in_the_metadata_is_found() {
    let policy = policy("ACME-[0-9]{6}");
    let text = || "ACME-123456".to_owned();
    let clean = draft("Nothing here.");
    let title = Draft {
        title: text(),
        ..clean.clone()
    };
    let tags = Draft {
        tags: vec!["demo".into(), text()],
        ..clean.clone()
    };
    let sources = Draft {
        sources: vec!["docs/notes.md".into(), text()],
        ..clean
    };
    for (field, draft) in [
        (Field::Title, title),
        (Field::Tags, tags),
        (Field::Sources, sources),
    ] {
        let expected = finding(Category::OperatorPattern, field);
        assert_eq!(policy.preview(&draft), [expected]);
    }
}

#[test]
fn unusable_patterns_refuse_the_whole_list() {
    use InvalidPatterns as E;
    for lines in ["", "\n", "ok\n\n", "ok\n\nfine", "\nok", "ok\n  \nfine"] {
        assert_refused(E::Blank, lines);
    }
    for lines in [
        &b"ok\n\xff\xfe"[..],
        "\u{feff}ACME".as_bytes(),
        b"ACME ",
        b"\tACME",
        b"AC\tME",
        b"AC\rME",
        b"AC\0ME",
    ] {
        assert_refused(E::UnsafeText, lines);
    }
    for pattern in ["(", "ACME[", "a{2,1}", "(?=x)y", r"(a)\1", "*a", r"\q"] {
        assert_refused(E::Syntax, pattern);
        assert_refused(E::Syntax, format!("ok\n{pattern}\nfine\n"));
    }
    for pattern in ["a*", "^$", "x|", "()", "(?i)", "ok\nb?"] {
        assert_refused(E::MatchesEmpty, pattern);
    }
}

#[test]
fn count_length_and_compiled_size_are_bounded() {
    use InvalidPatterns as E;
    // Everything after the number sign is a comment that costs no memory.
    let padded = |length: usize| format!("{:c<length$}", "(?x)ACME #");
    policy(&padded(MAX_PATTERN_BYTES));
    assert_refused(E::TooLong, padded(MAX_PATTERN_BYTES + 1));

    let full = format!("{}\n", padded(MAX_PATTERNS_BYTES / MAX_PATTERNS - 1)).repeat(MAX_PATTERNS);
    assert_eq!(full.len(), MAX_PATTERNS_BYTES);
    assert!(policy(&full).scan(&draft("ACME")).is_err());
    assert_refused(E::TooLong, format!("{full}c"));
    policy(&"ok\n".repeat(MAX_PATTERNS));
    policy(&"ok\r\n".repeat(MAX_PATTERNS));
    assert_refused(E::TooMany, "ok\n".repeat(MAX_PATTERNS + 1));

    // The limit covers all patterns together, not each on its own.
    let large = "[a-z]{5000}";
    policy(large);
    assert_refused(E::TooComplex, [large; MAX_PATTERNS].join("\n"));
    assert_refused(E::TooComplex, "[a-z]{1000}{1000}");
}

#[test]
fn a_full_list_of_ordinary_patterns_fits() {
    let lines: Vec<_> = (0..MAX_PATTERNS)
        .map(|n| format!(r"(?i)\bacme[-_ ]?{n:02}[-_ ]?\d{{6}}\b"))
        .collect();
    let policy = policy(&lines.join("\n"));
    assert!(policy.scan(&draft("Ticket Acme-63-123456.")).is_err());
    assert_eq!(policy.scan(&draft("Ticket Acme-64-123456.")), Ok(()));
}

#[test]
fn the_largest_field_is_scanned_in_bounded_time() {
    let policy = policy("(?:a?){500}b\n(?:[a-z]+[a-z]+)+[0-9]");
    let text = "a".repeat(MAX_CONTENT_BYTES);
    let started = Instant::now();
    assert_eq!(policy.scan(&draft(&text)), Ok(()));
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}

#[test]
fn neither_patterns_nor_matches_are_ever_shown() {
    let policy = policy("ACME-[0-9]{6}");
    let error = policy.scan(&draft("ACME-123456")).unwrap_err();
    let mut output = format!("{policy:?} {policy:#?} {error} {error:?}");
    for lines in ["ACME[", "ACME ", "ACME*|", "ACME\n\n", "ACME{1000}{1000}"] {
        let error = SecretPolicy::with_patterns(lines.as_bytes()).unwrap_err();
        output += &format!("{error} {error:?}");
    }
    assert!(!output.contains("ACME") && !output.contains("123456"));
    assert!(output.contains("content may contain sensitive data: operator pattern"));
}
