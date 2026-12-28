//! Sensitive-data checks for memory drafts.
//!
//! [`scan`] refuses a draft that appears to contain a credential or payment
//! card, and [`preview`] lists everything it would refuse. Results name only a
//! [`Category`] and a [`Field`], never the matched text or its position.
//!
//! Both apply only the built-in checks. A [`SecretPolicy`] can add patterns that
//! an operator supplied, and can never switch off a built-in check.
//!
//! Detection is a heuristic over known formats. It misses obfuscated, split,
//! encoded or novel secrets and can refuse harmless text. To let ordinary code
//! and documentation through, assignments are ignored when the value is a
//! template such as `${NAME}`, a type name, a call such as `load("x")`, or one
//! plain word that continues as a sentence. Labels that are common in prose, such
//! as `API key:` and `pass:`, also allow a lone word or the name of a variable or
//! file. An unquoted value on a line below its key counts only as a JSON number or
//! an indented YAML scalar, and one in braces only with a semicolon in it, as in
//! an ODBC connection string. Assignments nested in an ignored value are still
//! checked. Trusted identifiers are not part of a draft and are not scanned.
//!
//! Run [`Draft::validate`] first to bound the input. Scanning does not validate,
//! and validation does not scan.

use std::{error, fmt, iter, ops::Range, sync::LazyLock};

use memory_core::{Draft, Field};
use regex::{Captures, Regex, RegexBuilder, RegexSet, RegexSetBuilder};

/// The kind of sensitive data a finding suspects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    /// A provider API token, such as OpenAI, Anthropic or GitHub.
    ApiToken,
    /// An OAuth token or client secret.
    OauthToken,
    /// A JSON Web Token.
    Jwt,
    /// An SSH private or public key.
    SshKey,
    /// A private key marker.
    PrivateKey,
    /// A certificate or certificate bundle marker.
    Certificate,
    /// A cloud access key ID or secret.
    CloudCredential,
    /// A password, token, secret or key assigned to a name.
    CredentialAssignment,
    /// A database or other URI with an embedded password.
    CredentialUri,
    /// An HTTP authorization value.
    AuthorizationHeader,
    /// A likely payment card number.
    PaymentCard,
    /// Text matching a pattern that the operator supplied.
    OperatorPattern,
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OperatorPattern => "operator pattern",
            Self::ApiToken => "API token",
            Self::OauthToken => "OAuth token",
            Self::Jwt => "JSON Web Token",
            Self::SshKey => "SSH key",
            Self::PrivateKey => "private key",
            Self::Certificate => "certificate",
            Self::CloudCredential => "cloud credential",
            Self::CredentialAssignment => "credential assignment",
            Self::CredentialUri => "credential in a URI",
            Self::AuthorizationHeader => "authorization header",
            Self::PaymentCard => "payment card",
        })
    }
}

/// Where sensitive data is suspected. Safe to log or return to a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Finding {
    /// What was suspected.
    pub category: Category,
    /// The field that contains it.
    pub field: Field,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} may contain sensitive data: {}",
            self.field, self.category
        )
    }
}

impl error::Error for Finding {}

/// Most patterns an operator can supply.
pub const MAX_PATTERNS: usize = 64;
/// Longest supplied pattern in UTF-8 bytes.
pub const MAX_PATTERN_BYTES: usize = 512;
/// Most bytes of supplied patterns, including line ends.
pub const MAX_PATTERNS_BYTES: usize = 32_768;
/// Approximate memory that all supplied patterns together may compile to. Leaves
/// room for a full list with Unicode classes such as `\d`, which are large.
const PATTERNS_SIZE_LIMIT: usize = 4 << 20;

/// Why supplied patterns were refused. Never contains any of their text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InvalidPatterns {
    /// There is no pattern, or a line is blank.
    Blank,
    /// There are more than [`MAX_PATTERNS`].
    TooMany,
    /// One exceeds [`MAX_PATTERN_BYTES`] or all exceed [`MAX_PATTERNS_BYTES`].
    TooLong,
    /// The text is not UTF-8, or holds a character that would silently keep a
    /// pattern from matching: a byte order mark, a control character, or
    /// whitespace around a pattern.
    UnsafeText,
    /// A pattern is not a supported regular expression.
    Syntax,
    /// The patterns compile to more memory than permitted.
    TooComplex,
    /// A pattern matches empty text, and so every draft.
    MatchesEmpty,
}

impl fmt::Display for InvalidPatterns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Blank => "patterns are missing or a line is blank",
            Self::TooMany => "there are too many patterns",
            Self::TooLong => "a pattern or the whole list is too long",
            Self::UnsafeText => {
                "patterns must be UTF-8 without a byte order mark, control characters or outer \
                 whitespace"
            }
            Self::Syntax => "a pattern is not a supported regular expression",
            Self::TooComplex => "the patterns are too complex",
            Self::MatchesEmpty => "a pattern matches empty text",
        })
    }
}

