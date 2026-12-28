//! Detection, precision and redaction with synthetic values only.
//!
//! Token-shaped values are assembled at run time so that no literal in this
//! file resembles a live credential.

use std::time::{Duration, Instant};

use memory_core::{Draft, Field, MemoryKind};
use memory_security::{Category, Finding, preview, scan};

/// A mixed-case alphanumeric filler of the given length.
fn filler(length: usize) -> String {
    "aB3dE6gH9jK2mN5p".chars().cycle().take(length).collect()
}

fn draft(content: &str) -> Draft {
    Draft {
        kind: MemoryKind::GeneralProjectKnowledge,
        title: "Deployment notes".into(),
        content: content.into(),
        tags: vec!["deploy".into()],
        sources: vec!["docs/deploy.md".into()],
        importance: 50,
        confidence: 50,
        expires_at: None,
    }
}

fn categories(content: &str) -> Vec<Category> {
    let findings = preview(&draft(content));
    assert!(findings.iter().all(|f| f.field == Field::Content));
    findings.into_iter().map(|f| f.category).collect()
}

#[track_caller]
fn assert_found(category: Category, content: &str) {
    let found = categories(content);
    assert!(found.contains(&category), "{content:?} gave {found:?}");
    assert!(scan(&draft(content)).is_err());
}

#[track_caller]
fn assert_clean(content: &str) {
    assert_eq!(categories(content), [], "{content:?}");
    assert_eq!(scan(&draft(content)), Ok(()));
}

