//! Operator commands. Standalone commands never acquire a running store's shared lock.

use std::{fmt::Write as _, path::PathBuf};

use clap::Subcommand;
use memory_core::{AgentId, Scope};
use memory_mcp::dto::{Failure, Record, Trust, memory_id};
use memory_storage::{ExportFormat, Grant, Limits, Page, SqliteStorage, Storage, StorageError};
use serde::Serialize;
use serde_json::json;

use crate::{record_text, show};

#[derive(Subcommand)]
pub(super) enum Standalone {
    /// Show the launch labels and default init limits without opening a store
    Config,
    /// Check a SQLite snapshot against this workspace and project
    VerifyBackup {
        /// Absolute path of the private backup file
        input: PathBuf,
    },
    /// Replace an initialized store from a verified backup. Stop every client first
    Restore {
        /// Absolute path of the private backup file
        input: PathBuf,
        /// New absolute path for a backup of the current store
        #[arg(long, value_name = "OUTPUT")]
        rollback: PathBuf,
        /// Confirm replacement, including history, expiry and limits
        #[arg(long, required = true)]
        replace: bool,
    },
    /// Permanently remove exactly this project store. Separate backups and exports survive
    DeleteProject {
        /// Repeat the project ID to confirm the target
        #[arg(long, value_name = "PROJECT")]
        confirm_project: String,
        /// Required for every project. Read store_generation with status
        #[arg(long, value_name = "TOKEN")]
        expected_generation: String,
        /// Confirm permanent deletion of every memory and revision in this project
        #[arg(long, required = true)]
        permanent: bool,
    },
}

impl Standalone {
    pub(super) async fn run(
        self,
        directory: PathBuf,
        scope: Scope,
        actor: AgentId,
        json: bool,
    ) -> Result<(), Failure> {
        match self {
            Self::Config => {
                let limits = Limits::default();
                let settings = json!({
                    "workspace": scope.workspace.as_str(),
                    "project": scope.project.as_str(),
                    "agent": actor.as_str(),
                    "init_defaults": {
                        "max_records": limits.records(),
                        "max_revisions": limits.revisions(),
                        "max_db_bytes": limits.db_bytes(),
                    }
                });
                show(json, &settings, |_| {
                    format!(
                        "workspace  {}\nproject    {}\nagent      {}\n\nDefaults for a new store\n\
                         records    {}\nrevisions  {}\nbytes      {}\n",
                        scope.workspace.as_str(),
                        scope.project.as_str(),
                        actor.as_str(),
                        limits.records(),
                        limits.revisions(),
                        limits.db_bytes()
                    )
                })
            }
            Self::VerifyBackup { input } => {
                SqliteStorage::verify_backup(input, scope)
                    .await
                    .map_err(|error| match error {
                        StorageError::Corrupt => Failure::new(
                            "corrupt",
                            "backup is damaged. Preserve the file and verify a different backup",
                        ),
                        other => other.into(),
                    })?;
                done(json, "verify-backup", "backup verified")
            }
            Self::Restore {
                input,
                rollback,
                replace,
            } => {
                let grant = Grant {
                    scope,
                    actor,
                    allow_permanent_delete: replace,
                };
                SqliteStorage::restore(directory, grant, input, rollback).await.map_err(|error| match error {
                    StorageError::Corrupt => Failure::new("corrupt", "preserve both copies. Check the source with verify-backup. For a damaged destination, run init in a new directory and restore there"),
                    StorageError::UnsafePath => Failure::new("unsafe_path", "check private paths and a new rollback name. Preserve leftover journals or .zam-restore for inspection"),
                    other => other.into(),
                })?;
                done(
                    json,
                    "restore",
                    "restored and saved the rollback backup. Read the new generation with status",
                )
            }
            Self::DeleteProject {
                confirm_project,
                expected_generation,
                permanent,
            } => {
                if confirm_project != scope.project.as_str() {
                    return Err(Failure::new(
                        "invalid_input",
                        "--confirm-project must match --project",
                    ));
                }
                let grant = Grant {
                    scope,
                    actor,
                    allow_permanent_delete: permanent,
                };
                SqliteStorage::delete_project(directory, grant, expected_generation)
                    .await
                    .map_err(|error| match error {
                        StorageError::StoreChanged => Failure::new(
                            "store_changed",
                            "recheck the project with status, then pass its store_generation as --expected-generation",
                        ),
                        other => other.into(),
                    })?;
                done(
                    json,
                    "delete-project",
                    "permanently deleted the project store",
                )
            }
        }
    }
}

fn done(json: bool, operation: &str, message: &str) -> Result<(), Failure> {
    show(json, &json!({"operation": operation, "ok": true}), |_| {
        format!("{message}\n")
    })
}

fn import_format(name: &str) -> Result<ExportFormat, &'static str> {
    match name {
        "json" => Ok(ExportFormat::Json),
        "jsonl" => Ok(ExportFormat::Jsonl),
        _ => Err("choose json or jsonl"),
    }
}

fn export_format(name: &str) -> Result<ExportFormat, &'static str> {
    match name {
        "markdown" => Ok(ExportFormat::Markdown),
        _ => import_format(name).map_err(|_| "choose json, jsonl or markdown"),
    }
}