impl error::Error for InvalidPatterns {}

/// What to refuse in a draft.
///
/// The built-in checks always apply. An operator can only add to them. The
/// default adds nothing and behaves like [`scan`] and [`preview`].
#[derive(Clone, Default)]
pub struct SecretPolicy {
    supplemental: Option<RegexSet>,
}

impl fmt::Debug for SecretPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Patterns can describe what they protect.
        f.debug_struct("SecretPolicy").finish_non_exhaustive()
    }
}

impl SecretPolicy {
    /// Compiles one regular expression per line and adds them to the built-in
    /// checks. Refuses all of them if any is unusable.
    ///
    /// Uses the syntax of the `regex` crate without `\p` classes. Unlike the
    /// built-in checks, a pattern is case-sensitive unless it says `(?i)`. It is
    /// applied to each title, content, tag and source on its own. There are no
    /// comments. One line end after the last pattern is accepted.
    pub fn with_patterns(lines: &[u8]) -> Result<Self, InvalidPatterns> {
        if lines.len() > MAX_PATTERNS_BYTES {
            return Err(InvalidPatterns::TooLong);
        }
        let text = str::from_utf8(lines).map_err(|_| InvalidPatterns::UnsafeText)?;
        let patterns: Vec<&str> = text.lines().collect();
        if patterns.is_empty() || patterns.iter().any(|pattern| pattern.trim().is_empty()) {
            return Err(InvalidPatterns::Blank);
        }
        if patterns.len() > MAX_PATTERNS {
            return Err(InvalidPatterns::TooMany);
        }
        for pattern in &patterns {
            if pattern.len() > MAX_PATTERN_BYTES {
                return Err(InvalidPatterns::TooLong);
            }
            let hidden = pattern.contains(|c: char| c.is_control() || c == '\u{feff}');
            if hidden || pattern.trim() != *pattern {
                return Err(InvalidPatterns::UnsafeText);
            }
        }
        // The library's own message quotes the pattern, so it is dropped.
        let compiled = RegexSetBuilder::new(&patterns)
            .size_limit(PATTERNS_SIZE_LIMIT)
            .build()
            .map_err(|error| match error {
                regex::Error::CompiledTooBig(_) => InvalidPatterns::TooComplex,
                _ => InvalidPatterns::Syntax,
            })?;
        if compiled.is_match("") {
            return Err(InvalidPatterns::MatchesEmpty);
        }
        Ok(Self {
            supplemental: Some(compiled),
        })
    }

    /// Refuses a draft if any text field, tag or source looks sensitive.
    ///
    /// The error is the first entry [`SecretPolicy::preview`] would return.
    pub fn scan(&self, draft: &Draft) -> Result<(), Finding> {
        self.preview(draft)
            .first()
            .map_or(Ok(()), |finding| Err(*finding))
    }

    /// Lists each distinct finding without the matched text or pattern.
    pub fn preview(&self, draft: &Draft) -> Vec<Finding> {
        let mut findings = Vec::new();
        for (field, text) in draft.text_fields() {
            let supplied = self
                .supplemental
                .as_ref()
                .is_some_and(|patterns| patterns.is_match(text))
                .then_some(Category::OperatorPattern);
            for category in detect(text).into_iter().chain(supplied) {
                let finding = Finding { category, field };
                if !findings.contains(&finding) {
                    findings.push(finding);
                }
            }
        }
        findings
    }
}

/// [`SecretPolicy::scan`] with only the built-in checks.
pub fn scan(draft: &Draft) -> Result<(), Finding> {
    SecretPolicy::default().scan(draft)
}

/// [`SecretPolicy::preview`] with only the built-in checks.
pub fn preview(draft: &Draft) -> Vec<Finding> {
    SecretPolicy::default().preview(draft)
}

fn detect(text: &str) -> Vec<Category> {
    let mut found: Vec<Category> = MARKER_SET
        .matches(text)
        .into_iter()
        .map(|index| MARKERS[index].0)
        .collect();
    found.extend(matches_by_value(&ASSIGNMENT, text).filter_map(|c| assignment(text, &c)));
    if URI_PASSWORD.captures_iter(text).any(|c| uri_password(&c)) {
        found.push(Category::CredentialUri);
    }
    if matches_by_value(&AUTHORIZATION, text).any(|c| authorization(text, &c)) {
        found.push(Category::AuthorizationHeader);
    }
    if contains_payment_card(text) {
        found.push(Category::PaymentCard);
    }
    found
}