#[test]
fn detects_provider_api_tokens() {
    for (prefix, length) in [
        ("sk-", 48),
        ("sk-proj-", 64),
        ("sk-svcacct-", 40),
        ("sk-ant-api03-", 80),
        ("sk-or-v1-", 64),
        ("ghp_", 36),
        ("gho_", 36),
        ("ghs_", 36),
        ("github_pat_", 70),
        ("glpat-", 20),
        ("xoxb-", 40),
        ("xapp-1-", 30),
        ("sk_live_", 24),
        ("AIza", 35),
        ("hf_", 34),
        ("npm_", 36),
        ("pypi-", 80),
        ("gsk_", 48),
        ("xai-", 60),
    ] {
        let token = format!("{prefix}{}", filler(length));
        assert_found(Category::ApiToken, &token);
        assert_found(Category::ApiToken, &format!("Call it with {token}, then."));
        assert_found(Category::ApiToken, &format!("first line\n{token}\nlast"));
        assert_found(Category::ApiToken, &format!(r#"{{"log":"a\n{token}"}}"#));
        assert_found(Category::ApiToken, &token.to_uppercase());
    }
    let sendgrid = format!("SG.{}.{}", filler(22), filler(43));
    assert_found(Category::ApiToken, &sendgrid);
}

#[test]
fn detects_oauth_tokens() {
    for prefix in ["ya29.", "1//0", "GOCSPX-"] {
        let token = format!("{prefix}{}", filler(40));
        assert_found(Category::OauthToken, &token);
    }
    for assignment in [
        "access_token=q7Zp2LwX",
        "https://example.com/callback?access_token=q7Zp2LwX&state=1",
        r#"{"refresh_token": "q7Zp2LwX"}"#,
        r#"{"clientSecret":"q7Zp2LwX"}"#,
        "OAUTH_CLIENT_SECRET: q7Zp2LwX",
        "id-token = 'q7Zp2LwX'",
    ] {
        assert_found(Category::OauthToken, assignment);
    }
}

#[test]
fn detects_json_web_tokens() {
    let head = format!("eyJ{}", filler(24));
    let body = format!("eyJ{}", filler(40));
    let signed = format!("{head}.{body}.{}", filler(43));
    let unsigned = format!("{head}.{body}.");
    let encrypted = format!("{head}..{}.{}.{}", filler(16), filler(60), filler(22));
    for token in [signed, unsigned, encrypted] {
        assert_found(Category::Jwt, &token);
        assert_found(Category::Jwt, &format!("session:\n  {token}\n"));
    }
}

/// Encodes short synthetic JSON the way a token library would.
fn base64url(text: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let encode = |chunk: &[u8]| {
        let bits = (0..3).fold(0, |bits, index| {
            bits << 8 | usize::from(chunk.get(index).copied().unwrap_or(0))
        });
        (0..=chunk.len())
            .map(|index| char::from(ALPHABET[bits >> (18 - 6 * index) & 63]))
            .collect::<String>()
    };
    text.as_bytes().chunks(3).map(encode).collect()
}

#[test]
fn detects_json_web_tokens_with_common_headers() {
    let body = base64url(r#"{"sub":"1"}"#);
    for header in [
        r#"{"alg":"none"}"#,
        r#"{"alg":"HS256"}"#,
        r#"{"alg": "HS256"}"#,
        r#"{"typ":"JWT","alg":"HS256"}"#,
        r#"{ "alg": "none" }"#,
        r#"{  "alg": "HS256" }"#,
        "{\"alg\":\n\"HS256\"}",
        "{\n\"alg\":\"HS256\"}",
        "{\n  \"alg\": \"HS256\"\n}",
        "{\r\n  \"alg\": \"HS256\"\r\n}",
        "{\t\"alg\":\"HS256\"}",
        "{\n\t\"alg\": \"HS256\"\n}",
    ] {
        let token = format!("{}.{body}.{}", base64url(header), filler(43));
        for text in [
            token.clone(),
            format!("session {token}"),
            format!("session\t{token}\r\n"),
            format!("session:\n  {token}\n"),
        ] {
            assert_found(Category::Jwt, &text);
        }
    }
}

#[test]
fn detects_ssh_keys() {
    let body = filler(64);
    for text in [
        format!("-----BEGIN {} PRIVATE KEY-----\n{body}", "OPENSSH"),
        format!("---- BEGIN {} ENCRYPTED PRIVATE KEY ----\n{body}", "SSH2"),
        format!("ssh-rsa AAAAB3NzaC1yc2E{body} dev@example.com"),
        format!("ssh-ed25519 AAAAC3NzaC1lZDI1{body}"),
        format!("ecdsa-sha2-nistp256 AAAAE2VjZHNh{body}"),
        format!("sk-ssh-ed25519@openssh.com AAAAGnNrLXNz{body}"),
    ] {
        assert_found(Category::SshKey, &text);
    }
}

#[test]
fn detects_private_key_and_certificate_markers() {
    for label in ["", "RSA ", "EC ", "ENCRYPTED ", "OPENSSH ", "PGP "] {
        for edge in ["BEGIN", "END", "begin"] {
            let marker = format!("before\n-----{edge} {label}PRIVATE KEY-----\nafter");
            assert_found(Category::PrivateKey, &marker);
        }
    }
    // A key embedded in JSON keeps its newlines escaped.
    let json = format!(r#"{{"pem":"-----BEGIN {}KEY-----\nMIIE"}}"#, "PRIVATE ");
    assert_found(Category::PrivateKey, &json);
    let age = format!("AGE-SECRET-KEY-1{}", filler(58));
    assert_found(Category::PrivateKey, &age);
    assert_found(Category::PrivateKey, "PuTTY-User-Key-File-3: ssh-ed25519");

    for label in ["CERTIFICATE", "TRUSTED CERTIFICATE", "PKCS7", "PKCS12"] {
        let marker = format!("-----BEGIN {label}-----\nMIID\n-----END {label}-----");
        assert_found(Category::Certificate, &marker);
    }
}

#[test]
fn detects_cloud_credentials() {
    for prefix in ["AKIA", "ASIA", "AROA"] {
        let id = format!("{prefix}{}", filler(16).to_uppercase());
        assert_found(Category::CloudCredential, &id);
        assert_found(Category::CloudCredential, &format!("aws_id={id};"));
    }
    let secret = filler(40);
    for text in [
        format!("aws_secret_access_key = {secret}"),
        format!("AWS_SECRET_ACCESS_KEY={secret}"),
        format!(r#"{{"SecretAccessKey": "{secret}"}}"#),
        format!("AWS_SESSION_TOKEN={secret}"),
        format!("AccountName=dev;AccountKey={secret}==;"),
        format!("SharedAccessKey={secret}="),
        format!("https://dev.blob.example.net/c?sv=2024&sig={secret}%3D"),
        format!("abc8Q~{}", filler(34)),
    ] {
        assert_found(Category::CloudCredential, &text);
    }
}

#[test]
fn detects_credential_assignments() {
    for text in [
        "password=hunter2",
        "PASSWORD = hunter2",
        "PassWord: hunter2",
        "password: swordfish",
        "password: swordfish\nhost: example.com",
        "{password: swordfish, host: example.com}",
        "password: hunter2 for staging",
        "db_password := `hunter2`",
        "export DB_PASSWORD='two words'",
        "DATABASE.PASSWD=hunter2",
        "passphrase: \"correct horse battery staple\"",
        "**Password:** hunter2",
        "`token`: q7Zp2LwX",
        r#"{"password":"hunter2"}"#,
        r#"{"password" : "hunter2"}"#,
        "{\"password\":\n  \"hunter2\"}",
        r#"{\"password\":\"hunter2\"}"#,
        r#"{"pin": 1, "password": 12345678}"#,
        r#"{"dbPassword": "hunter2"}"#,
        "{'api_key': 'q7Zp2LwX'}",
        "'token' => 'q7Zp2LwX',",
        r#"config["secret"] = "q7Zp2LwX""#,
        r#"let token: &'static str = "q7Zp2LwX";"#,
        r#"password: str = "hunter2""#,
        "Server=db;User Id=app;Pwd=hunter2;",
        "x-api-key: q7Zp2LwX",
        "encryptionKey=q7Zp2LwX",
        "DB_PASSWORD=Summer2026(!x",
        "password=Summer(2026)!",
        "password=%hunter",
        "password=${DB_PASSWORD:-hunter2}",
        "first password=${DB_PASSWORD}\nthen password=hunter2",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
}

#[test]
fn detects_pass_assignments() {
    for text in [
        "DB_PASS=q7Zp2LwX",
        "DB_PASS=swordfish",
        "DB_PASS=12345678",
        "DB_PASS: swordfish",
        "export SMTP_PASS='two words'",
        "db.pass = q7Zp2LwX",
        "db-pass: q7Zp2LwX",
        r#"{"dbPass": "swordfish"}"#,
        r#"auth: { user: "app", pass: "swordfish" }"#,
        r#"{"env":"USER=app\nPASS=swordfish"}"#,
        "user=app pass=swordfish",
        "user: app pass: hunter2",
        "pass: 12345678",
        "tool --pass swordfish",
        "tool --db-pass hunter2",
        "DB_PASS=${DB_PASS}\nSMTP_PASS=hunter2",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
}

#[test]
fn detects_credentials_that_resemble_directories() {
    for text in [
        "DB_PWD=/q7Zp2LwX9vKd4TnB8sRy",
        "SMTP_PWD=/q7Zp2LwX9vKd4TnB8sRy",
        "export DB_PWD=/q7Zp2LwX9vKd4TnB8sRy",
        "DB_PWD: /q7Zp2LwX9vKd4TnB8sRy",
        "db_pwd = /q7Zp2LwX9vKd4TnB8sRy",
        "db-pwd: /q7Zp2LwX9vKd4TnB8sRy",
        "db.pwd=/q7Zp2LwX9vKd4TnB8sRy",
        "dbPwd=/q7Zp2LwX9vKd4TnB8sRy",
        "tool --pwd=/q7Zp2LwX9vKd4TnB8sRy",
        r#"{"env":"USER=app\nDB_PWD=/q7Zp2LwX9vKd4TnB8sRy"}"#,
        "PWD=/srv/app\nDB_PWD=/q7Zp2LwX9vKd4TnB8sRy",
        // Connection strings.
        "Server=db;User Id=app;Pwd=/q7Zp2LwX9vKd4TnB8sRy;",
        "SERVER=db;UID=app;PWD=/q7Zp2LwX9vKd4TnB8sRy;",
        "PWD=/q7Zp2LwX;UID=demo;Server=db",
        "PWD=/q7Zp2LwX; Data Source = db",
        "SERVER=db; UID=app; PWD=/q7Zp2LwX9vKd4TnB8sRy;",
        "server=db; uid=app; pwd=/q7Zp2LwX9vKd4TnB8sRy;",
        "SERVER=db;\tUID=app;\tPWD=/q7Zp2LwX9vKd4TnB8sRy;",
        "SERVER=db; UID=app; \t PWD = /q7Zp2LwX9vKd4TnB8sRy;",
        "PWD=/srv/app\nSERVER=db; UID=app; PWD=/q7Zp2LwX9vKd4TnB8sRy",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
    // More spaces than the label patterns look back over.
    let spaces = " ".repeat(64);
    assert_found(
        Category::CredentialAssignment,
        &format!("SERVER=db; UID=app;{spaces}PWD=/q7Zp2LwX9vKd4TnB8sRy;"),
    );
}

#[test]
fn accepts_working_directories() {
    for text in [
        "PWD=/srv/app",
        "PWD=/srv/app; echo done",
        "PWD: /srv/app",
        "pwd: /srv/app",
        "export PWD=/srv/app",
        "HOME=/srv\nPWD=/srv/app\nOLDPWD=/srv/lib",
        r#"{"env":"HOME=/srv\nPWD=/srv/app"}"#,
        "Run with `PWD=/srv/app` set.",
        // A semicolon that does not make `PWD` a connection string key.
        "HOME=/srv;\nPWD=/srv/app",
        "cd /srv/app; export PWD=/srv/app",
        "cd /srv/app; OLDPWD=/srv/lib",
        "The build passed; pwd: /srv/app",
    ] {
        assert_clean(text);
    }
}

#[test]
fn detects_credentials_that_resemble_pass_rates() {
    for text in [
        "DB_PASS=4821/9073",
        "DB_PASS=48219073%",
        "SMTP_PASS=4821/9073",
        "export SMTP_PASS=48.21%9073",
        "DB_PASS: 4821/9073",
        "DB PASS: 4821/9073",
        "db-pass: 4821/9073",
        "dbPass=4821/9073",
        "PASS=4821/9073",
        "user: app pass: 4821/9073",
        "tool --pass 4821/9073",
        "LATESTS_PASS=4821/9073",
        r#"{"env":"USER=app\nDB_PASS=4821/9073"}"#,
        "tests_pass=120/120\nDB_PASS=4821/9073",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
}

#[test]
fn accepts_pass_rates() {
    for text in [
        "tests_pass=120/120",
        "tests_pass: 97.5%",
        "tests-pass: 120/120",
        "unit_tests_pass=120/120",
        "testsPass: 120/120",
        "unitTestsPass: 120/120",
        "Tests pass: 120/120",
        "All unit tests pass: 97.5%",
        r#"{"summary":"Done.\nTests pass: 120/120"}"#,
    ] {
        assert_clean(text);
    }
}

#[test]
fn detects_spaced_key_labels() {
    for text in [
        "API key: q7Zp2LwX",
        "API Key: abcdefghijklmnopqrstuvwxyz",
        "api key = q7Zp2LwX",
        "api key=swordfish",
        "**API key:** q7Zp2LwX",
        "API key: `q7Zp2LwX`",
        r#"{"API key": "swordfish"}"#,
        "API key: 1234567890",
        "API key: -q7Zp2LwX",
        "API key ID: q7Zp2LwX",
        "Secret key: q7Zp2LwX",
        "secret key=q7Zp2LwX",
        "Encryption key: q7Zp2LwX",
        "Private key: q7Zp2LwX",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
    for text in [
        "Access key: q7Zp2LwX",
        "Access key ID: q7Zp2LwX",
        "Secret access key: q7Zp2LwX",
    ] {
        assert_found(Category::CloudCredential, text);
    }
}

#[test]
fn detects_assignments_inside_ignored_values() {
    for text in [
        r#"token = login(password="hunter2")"#,
        r#"token: Optional[str] = login(password="hunter2")"#,
        "https://x.test/cb?token=${TOKEN}&password=hunter2",
        r#"url = "https://x.test/cb?token=${TOKEN}&password=hunter2""#,
        r#"token="${TOKEN}&password=hunter2""#,
        "token=***&password=hunter2",
        "token=<token>&secret={{secret}}&password=hunter2",
        "PWD=/srv/app?password=hunter2",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
    assert_found(
        Category::AuthorizationHeader,
        "Authorization: Bearer <token>;Authorization: Bearer q7Zp2LwX",
    );
    assert_found(
        Category::CredentialUri,
        "postgres://localhost:${PORT}/a,postgres://app:hunter2@localhost/b",
    );
}

#[test]
fn detects_assignments_with_type_annotations() {
    for text in [
        r#"password: Optional[str] = "hunter2""#,
        r#"password: Optional[str]="hunter2""#,
        r#"password: typing.Optional[str] = "hunter2""#,
        r#"password: Union[str, None] = "hunter2""#,
        r#"password: Optional[str] | None = "hunter2""#,
        r#"api_key: str | None = "q7Zp2LwX""#,
        "api_key: str | None = 'q7Zp2LwX'",
        r#"token: string | undefined = "q7Zp2LwX";"#,
        r#"const TOKEN: Option<&'static str> = "q7Zp2LwX";"#,
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
}

#[test]
fn detects_braced_connection_string_passwords() {
    for text in [
        "PWD={q7Zp;2LwX}",
        "PWD={q7Zp2LwX}",
        "Server=db;PWD={'q7Zp2LwX};",
        "Server=db;PWD={ q7Zp2LwX};",
        r#"Server=db;PWD={"q7Zp2LwX};"#,
        r"Server=db;PWD={\q7Zp2LwX};",
        "Server=db;PWD={{q7Zp2LwX};",
        "Server=db;PWD={`q7Zp2LwX};",
        "Server=db;UID=demo;PWD={q7Zp2LwX};",
        "Server=db; password = {two words}",
        "Pwd={q7Zp2LwX};Server=db",
        "UID=app;Pwd={q7}}abcdef}",
        "UID=app;PWD={{abc}}q7Zp2LwX};Database=main",
        "Driver={ODBC Driver 18 for SQL Server};Server=db;UID=app;PWD={q7Zp;2LwX};",
        "Server=db; Uid=app; Pwd = {q7Zp;2LwX}; Encrypt=yes",
        r#"conn = "DSN=main;UID=app;PWD={two words;x}""#,
        "Password={swordfish;}",
        "PWD={/srv;app}",
        // A doubled brace does not end the value.
        "PWD={q7}};Zp2LwX}",
        "PWD={q7Zp;2LwX}}};Encrypt=yes",
        "UID={app};PWD={pass;word};Database={main}",
        // Longer than the part that is judged.
        &format!("PWD={{q7Zp;{}}}", filler(400)),
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
}

#[test]
fn accepts_braces_around_other_values() {
    for text in [
        "Driver={ODBC Driver 18 for SQL Server};Server=db;UID={user};PWD={password};",
        "UID=app;PWD={${DB_PASSWORD}};Database=main",
        "UID=app;PWD={<your;password>};Database=main",
        r#"f"UID={user};PWD={{{password}}};Database={name}""#,
        "PWD={config.password};Database=main",
        "password={{ vault_password }}",
        "Pwd={{ vault.user_key }};Server=db",
        "const password = { minLength: 12 };",
        "<Login token={session.token} password={password} />;",
        r#"token = {"kind": "a;b"}"#,
        "type Token = { kind: string; text: string };",
        "type Token = {kind: string; text: string};",
        "let token = { let next = lexer.next(); next };",
        "secret: {a; b; c; d}",
    ] {
        assert_clean(text);
    }
}

#[test]
fn detects_bare_values_on_the_next_line() {
    for text in [
        // JSON numbers.
        "{\"password\":\n  12345678}",
        "{\"password\":\n12345678}",
        "{\"password\":\r\n\t12345678\r\n}",
        "{\"pin\": 1, \"password\":\n  12345678, \"host\": \"db\"}",
        "{\"password\":\n  -1234.5e6 ,\n  \"host\": \"db\"}",
        "password:\n12345678",
        // YAML scalars.
        "quarkus.datasource.reporting.jdbc.password:\n  hunter2",
        "nested:\n  \"quarkus.datasource.reporting.jdbc.password\":\n    hunter2",
        "password:\n  hunter2",
        "password:\n  swordfish\n",
        "password:\r\n  hunter2\r\nhost: example.com",
        "password: \n\n  hunter2",
        "password:\n  hunter2  # staging",
        "password:\n  q7Zp,2LwX",
        "\"password\":\n  hunter2",
        "db:\n  password:\n    hunter2\n  host: example.com",
        "users:\n  - password:\n      hunter2",
        "password: |\n  hunter2",
        "password: |-\n  q7Zp2LwX x9",
        "password: >-\n  two long words",
        "db:\n  password: |\n    a long passphrase",
        "password: |\r\n  a long phrase",
        "password: >-\n  hunter2\nhost: example.com",
        "API key:\n  q7Zp2LwX",
        "password:\n  ${DB_PASSWORD}\ntoken:\n  q7Zp2LwX",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
    assert_found(Category::OauthToken, "client_secret:\n  q7Zp2LwX");
}

#[test]
fn accepts_other_text_on_the_line_after_a_label() {
    for text in [
        // Nested or empty keys.
        "db:\n  password: |\n  host: example.com",
        "db:\n  password: >-\n\n  port: 4321",
        "secret:\n  name: app-credentials\n  key: value",
        "secret:\n  metadata:\n    name: app",
        "auth:\n  password:\n  token:\n  host: example.com",
        "password:\nhost: example.com",
        "token:\n  type: string\n  description: |\n    The session token.",
        // Placeholders and paths.
        "password:\n  ${DB_PASSWORD}",
        "password:\n  required",
        "{\"password\":\n  null}",
        "API key:\n  rotated",
        "Private key:\n  ~/.ssh/id_ed25519",
        "pwd:\n  /srv/app",
        "Tests pass:\n  120/120",
        // Prose.
        "Password:\nRotated every 90 days.",
        "Token:\n\nLexer output is cached.",
        "Password:\n  must be rotated every 90 days",
        "Token:\n  2026 was the last rotation",
        "The parser reads one token:\n  identifier",
        // Code.
        "if token:\n    return",
        "class Token:\n    pass",
        "if not token:\n    sys.exit(1)",
        "token:\n\t./scripts/token.sh",
        "token:\n    response.data.token,",
        // Only a colon continues on the next line.
        "TOKEN=\nHOST=example.com",
        "tool --token \n  example.com",
    ] {
        assert_clean(text);
    }
}

#[test]
fn detects_command_line_flags() {
    for text in [
        "tool --password hunter2",
        "tool --password swordfish",
        "tool --password swordfish mydb",
        "tool --password hunter2 --host example.com",
        "tool --password  hunter2",
        "tool --password 'two words'",
        r#"tool --password "hunter2""#,
        "tool --password=hunter2",
        "Run `tool --db-password hunter2` first.",
        "tool --token q7Zp2LwX",
        "tool --api-key q7Zp2LwX",
        "tool --password --token q7Zp2LwX",
        "tool --token $TOKEN --password hunter2",
        "--password hunter2",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
    assert_found(
        Category::OauthToken,
        "tool --client-secret q7Zp2LwX --id app",
    );
}

#[test]
fn detects_uris_with_credentials() {
    for text in [
        "postgres://app:hunter2@db.example.com:5432/main",
        "PostgreSQL://app:hunter2@localhost/main",
        "postgresql+asyncpg://app:hunter2@localhost/main",
        "mysql://root:pa/ss@localhost/main",
        "mongodb+srv://app:hunter2@cluster.example.net/?w=majority",
        "redis://:hunter2@localhost:6379/0",
        "amqp://guest:guest@localhost",
        "https://app:hunter2@example.com/path",
        "url:\n  postgres://app:hunter2@localhost/main\n",
        "app:hunter2@tcp(localhost:3306)/main",
    ] {
        assert_found(Category::CredentialUri, text);
    }
}

#[test]
fn detects_authorization_values() {
    for text in [
        "Authorization: Bearer q7Zp2LwX",
        "authorization: bearer q7Zp2LwX",
        "AUTHORIZATION: BASIC dXNlcjpwYXNz",
        "Proxy-Authorization: Basic dXNlcjpwYXNz",
        r#"{"Authorization": "Bearer q7Zp2LwX"}"#,
        r#"{\"Authorization\": \"Bearer q7Zp2LwX\"}"#,
        r#".header("Authorization", "Bearer q7Zp2LwX")"#,
        "curl -H 'Authorization: token q7Zp2LwX' https://example.com",
        "GET / HTTP/1.1\r\nAuthorization:\r\n Bearer q7Zp2LwX\r\n",
        "Authorization: aB3dE6gH9jK2mN5paB3d",
        "Send Bearer aB3dE6gH9jK2mN5paB3d with it",
        // Values without a digit.
        "Authorization: Bearer swordfish",
        "Authorization: Bearer abcdefghijklmnop for staging",
        "Authorization: abcdefghijklmnopqrstuvwxyz",
        "Authorization: abcdefghijklmnopqrstuvwxyz for staging",
        "Authorization: AbCdEfGhIjKlMnOpQrStUvWx",
        "Authorization: AbCdEfGh/IjKlMnOp+QrStUvWx==",
        "Authorization: correct-horse-battery-staple",
        "authorization=swallowtailtelescope",
        r#"{"Authorization": "abcdefghijklmnopqrstuvwxyz"}"#,
        "curl -H 'Authorization: abcdefghijklmnopqrstuvwxyz' https://example.com",
    ] {
        assert_found(Category::AuthorizationHeader, text);
    }
}

#[test]
fn detects_payment_cards() {
    for card in [
        "4111111111111111",
        "4111 1111 1111 1111",
        "4111-1111-1111-1111",
        "4111 1111-1111 1111",
        "4222222222222",
        "5555 5555 5555 4444",
        "2223003122003222",
        "3782 822463 10005",
        "378282246310005",
        "3056 930902 5904",
        "6011-1111-1111-1117",
        "3530111333300000",
    ] {
        assert_found(Category::PaymentCard, card);
        assert_found(Category::PaymentCard, &format!("Paid with {card}."));
        assert_found(Category::PaymentCard, &format!("card:\n{card}\n12/30 123"));
        // An unrelated leading number must not hide the card.
        assert_found(Category::PaymentCard, &format!("order 100 {card}"));
    }
}

#[test]
fn accepts_ordinary_text() {
    for text in [
        "Use SQLite with FTS5. Store one project per file.",
        "The token budget is 4096 and max_tokens=8192.",
        "Tokens: 1200 in, 300 out. token_count: 1500",
        "Password policy requires rotation every 90 days.",
        "Password: must be rotated every 90 days",
        "Token: the lexer emits one per word",
        "Secret scanning runs before each save.",
        "The secret-key rotation task is done.",
        "password_hash: argon2id with 64 MiB",
        "password=${DB_PASSWORD} token=$API_TOKEN secret=<your-secret>",
        "password: ${{ secrets.DB_PASSWORD }}",
        r#"{"password": "<password>", "token": "[REDACTED]", "secret": "********"}"#,
        r#"{"token": null, "password": "", "secret": {"type": "object"}}"#,
        "struct Login { password: String, token: Option<String>, secret: &str }",
        "let token = lexer.next_token();",
        r#"password = os.environ["DB_PASSWORD"]"#,
        "connect(password=password, token=self.token)",
        "if token == expected { return token != other; }",
        "Token::Literal and token::Kind are enums.",
        "PWD=/srv/app",
        "Authorization: Bearer <token>",
        "Authorization: Bearer $TOKEN",
        "Authorization: Bearer tokens are checked in middleware",
        "authorization: enabled",
        "Authorization: see src/auth/policy_v2.rs",
        "Bearer authentication-and-authorization is described below.",
        "postgres://localhost:5432/main and postgres://app@localhost/main",
        "postgres://app:${DB_PASSWORD}@localhost/main",
        "http://localhost:4873/@scope/package and https://example.com:8443/a?b=c@d",
        "git@github.com:owner/repository.git",
        "Use the ssh-rsa or ssh-ed25519 algorithm.",
        "The PEM file starts with BEGIN PRIVATE KEY and holds a certificate.",
        "sk-learn-compatible-estimators-for-tabular-data",
        "risk-assessmentdocumentationforrelease",
        "npm_config_registry and hf_transfer are settings.",
        "Commit 9fceb02d0ae598e95dc970b74767f19372d61af8",
        "id 550e8400-e29b-41d4-a716-446655440000",
        "Ein Größenlimit gilt für 日本語 🦀 text.",
        "Ran 2026-12-27 11:26:00, epoch 1798370760, 1798370760000 ms",
        "Call +1 415 555 0100 or +44 20 7946 0958",
        "sizes 4096 8192 16384 32768 65536",
        "4111 1111 1111 1112 fails its checksum",
        "ratio 0.4111111111111111",
        "long 41111111111111111111111111",
        "4 111 111 111 111 111",
    ] {
        assert_clean(text);
    }
}

#[test]
fn accepts_placeholders_and_code_around_assignments() {
    for text in [
        "https://x.test/cb?token=${TOKEN}&password=${PASSWORD}",
        "https://x.test/cb?token=***&password=***",
        "token = login(password=password)",
        r#"token = login(password=os.environ["DB_PASSWORD"])"#,
        "password: Optional[str] = None",
        "password: Optional[str] = Field(default=None)",
        r#"api_key: str | None = os.getenv("API_KEY")"#,
        r#"api_key: str | None = """#,
        "token: string | undefined;",
        "if not token:\n    error_message = \"Sign in first\"",
        "postgres://localhost:${PORT}/a,postgres://app:${DB_PASSWORD}@localhost/b",
    ] {
        assert_clean(text);
    }
}

#[test]
fn accepts_prose_and_placeholders_around_pass() {
    for text in [
        "DB_PASS=${DB_PASS} SMTP_PASS=$SMTP_PASS pass=<password>",
        "DB_PASS=your_password API_PASS=******** pass=xxxxxxxx",
        r#"db_pass = os.environ["DB_PASS"]"#,
        "auth: { user, pass: process.env.SMTP_PASS }",
        "BYPASS=q7Zp2LwX compass: q7Zp2LwX",
        "First pass: tokenization\nSecond pass: parsing",
        "Two-pass: lexing, then parsing.",
        "Tests pass: 120/120, coverage 97.5%",
        "tests_pass=120/120",
        "Tests pass: `cargo test -p memory-security`",
        "All checks pass => merge",
        "Both tests pass. They pass quickly and bypass the cache.",
        "Use --pass with care.",
    ] {
        assert_clean(text);
    }
}

#[test]
fn accepts_passing_test_results() {
    for text in [
        "--- PASS: TestLogin (0.00s)",
        "--- PASS: TestLogin (0.00s)\r\n--- PASS: TestHTTPServer (12.34s)\r\nPASS\r\n",
        "=== RUN   TestLogin\n--- PASS: TestLogin (0.00s)\nPASS\n",
        "PASS: test_login",
        "PASS: test_login_rejects_expired_session\n",
    ] {
        assert_clean(text);
    }
}

#[test]
fn detects_pass_assignments_that_resemble_test_results() {
    for text in [
        "DB_PASS: TestLogin",
        "DB_PASS: test_login",
        "DB PASS: test_login",
        "--- DB_PASS: TestLogin (0.00s)",
        "PASS=TestLogin",
        "PASS=test_login",
        "PASS = test_login",
        "pass: test_login",
        "PASS: 'test_login'",
        "PASS: test_q7zp2lwx",
        "PASS: test_login!",
        "PASS: test_abcdefghijklmnopqrstuvwxyz",
        "USER: app\nPASS: test_login",
        "PASS: test_login\nUSER: app",
        "auth:\n  PASS: test_login",
        "--- PASS: hunter2 (0.00s)",
        "--- PASS: TestLogin hunter2",
        "user: app --- PASS: TestLogin (0.00s)",
        "--- PASS: TestLogin (0.00s) password=hunter2",
        "--- PASS: TestLogin (0.00s)\nDB_PASS: TestLogin",
    ] {
        assert_found(Category::CredentialAssignment, text);
    }
}

#[test]
fn accepts_prose_and_placeholders_around_spaced_key_labels() {
    for text in [
        "API key: <your-api-key>",
        "API key: ${API_KEY}",
        "API key: your-api-key",
        "API key: [REDACTED]",
        "API key: ********",
        "API key: required",
        "API key: rotated",
        "API key: stored in the system keychain",
        "API key: OPENAI_API_KEY",
        "API key: `OPENAI_API_KEY`",
        "Private key: ~/.ssh/id_ed25519",
        "Private key: ./deploy.pem",
        "Signing key: Ed25519",
        "Encryption key: 256-bit",
        "The API key rotation runs weekly and each access key expires.",
        "Pass --secret key material on standard input.",
    ] {
        assert_clean(text);
    }
}

#[test]
fn accepts_command_line_documentation() {
    for text in [
        "tool --password VALUE --token TOKEN",
        "tool --password PASSWORD --api-key YOUR_API_KEY --token API_TOKEN",
        "tool --password=PASSWORD --token=<token>",
        "tool --password <password> --token [TOKEN]",
        r#"tool --password "$DB_PASSWORD" --token ${TOKEN}"#,
        r#"tool --token "$(gh auth token)" --password $PASSWORD"#,
        "tool --password *** --token ...",
        "tool --password --host example.com",
        "tool --password-stdin --token-file token.txt --max-tokens 4096",
        "tool --private-key ./deploy.pem --credentials config/service.json",
        "docker build --secret id=npmrc,src=.npmrc .",
        "Pass the --token flag. The --password option is optional.",
        "Use --token with care, --password when needed and --secret instead.",
        "Set `--token` before `--password` in scripts.",
        "      --token string      API token\n      --password          Prompt for a password",
        "The password prompt and the token budget are separate.",
    ] {
        assert_clean(text);
    }
}

#[test]
fn accepts_authorization_documentation() {
    for text in [
        "Authorization: role-based-access-control",
        "Authorization: organization-administrators only",
        "Authorization: Cross-organization access is blocked",
        "authorization: requires_admin_role",
        "authorization: AuthorizationPolicyBuilder,",
        "fn check(authorization: HttpServletRequest)",
        "authorization = build_signed_value(payload)",
        "authorization = crate::session::load(id)",
        "Authorization: docs/security/session-handling.md",
        "Authorization: YOUR_API_TOKEN_HERE",
        "Authorization: INSERT_TOKEN_VALUE",
        "Authorization: xxxxxxxxxxxxxxxxxxxx",
        "Authorization: --------------------",
        r#"allow_headers = ["Authorization", "X-Requested-With"]"#,
        "Authorization covers authentication, sessions and permissions.",
    ] {
        assert_clean(text);
    }
}

#[test]
fn scans_every_text_field() {
    let token = format!("ghp_{}", filler(36));
    let clean = draft("Nothing sensitive.");
    for (field, draft) in [
        (
            Field::Title,
            Draft {
                title: token.clone(),
                ..clean.clone()
            },
        ),
        (Field::Content, draft(&token)),
        (
            Field::Tags,
            Draft {
                tags: vec!["ok".into(), token.clone()],
                ..clean.clone()
            },
        ),
        (
            Field::Sources,
            Draft {
                sources: vec!["ok".into(), token.clone()],
                ..clean.clone()
            },
        ),
    ] {
        let finding = Finding {
            category: Category::ApiToken,
            field,
        };
        assert_eq!(preview(&draft), [finding]);
        assert_eq!(scan(&draft), Err(finding));
    }
}

#[test]
fn preview_lists_distinct_findings_and_scan_returns_the_first() {
    let mut draft = draft("password=hunter2 password=hunter3 4111 1111 1111 1111");
    draft.tags = vec!["token=q7Zp2LwX".into(), "token=w8Yq3MxC".into()];
    let expected = [
        (Category::CredentialAssignment, Field::Content),
        (Category::PaymentCard, Field::Content),
        (Category::CredentialAssignment, Field::Tags),
    ]
    .map(|(category, field)| Finding { category, field });
    assert_eq!(preview(&draft), expected);
    assert_eq!(scan(&draft), Err(expected[0]));
}

#[test]
fn findings_never_contain_the_match() {
    let mut draft = draft("password=hunter2 card 4111 1111 1111 1111");
    draft.tags = vec!["PWD={hunter2;x}".into(), "password:\n  hunter2".into()];
    draft.sources = vec!["postgres://app:hunter2@localhost/main".into()];
    let mut output = format!("{:?}", preview(&draft));
    for finding in preview(&draft) {
        output += &format!("{finding} {finding:?} {finding:#?}");
    }
    let error = scan(&draft).unwrap_err();
    output += &format!("{error} {error:?}");
    for private in ["hunter2", "4111", "localhost", "password="] {
        assert!(!output.contains(private), "{output}");
    }
    assert!(output.contains("content may contain sensitive data: credential assignment"));
}

#[test]
fn handles_the_largest_field_of_adversarial_text() {
    for unit in [
        "a",
        "1",
        "4111 ",
        "password",
        "token:",
        "://:",
        "-----BEGIN ",
        "🦀",
    ] {
        let text = unit.repeat(memory_core::MAX_CONTENT_BYTES / unit.len());
        preview(&draft(&text));
        assert_found(Category::CredentialUri, &format!("{text} x://a:hunter2@b"));
    }
}

#[test]
fn rescanning_ignored_values_stays_linear() {
    // Each value is ignored and runs on through every later assignment.
    for unit in [
        "token=***",
        "token=${T}",
        "token='***token=\"***token=`***",
        "token=login(",
        "token: a[token]=",
        "token: ",
        "pass: ",
        "db_pass=***",
        "api key: ",
        "token=\\",
        "--token ",
        "--token -",
        "authorization=",
        "authorization: token ***",
        "bearer aaaaaaaaaaaaaaaa",
        "postgres://a:${P}",
        "PWD=/srv \t ",
        "token={a.b",
        "token={a}};",
        "token:\n",
        "token:\n  a b c d",
        "token: |\n    ",
        "- - 'token:\n\n",
    ] {
        // Beyond a valid field, so that quadratic work far exceeds the limit.
        let text = unit.repeat(8 * memory_core::MAX_CONTENT_BYTES / unit.len());
        let started = Instant::now();
        let found = categories(&format!("{text} password=hunter2"));
        let elapsed = started.elapsed();
        assert!(found.contains(&Category::CredentialAssignment), "{unit:?}");
        assert!(elapsed < Duration::from_secs(5), "{unit:?} {elapsed:?}");
    }
}