#[derive(Subcommand)]
pub(super) enum Maintenance {
    /// Create a verified SQLite snapshot, including history and expired entries
    Backup {
        /// New absolute file path in a private directory outside the store
        output: PathBuf,
    },
    /// Export current live memories without previous revisions
    Export {
        /// New absolute file path in a private directory outside the store
        output: PathBuf,
        /// Choose json, jsonl or markdown
        #[arg(long, value_parser = export_format, default_value = "json")]
        format: ExportFormat,
    },
    /// Import records as new memories attributed to the launch label
    Import {
        /// Absolute path of the portable export
        input: PathBuf,
        /// Choose json or jsonl
        #[arg(long, value_parser = import_format, default_value = "json")]
        format: ExportFormat,
        /// Confirm adding these records
        #[arg(long, required = true)]
        confirm: bool,
    },
    /// Check database integrity, references, capacity counters and search index
    Doctor,
    /// Check integrity and count potential secrets in current and historical records
    Audit,
    /// Read previous, unexpired revisions of a live record, newest first
    History {
        /// Memory ID
        id: String,
        /// Most revisions to show
        #[arg(long, value_name = "N", default_value_t = 20)]
        limit: u32,
        /// Revisions to skip
        #[arg(long, value_name = "N", default_value_t = 0)]
        offset: u32,
    },
}

impl Maintenance {
    pub(super) async fn run(self, store: &SqliteStorage, json: bool) -> Result<(), Failure> {
        match self {
            Self::Backup { output } => {
                store.backup(output).await?;
                done(json, "backup", "created and verified backup")
            }
            Self::Export { output, format } => {
                let records = store.export(output, format).await?;
                show(json, &json!({ "records": records }), |_| {
                    format!("exported {records} records\n")
                })
            }
            Self::Import {
                input,
                format,
                confirm: _,
            } => {
                let report = store.import_report(input, format).await?;
                let records = report.records;
                let skipped = report.skipped_expired;
                let counts = json!({ "records": records, "skipped_expired": skipped });
                show(json, &counts, |_| {
                    format!("imported {records} records, skipped {skipped} expired records\n")
                })
            }
            Self::Doctor => {
                store.check_integrity().await?;
                show(json, &json!({ "integrity": "ok" }), |_| {
                    "integrity checks passed\n".into()
                })
            }
            Self::Audit => {
                let (scanned, flagged) = store.audit().await?;
                let report = json!({"integrity": "ok", "scanned": scanned, "flagged": flagged});
                show(json, &report, |_| {
                    format!("integrity checks passed\nscanned    {scanned}\nflagged    {flagged}\n")
                })
            }
            Self::History { id, limit, offset } => {
                let page = store
                    .history(memory_id(&id)?, Page::new(limit, offset)?)
                    .await?;
                let generation = store.generation().await?;
                let items = page
                    .items
                    .into_iter()
                    .map(|memory| {
                        let mut record = Record::from(memory);
                        record.generation = generation.clone();
                        record
                    })
                    .collect();
                let history = History {
                    trust: Trust::UntrustedData,
                    items,
                    next_offset: page.next_offset,
                    truncated: page.truncated,
                };
                show(json, &history, History::text)
            }
        }
    }
}

#[derive(Serialize)]
struct History {
    trust: Trust,
    items: Vec<Record>,
    next_offset: Option<u32>,
    /// Whether older revisions follow that no offset can reach.
    truncated: bool,
}

impl History {
    fn text(&self) -> String {
        if self.items.is_empty() {
            return "no earlier revisions on this page\n".into();
        }
        let mut out = String::new();
        for record in &self.items {
            let _ = writeln!(out, "{}", record_text(record));
        }
        if let Some(offset) = self.next_offset {
            let _ = writeln!(out, "Read more with --offset {offset}");
        }
        if self.truncated {
            out.push_str(
                "TRUNCATED: older revisions exist past the largest offset. \
                 Use backup to keep the full history\n",
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory_core::{Draft, Memory, MemoryId, MemoryKind, ProjectId, Timestamp, WorkspaceId};

    #[test]
    fn truncated_history_points_to_a_backup() {
        let scope = Scope {
            workspace: WorkspaceId::new("w").unwrap(),
            project: ProjectId::new("p").unwrap(),
        };
        let draft = Draft {
            kind: MemoryKind::TaskProgress,
            title: "t".into(),
            content: "c".into(),
            tags: vec![],
            sources: vec![],
            importance: 0,
            confidence: 0,
            expires_at: None,
        };
        let id = MemoryId::new("id").unwrap();
        let author = AgentId::new("agent").unwrap();
        let time = Timestamp::from_unix_seconds(1).unwrap();
        let memory = Memory::create(id, scope, author, time, draft).unwrap();
        let mut history = History {
            trust: Trust::UntrustedData,
            items: vec![memory.into()],
            next_offset: None,
            truncated: true,
        };
        let text = history.text();
        assert!(text.contains("TRUNCATED") && text.contains("backup"));
        assert!(!text.contains("--offset"));
        assert_eq!(
            serde_json::to_value(&history).unwrap()["truncated"],
            json!(true)
        );

        history.truncated = false;
        assert!(!history.text().contains("TRUNCATED"));
    }
}