/// Formats distinctive enough to need no further inspection.
const MARKERS: [(Category, &str); 7] = [
    (
        Category::ApiToken,
        r"(?x)
        (?: ^ | [^a-z0-9] | \\[nrt] )
        (?: sk- (?: (?:proj|svcacct|admin|ant|or)-[a-z0-9_-]{16,} | [a-z0-9]{20,} )
          | gh[pousr]_[a-z0-9]{20,} | github_pat_[a-z0-9_]{20,}
          | gl(?:pat|dt|rt)-[a-z0-9_-]{20,}
          | xox[abeoprs]-[a-z0-9-]{10,} | xapp-[0-9]-[a-z0-9-]{10,}
          | [rs]k_(?:live|test)_[a-z0-9]{16,}
          | AIza[a-z0-9_-]{35}
          | SG\.[a-z0-9_-]{16,}\.[a-z0-9_-]{16,}
          | hf_[a-z0-9]{30,} | npm_[a-z0-9]{36} | pypi-[a-z0-9_-]{50,}
          | gsk_[a-z0-9]{20,} | xai-[a-z0-9]{20,} )",
    ),
    (
        Category::OauthToken,
        r"(?x)
        (?: ^ | [^a-z0-9] | \\[nrt] )
        (?: ya29\.[a-z0-9_-]{20,} | 1//0[a-z0-9_-]{20,} | GOCSPX-[a-z0-9_-]{20,} )",
    ),
    (
        Category::Jwt,
        // The header is JSON, which may have whitespace after its first brace.
        r"(?x)
        (?: ^ | [^a-z0-9] | \\[nrt] )
        (?: eyJ | (?-i: eyA | ew[0ko] ) ) [a-z0-9_-]{16,} \. [a-z0-9_-]* \.",
    ),
    (
        Category::SshKey,
        r"(?x)
        -{4,5}\x20?(?:BEGIN|END)\x20(?:OPENSSH|SSH2)\x20(?:ENCRYPTED\x20)?PRIVATE\x20KEY
        | (?: ssh-(?:rsa|dss|ed25519) | ecdsa-sha2-nistp[0-9]{3}
            | sk-(?:ssh-ed25519|ecdsa-sha2-nistp256)@openssh\.com )
          \s+ AAAA[a-z0-9+/]{16,}",
    ),
    (
        Category::PrivateKey,
        r"(?x)
        -{4,5}\x20?(?:BEGIN|END)\x20(?:[a-z0-9]+\x20){0,4}PRIVATE\x20KEY
        | PuTTY-User-Key-File-[0-9] | AGE-SECRET-KEY-1[a-z0-9]{20,}",
    ),
    (
        Category::Certificate,
        r"(?x)
        -{5}(?:BEGIN|END)\x20(?:[a-z0-9]+\x20){0,3}(?:CERTIFICATE|PKCS7|PKCS12)",
    ),
    (
        Category::CloudCredential,
        // AWS key IDs, Azure client secrets and Azure shared access signatures.
        r"(?x)
        (?: ^ | [^a-z0-9] | \\[nrt] )
        (?-i: (?:AKIA|ASIA|ABIA|ACCA|AGPA|AIDA|AIPA|ANPA|ANVA|AROA)[A-Z0-9]{16} )
        | [a-z0-9_~.-]{3}[0-9]Q~[a-z0-9_~.-]{31,}
        | [?&]sig=[a-z0-9%+/]{20,}",
    ),
];

static MARKER_SET: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSetBuilder::new(MARKERS.map(|(_, pattern)| pattern))
        .case_insensitive(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .expect("built-in patterns compile")
});

/// Groups: name, separator, spaces after a flag, three quoted value forms, braced
/// value, YAML block scalar, bare value.
///
/// Value groups hold only the first characters; see [`matches_by_value`]. A
/// separator may include a type, as in `password: Optional[str] = "x"`. Keys come
/// before `secret` so that `secret key: x` is not read as `secret` and a value.
/// `pass` must start a word, unlike in `bypass`. A bare value may be on a later
/// line, also after a YAML block indicator such as `|`; see [`is_value_below`].
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r#"(?x)
        ( [a-z0-9_.-]{0,32}
          (?: (?:api|access|account|auth|encryption|master|private|secret|shared|signing)
              [\x20_-]?key(?:[\x20_-]?id)?
            | pass(?:word|wd|phrase|code) | pwd | secret | token | credentials? )
          | (?: [a-z0-9_.-]{0,32} (?: [_.-]p | (?-i:[a-z0-9]P) )
              | (?: (?-u:\b) | \\[nrt] ) p ) ass )
        (?: [\\"'`*\]]{0,4} \s*
            ( := | => | =
              | : [\x20\t]* &? (?:[a-z_]+\.)? [a-z'][a-z_'|\x20]{0,30}
                (?: \x20
                  | [\[<] [a-z0-9_.,'|&<>\[\]\x20]{0,40} [\]>] (?:[a-z|\x20]{0,12}\x20)? ) =
              | : )
          | ([\x20\t]+) )
        (?: \*{0,2} \s* \\* (?: "([^"\r\n]{4}) | '([^'\r\n]{4}) | `([^`\r\n]{4}) )
          | [\x20\t]* \{ ([^\r\n]{4})
          | [\x20\t]* [|>][0-9+-]{0,2} [\x20\t]* \r?\n (?:[\x20\t]*\r?\n)* \x20+ ([^\s][^\r\n]{3})
          | \*{0,2}? [\x20\t\r\n]*
            ([^\s"'`\\,;=:~{\[(|>][^\s,;]{3}) )"#,
    )
});

/// Groups: password in a database URI, in any URI, in a MySQL driver DSN.
static URI_PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?x)
        (?: postgres(?:ql)? | mysql | mariadb | mongodb | rediss? | amqps? | mssql
          | sqlserver | oracle | clickhouse | cockroachdb | couchdb | cassandra | neo4j )
          (?:\+[a-z0-9]+)? ://[^\s/?\#:@]* : ([^\s@]+) @
        | ://[^\s/?\#:@]* : ([^\s@/?\#]+) @
        | [a-z0-9_.-]{1,64} : ([^\s@]+) @(?:tcp|unix)\(",
    )
});

/// Groups: value after a scheme, header value without a scheme, loose bearer value.
///
/// Groups hold only the first characters; see [`matches_by_value`].
static AUTHORIZATION: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r#"(?x)
        authorization [\\"'`*\]]{0,4} \s*
        (?: (?: => | [:=,] ) \*{0,2} \s* [\\"'`]{0,2}
            (?:bearer|basic|digest|token|negotiate|apikey|aws4-hmac-sha256)
            [\x20\t]+ ([^\s"'`,]{4})
          | [:=] \*{0,2} [\x20\t]* [\\"'`]{0,2} ([a-z0-9_+/=~-]{16}) )
        | bearer [\x20\t]+ ([a-z0-9._~+/=-]{16})"#,
    )
});

/// Placeholders that stand for a value supplied elsewhere.
static TEMPLATE: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?x)^(?:
          \$\{[a-z0-9_.]+(?:\}|$) | \$\{\{ | \$\( | (?-i:\$[A-Z_][A-Z0-9_]*)$
          | \{\{ | \{[a-z_][a-z0-9_]*\}$ | <[a-z] | %\( | %[sv]$ | %[a-z_]+%$
          | \*{3} | x{4,}$ | \.{3} | \[(?:redacted|removed|hidden|masked)
          | your[_-][a-z_-]+$ )",
    )
});

/// Type names and words that describe a value instead of being one.
static DESCRIPTION: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?x)^&?(?:
          str | string | text | bytes | bool | boolean | int | integer | number | varchar | uuid
          | none | null | nil | undefined | unset | empty | true | false | required | optional
          | missing | invalid | expired | redacted | hidden | masked
          | auth | authentication | tokens? | credentials )$",
    )
});

/// Calls, generic types and lookups on well-known configuration objects.
///
/// A digit in the called name or right after the bracket suggests a password
/// that merely contains a bracket.
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r#"(?x)^&?(?:
          (?: [a-z_]{3,} | [a-z_]+(?:\.|::)[a-z_]+ ) (?:(?:\.|::)[a-z_]+)*
            [(\[<] (?: $ | ["'&a-z_)\]>] )
          | (?:self|this|args|cfg|config|env|opts|options|os|process|secrets|settings|vars?)
            \.[a-z0-9_.]+$ )"#,
    )
});

/// What can follow a flag such as `--token` without being its secret: another
/// flag, a Docker secret mount, a file, an upper-case placeholder or prose.
static FLAG_ARGUMENT: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?x)^(?:
          - | (?:id|type)=
          | (?:~|\.\.?)/ | /(?:etc|home|run|tmp|users|var)/
          | \S+\.(?:env|json|key|pem|pub|toml|txt|ya?ml)$
          | (?-i: VALUE | TOKEN | PASSWORD | PASS | SECRET | STRING | TEXT | [A-Z]+(?:_[A-Z]+)+ )$
          | (?: and/or | flags? | options? | arguments? | parameters? | values? | settings? | switch
              | with | without | from | into | when | where | unless | until | while | before | after
              | must | should | will | cannot | does | also | only | then | that | this | which
              | takes | accepts | expects | requires | reads | sets | uses | needs | works
              | overrides | instead | because )$ )",
    )
});

/// A digit-free header value that names a policy, type or constant.
static AUTHORIZATION_NAME: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?x)
        (?: ^ | [_./-] )
          (?: auth | role | polic | permission | header | middleware | scope | request | requir
            | enabled | disabled | allow | denied )
        | (?-i: Auth | Role | Polic | Permission | Header | Middleware | Scope | Request | Requir
            | ^[A-Z]+(?:_[A-Z]+)+$ )",
    )
});

const REGEX_SIZE_LIMIT: usize = 4 << 20;

fn compile(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .expect("built-in pattern compiles")
}

/// Finds every match, resuming at each value rather than after it.
///
/// An ignored value such as `login(password="x")` can hold a live assignment.
/// Patterns match only the start of a value, in their last group, so that no
/// text is searched more than a few times.
fn matches_by_value<'t>(
    pattern: &'static Regex,
    text: &'t str,
) -> impl Iterator<Item = Captures<'t>> {
    let mut at = 0;
    iter::from_fn(move || {
        let captures = pattern.captures_at(text, at)?;
        let value = captures.iter().skip(1).flatten().last();
        at = value.map_or(text.len(), |value| value.start());
        Some(captures)
    })
}

/// Bounds the work for each value. Longer values are judged by their start.
const MAX_VALUE_CHARS: usize = 256;

/// The text from `start` to the first character that ends the value.
fn value_at(text: &str, start: usize, ends: impl Fn(char) -> bool) -> &str {
    let rest = &text[start..];
    let end = rest
        .char_indices()
        .enumerate()
        .find(|(count, (_, c))| *count == MAX_VALUE_CHARS || ends(*c))
        .map_or(rest.len(), |(_, (index, _))| index);
    &rest[..end]
}

fn is_placeholder(value: &str) -> bool {
    TEMPLATE.is_match(value) || DESCRIPTION.is_match(value)
}

/// Whether the text continues on the same line with another word.
fn continues(text: &str, end: usize) -> bool {
    let rest = &text[end..];
    let next = rest.trim_start_matches([' ', '\t']);
    next.len() < rest.len() && next.starts_with(char::is_alphabetic)
}

/// Whether a value reads as a short dictionary word, allowing `-` and `'`.
///
/// A run of 16 or more letters is more likely a secret than a word.
fn is_word(value: &str) -> bool {
    value.len() <= 20
        && value.split(['-', '\'']).all(|part| {
            let tail = part.strip_prefix(char::is_uppercase).unwrap_or(part);
            (1..16).contains(&part.len())
                && (tail.chars().all(char::is_lowercase) || part.chars().all(char::is_uppercase))
        })
}

fn trim_bare(value: &str) -> &str {
    value.trim_end_matches(['.', ':', '!', '?', ')', ']', '}', '>', '"', '\'', '`', '\\'])
}

/// Whether a name is also ordinary prose, as in `API key: rotated` or
/// `First pass: parsing`.
fn is_prose_label(name: &str) -> bool {
    let is_pass = |word: &str| word.eq_ignore_ascii_case("pass");
    !name.starts_with("--") && (name.contains(' ') || name.rsplit('-').next().is_some_and(is_pass))
}

/// Whether a value after a prose label is a remark, or says where a secret is.
fn is_remark(name: &str, value: &str) -> bool {
    // Keys are longer than `Ed25519` or `256-bit`.
    let short = name.contains(' ') && value.len() < 8;
    let location = !value.starts_with('-') && FLAG_ARGUMENT.is_match(value);
    short || location || is_word(value)
}

/// A label for the working directory, unlike `DB_PWD`, or `Pwd` and `;PWD` in a
/// connection string.
static DIRECTORY_LABEL: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?:^|[^a-z0-9_.;-]|\\[nrt])(?-i:PWD|OLDPWD|pwd)$"));

/// A label for test results, such as `tests_pass` or `Tests pass`, unlike
/// `DB_PASS`.
static PASS_RATE_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"(?:(?:^|[^a-z0-9]|\\[nrt])t|(?-i:[a-z0-9]T))ests[_.\x20-]{0,3}pass$")
});

/// The end of a label and the text before it. Bounds the work for each label,
/// and is longer than any match of the label patterns.
fn label_tail(text: &str) -> &str {
    let start = text.char_indices().rev().nth(15);
    &text[start.map_or(0, |(index, _)| index)..]
}

/// Whether a value is the working directory, as in `PWD=/srv/app`.
fn is_directory(label: &str, value: &str) -> bool {
    value.starts_with('/') && DIRECTORY_LABEL.is_match(label)
}

// A leading PWD attribute can resemble a shell working directory. Look
// only at the adjacent attribute name, never search the remaining line.
static CONNECTION_ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?x)^[\x20\t]*;[\x20\t]*(?:uid|user(?:[\x20_]?id)?|server|dsn|driver|database|data[\x20_]?source|host|port|encrypt|trusted_connection)[\x20\t]*=",
    )
});

/// Whether a value is a test result, as in `tests_pass: 120/120`.
fn is_pass_rate(label: &str, value: &str) -> bool {
    value.contains(['/', '%'])
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '/' | '%' | '.'))
        && PASS_RATE_LABEL.is_match(label)
}

/// A passing test as printed by `go test -v`, from `PASS` to the end of the line.
static GO_TEST_PASS: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"^(?-i:PASS: Test[A-Z][A-Za-z]{0,80} \([0-9]{1,6}\.[0-9]{2}s\))\r?(?:\n|$)")
});

/// A passing test with a Python-style name and nothing after it. The length of
/// each part is limited as in [`is_word`].
static NAMED_TEST_PASS: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^(?-i:PASS: test(?:_[a-z]{1,15}){1,12})\r?\n?$"));

/// Whether the assignment at `start` is a passing test, not a password.
///
/// The duration identifies a Go result on any unindented line. A named result
/// must be the whole text, since `PASS: test_login` among other lines could be a
/// setting.
fn is_test_pass(text: &str, start: usize) -> bool {
    let (before, result) = text.split_at(start);
    let go = before
        .strip_suffix("--- ")
        .is_some_and(|lines| lines.is_empty() || lines.ends_with('\n'));
    (go && GO_TEST_PASS.is_match(result)) || (before.is_empty() && NAMED_TEST_PASS.is_match(result))
}

/// The first field of an object type, as in `type Token = {kind: string; id: Id}`.
static OBJECT_FIELD: LazyLock<Regex> = LazyLock::new(|| compile(r"^[a-z_$][a-z0-9_$]*\??:\x20"));

/// An ODBC value can contain a semicolon or sit between attributes.
/// A doubled closing brace stands for one character in the password.
fn is_braced_secret(text: &str, key: usize, name: &str, start: usize) -> bool {
    let line = value_at(text, start, |c| matches!(c, '\r' | '\n'));
    // The opening brace is already consumed by ASSIGNMENT.
    if line
        .strip_prefix('{')
        .and_then(|s| s.split_once("}}"))
        .is_some_and(|(key, rest)| {
            let suffix = rest.trim_start();
            // Doubled braces can also be escaped password data. A template
            // must occupy the entire attribute, not just its prefix.
            (suffix.is_empty() || suffix.starts_with(';'))
                && !key.trim().is_empty()
                && key
                    .trim()
                    .chars()
                    .all(|c| c.is_alphanumeric() || "._-".contains(c))
        })
    {
        return false;
    }
    let unescaped = line.replace("}}", "_");
    let (value, rest) = unescaped.split_once('}').unwrap_or((&unescaped, ""));
    let before = text[..key].trim_end_matches([' ', '\t']);
    let attribute = (name.eq_ignore_ascii_case("pwd") || name.eq_ignore_ascii_case("password"))
        && (before.is_empty()
            || before.ends_with([';', '\n'])
            || rest.trim_start_matches([' ', '\t']).starts_with(';'));
    // Outside a connection string a braced expression can be a map or code.
    let expression =
        value.starts_with(char::is_whitespace) || value.starts_with(['"', '\'', '`', '\\', '{']);
    value.len() >= 4
        && (attribute || (!expression && value.contains(';')))
        && !is_placeholder(line)
        && !is_placeholder(value)
        && !value.eq_ignore_ascii_case("password")
        && !CODE.is_match(value)
        && !OBJECT_FIELD.is_match(value.trim_start())
}

/// A JSON number and what may follow it on its line.
static NUMBER_LINE: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"^-?[0-9]+(?:\.[0-9]+)?(?:e[+-]?[0-9]+)?[\x20\t]*(?:$|[,}\]]|\x20\#)")
});

/// The assignment regex captures a bounded prefix. Include any remaining
/// part of the same dotted key when locating the indentation.
fn indented_below(text: &str, key: usize, indent: &str) -> bool {
    let before = text[..key]
        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || "_.-".contains(c))
        .trim_end_matches(['"', '\'']);
    let above = before.trim_end_matches([' ', '-']);
    (above.is_empty() || above.ends_with('\n'))
        && indent.len() > before.len() - above.len()
        && !indent.contains('\t')
}

/// A JSON number or a single indented YAML scalar. Without a block
/// indicator, a sentence or a sibling key is more likely to be prose.
fn is_value_below(text: &str, key: usize, indent: &str, start: usize) -> bool {
    let line = value_at(text, start, |c| matches!(c, '\r' | '\n'));
    let scalar = line.split(" #").next().unwrap_or_default().trim_end();
    NUMBER_LINE.is_match(line)
        || (indented_below(text, key, indent)
            && !scalar.contains(char::is_whitespace)
            && !scalar.ends_with([':', ',']))
}

fn assignment(text: &str, captures: &Captures<'_>) -> Option<Category> {
    let name = &captures[1];
    let separator = captures.get(2).map(|separator| separator.as_str());
    let spaces = captures.get(3).map(|spaces| spaces.as_str());
    // Without a separator, only a flag such as `--password` takes a value.
    if spaces.is_some() && (!name.starts_with("--") || name.contains(' ')) {
        return None;
    }
    let prose = matches!(separator, Some(":" | "=>")) && is_prose_label(name);
    let flag_argument = |value: &str| spaces.is_some() && FLAG_ARGUMENT.is_match(value);
    let quoted = (4..=6).find_map(|group| captures.get(group));
    let sensitive = if let Some(quoted) = quoted {
        let quote = text[..quoted.start()].chars().next_back()?;
        let ends = |c| c == quote || matches!(c, '\r' | '\n');
        let value = value_at(text, quoted.start(), ends).trim_end_matches('\\');
        // Markdown code, as in "Tests pass: `cargo test`".
        let code = prose && quote == '`' && (value.contains(' ') || is_remark(name, value));
        !is_placeholder(value) && !flag_argument(value) && !code
    } else if let Some(braced) = captures.get(7) {
        separator == Some("=")
            && is_braced_secret(text, captures.get(1)?.start(), name, braced.start())
    } else if let Some(block) = captures.get(8) {
        // An explicit YAML block scalar can contain a passphrase.
        let line = value_at(text, block.start(), |c| matches!(c, '\r' | '\n'));
        let (_, indent) = text[..block.start()].rsplit_once('\n')?;
        separator == Some(":")
            && indented_below(text, captures.get(1)?.start(), indent)
            && !is_placeholder(line.trim_end())
    } else {
        let start = captures.get(9)?.start();
        let gap = &text[captures.get(2).or(captures.get(3))?.end()..start];
        if let Some((_, indent)) = gap.rsplit_once(['\r', '\n']) {
            let key = captures.get(1)?.start();
            if separator != Some(":") || !is_value_below(text, key, indent, start) {
                return None;
            }
        }
        let bare = value_at(text, start, |c| c.is_whitespace() || matches!(c, ',' | ';'));
        let value = trim_bare(bare);
        // Help output puts two or more spaces between a flag and its description.
        let described = match spaces {
            Some(spaces) => spaces.len() > 1,
            None => separator == Some(":"),
        };
        let sentence = described && is_word(value) && continues(text, start + bare.len());
        let label = label_tail(&text[..captures.get(1)?.end()]);
        let directory = is_directory(label, value)
            && !(separator == Some("=")
                && name.eq_ignore_ascii_case("pwd")
                && (text[..captures.get(1)?.start()]
                    .trim_end_matches([' ', '\t'])
                    .ends_with(';')
                    || CONNECTION_ATTRIBUTE.is_match(&text[start + bare.len()..])));
        value.len() >= 4
            && !is_placeholder(value)
            && !CODE.is_match(value)
            && !value.eq_ignore_ascii_case(name.trim_start_matches('-'))
            && !flag_argument(value)
            && !sentence
            && !directory
            && !(prose && is_remark(name, value))
            && !is_pass_rate(label, value)
            && !is_test_pass(text, captures.get(1)?.start())
    };
    sensitive.then(|| assignment_category(name))
}

fn assignment_category(name: &str) -> Category {
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let ends_with = |suffixes: &[&str]| suffixes.iter().any(|suffix| name.ends_with(suffix));
    if name.contains("aws") || ends_with(&["accesskey", "accesskeyid", "accountkey"]) {
        Category::CloudCredential
    } else if ends_with(&[
        "accesstoken",
        "refreshtoken",
        "idtoken",
        "oauthtoken",
        "bearertoken",
        "clientsecret",
    ]) {
        Category::OauthToken
    } else {
        Category::CredentialAssignment
    }
}

fn uri_password(captures: &Captures<'_>) -> bool {
    let Some(password) = (1..=3).find_map(|group| captures.get(group)) else {
        return false;
    };
    let password = password.as_str();
    // A port placeholder can run on into another URI: `a:${PORT},b://app:x@`.
    let next = password
        .rsplit_once("://")
        .and_then(|(_, user)| user.split_once(':'))
        .is_some_and(|(_, password)| !password.is_empty() && !TEMPLATE.is_match(password));
    next || !TEMPLATE.is_match(password)
}

fn authorization(text: &str, captures: &Captures<'_>) -> bool {
    let start = |group| captures.get(group).map(|value| value.start());
    let has_digit = |value: &str| value.bytes().any(|b| b.is_ascii_digit());
    if let Some(start) = start(1) {
        let ends = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',');
        let value = value_at(text, start, ends);
        let word = value.trim_end_matches(['.', ';', ':', ')', '\\']);
        let sentence = is_word(word) && continues(text, start + value.len());
        !is_placeholder(word) && !sentence
    } else if let Some(start) = start(2) {
        let ends = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';');
        let whole = value_at(text, start, ends);
        let value = trim_bare(whole);
        let sentence = value.split('-').all(is_word) && continues(text, start + whole.len());
        // Base64 of this length nearly always has an upper-case letter.
        let path = value.contains('/') && !value.contains(char::is_uppercase);
        value.contains(char::is_alphanumeric)
            && !is_placeholder(value)
            && !CODE.is_match(value)
            && !sentence
            && !path
            && (has_digit(value) || !AUTHORIZATION_NAME.is_match(value))
    } else {
        // Without a named header, require a digit to skip prose.
        let ends = |c: char| !c.is_ascii_alphanumeric() && !"._~+/=-".contains(c);
        start(3).is_some_and(|start| has_digit(value_at(text, start, ends)))
    }
}

const MAX_CARD_DIGITS: usize = 19;

/// Looks for a card in whole digit groups, joined by single spaces or hyphens.
fn contains_payment_card(text: &str) -> bool {
    let bytes = text.as_bytes();
    let groups = digit_groups(bytes);
    (0..groups.len()).any(|first| starts_payment_card(bytes, &groups[first..]))
}

fn digit_groups(bytes: &[u8]) -> Vec<Range<usize>> {
    let mut groups: Vec<Range<usize>> = Vec::new();
    for (index, byte) in bytes.iter().enumerate() {
        if byte.is_ascii_digit() {
            match groups.last_mut() {
                Some(group) if group.end == index => group.end += 1,
                _ => groups.push(index..index + 1),
            }
        }
    }
    groups
}

fn starts_payment_card(bytes: &[u8], groups: &[Range<usize>]) -> bool {
    let mut digits = Vec::with_capacity(MAX_CARD_DIGITS);
    let mut previous: Option<&Range<usize>> = None;
    for group in groups {
        if let Some(previous) = previous {
            // Short groups are dates, versions or lists, not card blocks.
            let joined = group.start == previous.end + 1
                && matches!(bytes[previous.end], b' ' | b'-')
                && previous.len() >= 3
                && group.len() >= 3;
            if !joined {
                return false;
            }
        }
        if digits.len() + group.len() > MAX_CARD_DIGITS {
            return false;
        }
        digits.extend(bytes[group.clone()].iter().map(|byte| byte - b'0'));
        let fraction = previous.is_none() && is_fraction(bytes, group.start);
        if !fraction && is_card_number(&digits) {
            return true;
        }
        previous = Some(group);
    }
    false
}

/// Whether the digits at `start` are the decimals of a number such as 0.45.
fn is_fraction(bytes: &[u8], start: usize) -> bool {
    start >= 2 && bytes[start - 1] == b'.' && bytes[start - 2].is_ascii_digit()
}

/// Checks length, a major issuer prefix and the Luhn checksum.
fn is_card_number(digits: &[u8]) -> bool {
    if !(13..=MAX_CARD_DIGITS).contains(&digits.len()) {
        return false;
    }
    let prefix = |length: usize| {
        digits[..length]
            .iter()
            .fold(0_u32, |number, digit| number * 10 + u32::from(*digit))
    };
    let issued = match digits.len() {
        13 => prefix(1) == 4,
        14 => matches!(prefix(2), 36 | 38 | 39) || matches!(prefix(3), 300..=305),
        15 => matches!(prefix(2), 34 | 37),
        _ => {
            prefix(1) == 4
                || matches!(prefix(2), 51..=55 | 62 | 65)
                || matches!(prefix(3), 644..=649)
                || matches!(prefix(4), 2221..=2720 | 3528..=3589 | 6011)
        }
    };
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(
            |(position, digit)| match (position % 2, u32::from(*digit)) {
                (1, digit) if digit > 4 => digit * 2 - 9,
                (1, digit) => digit * 2,
                (_, digit) => digit,
            },
        )
        .sum();
    issued && sum.is_multiple_of(10)
}
