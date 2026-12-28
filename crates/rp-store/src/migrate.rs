//! 旧数据迁移框架：migrate / verify / rollback。
//!
//! 设计要点：
//! - 旧目录只读：先把旧 SQLite（db+wal+shm 三件套）复制到 staging，再打开副本，保证 WAL 回放且不碰源。
//! - 幂等：源指纹（各源文件 sha256 有序摘要）+ 每步自检（目标已一致则跳过写入）；重复运行不重复写。
//! - 失败可恢复：所有写盘都是 tmp + 原子替换；每步完成即写 journal；中断后重跑自动清理残留并续做。
//! - 可回滚：迁移前把旧数据完整复制到 new_root/backup/<ts>/（含 MANIFEST），旧目录始终不动；
//!   rollback() 把新目录产物移入 rollback-<ts>/，备份原样保留。
//! - H2：Java 专有格式，不迁移；但识别其中用户数据表并在报告里给出导出命令（见 h2_cache）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::checksum::{sha256_bytes, sha256_file};
use crate::error::{IoContext, JsonContext, Result, StoreError};
use crate::h2_cache::{self, H2ExportResult, H2Inventory};
use crate::legacy_sqlite::{self, CopyReport, LegacySqlite, TableDigest, USER_TABLES};
use crate::leveldb_settings::{self, LocalStorageMigrationReport};
use crate::user_store::{merge_variants, MergeReport, UserStore, UserStoreVariant, VariantSummary};

/// 迁移 journal 文件名（新目录下）。
pub const JOURNAL_FILE: &str = ".rp-migration-state.json";
/// 迁移报告文件名（新目录下）。
pub const REPORT_FILE: &str = "migration-report.json";
/// 新 SQLite 文件名。
pub const NEW_DB_FILE: &str = "rankpeek.db";
/// 新用户标签目录。
pub const USER_STORE_DIR: &str = "user-store";
/// 新用户标签文件名。
pub const USER_STORE_FILE: &str = "rankpeek-user-store.json";
/// 新设置目录。
pub const SETTINGS_DIR: &str = "settings";
/// 备份目录。
pub const BACKUP_DIR: &str = "backup";
/// staging 目录。
pub const STAGING_DIR: &str = "staging";
/// 回滚目录前缀。
pub const ROLLBACK_PREFIX: &str = "rollback-";

/// 从 Electron userData 迁移的设置/状态文件（相对 electron_user_data 目录）。
pub const SETTINGS_FILES: &[&str] = &[
    "window-bounds.json",
    "opgg-window-bounds.json",
    "hextech-overlay.json",
    "hextech-overlay-bounds.json",
    "install-id",
    "hextech/contribution-state.json",
];

const STEP_NAMES: &[&str] = &[
    "preflight",
    "backup",
    "stage_legacy_sqlite",
    "migrate_sqlite",
    "migrate_user_store",
    "migrate_settings",
    "migrate_local_storage",
];

/// H2 导出参数（可选；提供后迁移会把 H2 用户数据导出成 SQL 供人工处理）。
#[derive(Debug, Clone)]
pub struct H2ExportOptions {
    /// java.exe 路径。
    pub java_exe: PathBuf,
    /// h2-2.3.232.jar 路径。
    pub h2_jar: PathBuf,
    /// 输出 SQL 路径。
    pub output_sql: PathBuf,
}

/// 迁移选项。
#[derive(Debug, Clone)]
pub struct MigrateOptions {
    /// 旧后端数据根（含 user-store/cache/hextech），通常为 ~/.rankpeek。
    pub old_root: PathBuf,
    /// Electron userData（含 rankpeek.db 与设置 JSON），通常为 %APPDATA%/RankPeek。
    pub electron_user_data: PathBuf,
    /// 新存储根目录。
    pub new_root: PathBuf,
    /// 是否在迁移前备份旧数据（默认 true）。
    pub backup: bool,
    /// 测试用故障注入：在第 N 个步骤完成后返回错误（0 基）。
    pub fail_after_step: Option<usize>,
    /// 测试用故障注入：复制到第 N 行时中断（模拟写一半崩溃）。
    pub fail_after_sqlite_rows: Option<u64>,
    /// 可选：自动执行 H2 用户数据导出。
    pub h2_export: Option<H2ExportOptions>,
}

impl MigrateOptions {
    /// 创建默认选项（备份开启）。
    pub fn new(
        old_root: impl Into<PathBuf>,
        electron_user_data: impl Into<PathBuf>,
        new_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            old_root: old_root.into(),
            electron_user_data: electron_user_data.into(),
            new_root: new_root.into(),
            backup: true,
            fail_after_step: None,
            fail_after_sqlite_rows: None,
            h2_export: None,
        }
    }
}

/// 步骤状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    /// 本次执行完成。
    Done,
    /// 已存在且内容一致，本次跳过写入。
    Skipped,
    /// 失败。
    Failed,
}

/// 单步报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepReport {
    /// 步骤名。
    pub name: String,
    /// 状态。
    pub status: StepStatus,
    /// 细节说明。
    pub detail: Option<String>,
    /// 涉及行数。
    pub rows: Option<u64>,
    /// 产物 sha256。
    pub sha256: Option<String>,
}

/// 表级摘要对比。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableDigestCompare {
    /// 表名。
    pub table: String,
    /// 源行数。
    pub source_rows: u64,
    /// 目标行数。
    pub target_rows: u64,
    /// 源内容 sha256。
    pub source_sha256: String,
    /// 目标内容 sha256。
    pub target_sha256: String,
    /// 是否一致。
    pub matched: bool,
}

/// SQLite 迁移结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqliteMigrationReport {
    /// 源主库路径（staging 副本）。
    pub source_path: String,
    /// 源主库 sha256。
    pub source_sha256: String,
    /// 源主库字节数。
    pub source_bytes: u64,
    /// 源 -wal 字节数（复制前）。
    pub source_wal_bytes: u64,
    /// 源 -shm 字节数（复制前）。
    pub source_shm_bytes: u64,
    /// integrity_check。
    pub integrity_check: String,
    /// 源 schema_migrations 版本。
    pub source_schema_versions: Vec<i64>,
    /// 目标库路径。
    pub target_path: String,
    /// 目标库 sha256（迁移后）。
    pub target_sha256: String,
    /// 目标库字节数。
    pub target_bytes: u64,
    /// 表级对比。
    pub tables: Vec<TableDigestCompare>,
    /// 复制细节（源/目标列差异等）。
    pub copy: CopyReport,
    /// 是否全部一致。
    pub matched: bool,
    /// 本次是否跳过写入（目标已一致）。
    pub skipped_write: bool,
}

/// user-store 迁移结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserStoreMigrationReport {
    /// 参与合并的副本。
    pub variants: Vec<VariantSummary>,
    /// 合并后的标签 id。
    pub merged_tag_ids: Vec<String>,
    /// 合并后的 settings 顶层键。
    pub merged_settings_keys: Vec<String>,
    /// 输出路径。
    pub output_path: String,
    /// 输出 sha256。
    pub output_sha256: String,
    /// 输出字节数。
    pub output_bytes: u64,
    /// 本次是否跳过写入。
    pub skipped_write: bool,
    /// 合并告警。
    pub warnings: Vec<String>,
    /// 完整合并报告（便于对拍）。
    pub merge: MergeReport,
}

/// 单文件复制报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCopyReport {
    /// 源路径。
    pub source: String,
    /// 目标路径。
    pub target: String,
    /// 字节数。
    pub bytes: u64,
    /// sha256。
    pub sha256: String,
    /// 本次是否实际写入。
    pub copied: bool,
}

/// H2 用户数据状态（待产品确认，默认不自动迁移）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct H2UserDataReport {
    /// 状态：pending_product_confirmation / none。
    pub status: String,
    /// 命中的 H2 用户数据表。
    pub tables: Vec<String>,
    /// 已导出的 SQL（若本次执行了导出）。
    pub exported_sql: Option<ExportedSqlInfo>,
    /// 说明与待确认事项。
    pub notes: Vec<String>,
}

/// 导出的 H2 SQL 文件信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedSqlInfo {
    /// SQL 文件路径。
    pub path: String,
    /// 字节数。
    pub bytes: u64,
    /// sha256。
    pub sha256: String,
    /// INSERT 语句行数。
    pub insert_statements: u64,
}

/// Electron Local Storage 设置校验结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalStorageVerifyReport {
    /// 源目录。
    pub source_dir: String,
    /// 期望 sha256（按同样规则重建）。
    pub expected_sha256: String,
    /// 实际文件 sha256。
    pub actual_sha256: String,
    /// 记录数。
    pub entries: usize,
    /// origins。
    pub origins: Vec<String>,
    /// 是否一致。
    pub matched: bool,
}

/// 迁移报告（写 new_root/migration-report.json）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationReport {
    /// 是否成功。
    pub ok: bool,
    /// 是否直接复用了上次完成的结果。
    pub reused_previous_run: bool,
    /// 旧后端数据根。
    pub old_root: String,
    /// Electron userData。
    pub electron_user_data: String,
    /// 新存储根。
    pub new_root: String,
    /// 源指纹。
    pub source_fingerprint: String,
    /// 开始时间（毫秒）。
    pub started_at_ms: u64,
    /// 结束时间（毫秒）。
    pub finished_at_ms: u64,
    /// 步骤报告。
    pub steps: Vec<StepReport>,
    /// SQLite 迁移结果。
    pub sqlite: Option<SqliteMigrationReport>,
    /// user-store 迁移结果。
    pub user_store: Option<UserStoreMigrationReport>,
    /// 设置文件复制结果。
    pub settings: Vec<FileCopyReport>,
    /// Electron Local Storage（LevelDB）设置迁移结果。
    pub local_storage: Option<LocalStorageMigrationReport>,
    /// H2 用户数据状态（待产品确认，未自动迁移）。
    pub h2_user_data: Option<H2UserDataReport>,
    /// H2 缓存盘点。
    pub h2: Option<H2Inventory>,
    /// H2 导出结果（可选）。
    pub h2_export: Option<H2ExportResult>,
    /// 备份目录。
    pub backup_dir: Option<String>,
    /// 告警。
    pub warnings: Vec<String>,
}

impl MigrationReport {
    /// 一行摘要（CLI/日志用）。
    pub fn summary_line(&self) -> String {
        let rows = self
            .sqlite
            .as_ref()
            .map(|sqlite| {
                sqlite
                    .tables
                    .iter()
                    .map(|table| format!("{}={}", table.table, table.target_rows))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| "sqlite=none".to_string());
        format!(
            "ok={} reused={} new_root={} rows[{}]",
            self.ok, self.reused_previous_run, self.new_root, rows
        )
    }
}

/// 校验选项。
#[derive(Debug, Clone)]
pub struct VerifyOptions {
    /// 旧后端数据根。
    pub old_root: PathBuf,
    /// Electron userData。
    pub electron_user_data: PathBuf,
    /// 新存储根。
    pub new_root: PathBuf,
}

impl VerifyOptions {
    /// 创建校验选项。
    pub fn new(
        old_root: impl Into<PathBuf>,
        electron_user_data: impl Into<PathBuf>,
        new_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            old_root: old_root.into(),
            electron_user_data: electron_user_data.into(),
            new_root: new_root.into(),
        }
    }
}

/// 校验报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyReport {
    /// 是否全部一致。
    pub ok: bool,
    /// 新存储根。
    pub new_root: String,
    /// 源指纹。
    pub source_fingerprint: String,
    /// SQLite 对比。
    pub sqlite: Option<SqliteVerifyReport>,
    /// user-store 对比。
    pub user_store: Option<UserStoreVerifyReport>,
    /// 设置文件对比。
    pub settings: Vec<FileCopyReport>,
    /// Electron Local Storage 设置对比。
    pub local_storage: Option<LocalStorageVerifyReport>,
    /// H2 盘点（信息性）。
    pub h2: Option<H2Inventory>,
    /// 告警。
    pub warnings: Vec<String>,
}

/// SQLite 校验结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqliteVerifyReport {
    /// 源库路径（staging 副本）。
    pub source_path: String,
    /// 目标库路径。
    pub target_path: String,
    /// 表级对比。
    pub tables: Vec<TableDigestCompare>,
    /// 是否一致。
    pub matched: bool,
}

/// user-store 校验结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserStoreVerifyReport {
    /// 期望 sha256（按合并规则重算）。
    pub expected_sha256: String,
    /// 实际文件 sha256。
    pub actual_sha256: String,
    /// 标签数量。
    pub tag_count: usize,
    /// settings 顶层键。
    pub settings_keys: Vec<String>,
    /// 是否一致。
    pub matched: bool,
    /// 合并报告。
    pub merge: MergeReport,
}

/// 回滚报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackReport {
    /// 是否成功。
    pub ok: bool,
    /// 新存储根。
    pub new_root: String,
    /// 使用的备份目录。
    pub backup_dir: Option<String>,
    /// 移动的产物（相对 new_root）。
    pub moved: Vec<String>,
    /// 告警。
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    version: u32,
    source_fingerprint: String,
    steps: Vec<JournalStep>,
    completed: bool,
    last_error: Option<String>,
    updated_at_ms: u64,
}

impl Journal {
    fn new(source_fingerprint: String) -> Self {
        Self {
            version: 1,
            source_fingerprint,
            steps: Vec::new(),
            completed: false,
            last_error: None,
            updated_at_ms: now_ms(),
        }
    }

    fn set_step(&mut self, name: &str, status: &str, detail: Option<String>) {
        let updated_at_ms = now_ms();
        if let Some(step) = self.steps.iter_mut().find(|step| step.name == name) {
            step.status = status.to_string();
            step.updated_at_ms = updated_at_ms;
            if detail.is_some() {
                step.detail = detail;
            }
        } else {
            self.steps.push(JournalStep {
                name: name.to_string(),
                status: status.to_string(),
                updated_at_ms,
                detail,
            });
        }
        self.updated_at_ms = updated_at_ms;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JournalStep {
    name: String,
    status: String,
    updated_at_ms: u64,
    detail: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn process_suffix() -> String {
    format!("{}-{}", std::process::id(), now_ms())
}

/// 执行迁移。
pub fn migrate(options: &MigrateOptions) -> Result<MigrationReport> {
    let started_at_ms = now_ms();
    let mut warnings: Vec<String> = Vec::new();

    if !options.old_root.is_dir() && !options.electron_user_data.is_dir() {
        return Err(StoreError::InvalidData(format!(
            "neither old_root ({}) nor electron_user_data ({}) exists",
            options.old_root.display(),
            options.electron_user_data.display()
        )));
    }
    fs::create_dir_all(&options.new_root).ctx(&options.new_root)?;
    recover_pending_replacements(&options.new_root);

    let source_fingerprint = compute_source_fingerprint(options)?;

    // 快速路径：上次已完整完成且源指纹未变 → 不写任何东西。
    if let Some(journal) = load_journal(&options.new_root)? {
        if journal.completed && journal.source_fingerprint == source_fingerprint {
            let report_path = options.new_root.join(REPORT_FILE);
            if report_path.is_file() {
                let bytes = fs::read(&report_path).ctx(&report_path)?;
                let mut report: MigrationReport =
                    serde_json::from_slice(&bytes).ctx(&report_path)?;
                report.reused_previous_run = true;
                for step in &mut report.steps {
                    step.status = StepStatus::Skipped;
                }
                report.finished_at_ms = now_ms();
                return Ok(report);
            }
        }
    }

    let mut journal = Journal::new(source_fingerprint.clone());
    save_journal(&options.new_root, &journal)?;

    let mut steps: Vec<StepReport> = Vec::new();

    // 0. preflight：盘点旧目录 + 检测旧版是否在运行 + H2 盘点。
    let h2 = h2_cache::inspect_h2_dir(&options.old_root.join("cache"))?;
    if !h2.warnings.is_empty() {
        warnings.extend(h2.warnings.clone());
    }
    if let Some(extra) =
        h2_cache::inspect_h2_dir(&options.electron_user_data.join("local-data/cache"))
            .ok()
            .filter(|inventory| inventory.present)
    {
        warnings.push(format!(
            "historical H2 cache also found at {} ({} bytes); ignored by default",
            extra.directory, extra.main_bytes
        ));
    }
    check_legacy_running(options, &h2, &mut warnings)?;
    steps.push(StepReport {
        name: STEP_NAMES[0].to_string(),
        status: StepStatus::Done,
        detail: Some(format!(
            "h2_present={} h2_user_table_markers={:?}",
            h2.present, h2.user_table_markers
        )),
        rows: None,
        sha256: None,
    });
    journal.set_step(STEP_NAMES[0], "done", None);
    save_journal(&options.new_root, &journal)?;
    maybe_fail(options, 0)?;

    // 1. backup：复制旧数据到 new_root/backup/<ts>/（含 MANIFEST）。
    let backup_dir = if options.backup {
        let outcome = step_backup(options, &source_fingerprint, &mut warnings)?;
        steps.push(StepReport {
            name: STEP_NAMES[1].to_string(),
            status: if outcome.skipped {
                StepStatus::Skipped
            } else {
                StepStatus::Done
            },
            detail: Some(format!("{} files", outcome.files)),
            rows: Some(outcome.files as u64),
            sha256: None,
        });
        journal.set_step(STEP_NAMES[1], "done", Some(outcome.path.clone()));
        save_journal(&options.new_root, &journal)?;
        Some(outcome.path)
    } else {
        steps.push(StepReport {
            name: STEP_NAMES[1].to_string(),
            status: StepStatus::Skipped,
            detail: Some("backup disabled by option".to_string()),
            rows: None,
            sha256: None,
        });
        journal.set_step(STEP_NAMES[1], "done", None);
        save_journal(&options.new_root, &journal)?;
        None
    };
    maybe_fail(options, 1)?;

    // 2. stage：把旧 SQLite 三件套复制到 staging（保证 WAL 回放且不碰源）。
    let staged = step_stage_legacy_sqlite(options, &mut warnings)?;
    steps.push(StepReport {
        name: STEP_NAMES[2].to_string(),
        status: if staged.skipped {
            StepStatus::Skipped
        } else {
            StepStatus::Done
        },
        detail: Some(staged.detail.clone()),
        rows: None,
        sha256: Some(staged.source_sha256.clone()),
    });
    journal.set_step(
        STEP_NAMES[2],
        "done",
        Some(staged.path.display().to_string()),
    );
    save_journal(&options.new_root, &journal)?;
    maybe_fail(options, 2)?;

    // 3. migrate SQLite。
    let sqlite = step_migrate_sqlite(options, &staged, &mut warnings)?;
    steps.push(StepReport {
        name: STEP_NAMES[3].to_string(),
        status: if sqlite.skipped_write {
            StepStatus::Skipped
        } else {
            StepStatus::Done
        },
        detail: Some(format!(
            "tables={} matched={}",
            sqlite.tables.len(),
            sqlite.matched
        )),
        rows: Some(sqlite.tables.iter().map(|table| table.target_rows).sum()),
        sha256: Some(sqlite.target_sha256.clone()),
    });
    journal.set_step(STEP_NAMES[3], "done", Some(sqlite.target_path.clone()));
    save_journal(&options.new_root, &journal)?;
    maybe_fail(options, 3)?;

    // 4. migrate user-store（多副本合并）。
    let user_store = step_migrate_user_store(options, &mut warnings)?;
    steps.push(StepReport {
        name: STEP_NAMES[4].to_string(),
        status: if user_store.skipped_write {
            StepStatus::Skipped
        } else {
            StepStatus::Done
        },
        detail: Some(format!(
            "variants={} tags={}",
            user_store.variants.len(),
            user_store.merged_tag_ids.len()
        )),
        rows: Some(user_store.merged_tag_ids.len() as u64),
        sha256: Some(user_store.output_sha256.clone()),
    });
    journal.set_step(STEP_NAMES[4], "done", Some(user_store.output_path.clone()));
    save_journal(&options.new_root, &journal)?;
    maybe_fail(options, 4)?;

    // 5. migrate settings。
    let settings = step_migrate_settings(options, &mut warnings)?;
    steps.push(StepReport {
        name: STEP_NAMES[5].to_string(),
        status: if settings.iter().all(|file| !file.copied) {
            StepStatus::Skipped
        } else {
            StepStatus::Done
        },
        detail: Some(format!("files={}", settings.len())),
        rows: Some(settings.len() as u64),
        sha256: None,
    });
    journal.set_step(STEP_NAMES[5], "done", None);
    save_journal(&options.new_root, &journal)?;
    maybe_fail(options, 5)?;

    // 6. migrate Local Storage（Chromium LevelDB）设置。
    let local_storage = step_migrate_local_storage(options, &mut warnings)?;
    let local_storage_done = local_storage
        .as_ref()
        .map(|report| !report.skipped_write)
        .unwrap_or(false);
    let local_storage_locked = local_storage.is_none()
        && warnings
            .iter()
            .any(|warning| warning.contains("Local Storage LevelDB is locked"));
    steps.push(StepReport {
        name: STEP_NAMES[6].to_string(),
        status: if (local_storage.is_some() && !local_storage_done) || local_storage_locked {
            StepStatus::Skipped
        } else {
            StepStatus::Done
        },
        detail: Some(match &local_storage {
            Some(report) => format!(
                "entries={} origins={:?} defaults={}",
                report.entries,
                report.origins,
                report.applied_defaults.len()
            ),
            None if local_storage_locked => {
                "Electron Local Storage locked by running legacy app (skipped, partial)".to_string()
            }
            None => "Electron Local Storage not found (skipped)".to_string(),
        }),
        rows: local_storage.as_ref().map(|report| report.entries as u64),
        sha256: local_storage
            .as_ref()
            .map(|report| report.output_sha256.clone()),
    });
    journal.set_step(
        STEP_NAMES[6],
        "done",
        local_storage
            .as_ref()
            .map(|report| report.output_path.clone()),
    );
    save_journal(&options.new_root, &journal)?;
    maybe_fail(options, 6)?;

    // H2 用户数据导出（可选）。
    let h2_export = match (&options.h2_export, h2.main_database.as_deref()) {
        (Some(export_options), Some(main_database)) => {
            let main = PathBuf::from(main_database);
            let without_extension = h2_cache::strip_mv_extension(&main);
            match h2_cache::export_h2_sql(
                &export_options.java_exe,
                &export_options.h2_jar,
                &without_extension,
                &export_options.output_sql,
            ) {
                Ok(result) => {
                    if !result.ok {
                        warnings.push(format!(
                            "H2 export command failed (stderr tail: {})",
                            result.stderr_tail
                        ));
                    }
                    Some(result)
                }
                Err(error) => {
                    warnings.push(format!("H2 export skipped: {error}"));
                    None
                }
            }
        }
        (Some(_), None) => {
            warnings.push("H2 export requested but no H2 main database found".to_string());
            None
        }
        _ => None,
    };

    // H2 用户数据：只标记 + 给导出结果，等产品确认后再决定是否迁入。
    let h2_user_data = build_h2_user_data_report(&h2, h2_export.as_ref());

    // 收尾：写报告 + 标记完成 + 清理 staging。
    let mut report = MigrationReport {
        ok: true,
        reused_previous_run: false,
        old_root: options.old_root.display().to_string(),
        electron_user_data: options.electron_user_data.display().to_string(),
        new_root: options.new_root.display().to_string(),
        source_fingerprint,
        started_at_ms,
        finished_at_ms: now_ms(),
        steps,
        sqlite: Some(sqlite),
        user_store: Some(user_store),
        settings,
        local_storage,
        h2_user_data,
        h2: Some(h2),
        h2_export,
        backup_dir,
        warnings,
    };
    report.finished_at_ms = now_ms();
    write_report(&options.new_root, &report)?;
    // Local Storage 被旧版锁住时只算 partial：不标记 completed，关旧版后重跑会续做该步。
    journal.completed = !local_storage_locked;
    journal.last_error = None;
    save_journal(&options.new_root, &journal)?;
    let _ = fs::remove_dir_all(options.new_root.join(STAGING_DIR));
    Ok(report)
}

fn maybe_fail(options: &MigrateOptions, step_index: usize) -> Result<()> {
    if options.fail_after_step == Some(step_index) {
        return Err(StoreError::InjectedFailure(step_index));
    }
    Ok(())
}

/// 校验迁移结果。
pub fn verify(options: &VerifyOptions) -> Result<VerifyReport> {
    let mut warnings = Vec::new();
    let new_root = &options.new_root;
    if !new_root.is_dir() {
        return Err(StoreError::InvalidData(format!(
            "new_root does not exist: {}",
            new_root.display()
        )));
    }
    let source_fingerprint = compute_source_fingerprint(&MigrateOptions::new(
        options.old_root.clone(),
        options.electron_user_data.clone(),
        options.new_root.clone(),
    ))?;

    // SQLite：把源三件套复制到临时目录后只读对比（不碰源）。
    let verify_staging = new_root.join(format!(".verify-staging-{}", process_suffix()));
    let sqlite = (|| -> Result<SqliteVerifyReport> {
        let source_db =
            stage_sqlite_files(&options.electron_user_data, &verify_staging, &mut warnings)?;
        let legacy = LegacySqlite::open(&source_db)?;
        let target_path = new_root.join(NEW_DB_FILE);
        if !target_path.is_file() {
            return Err(StoreError::InvalidData(format!(
                "new database not found: {}",
                target_path.display()
            )));
        }
        let target = LegacySqlite::open(&target_path)?;
        let mut tables = Vec::new();
        for table in USER_TABLES {
            let source_digest = legacy_digest(&legacy, table)?;
            let target_digest = legacy_digest(&target, table)?;
            let matched = source_digest.rows == target_digest.rows
                && source_digest.sha256 == target_digest.sha256;
            tables.push(TableDigestCompare {
                table: (*table).to_string(),
                source_rows: source_digest.rows,
                target_rows: target_digest.rows,
                source_sha256: source_digest.sha256,
                target_sha256: target_digest.sha256,
                matched,
            });
        }
        let matched = tables.iter().all(|table| table.matched);
        Ok(SqliteVerifyReport {
            source_path: source_db.display().to_string(),
            target_path: target_path.display().to_string(),
            tables,
            matched,
        })
    })();
    let _ = fs::remove_dir_all(&verify_staging);
    let sqlite = sqlite?;

    // user-store：按同样合并规则重算期望值。
    let user_store = verify_user_store(options, &mut warnings)?;

    // 设置文件。
    let settings = verify_settings(options, &mut warnings)?;

    // Electron Local Storage（LevelDB）设置。
    let local_storage = verify_local_storage(options, &mut warnings)?;

    // H2 盘点（信息性）。
    let h2 = h2_cache::inspect_h2_dir(&options.old_root.join("cache")).ok();

    let local_storage_ok = local_storage
        .as_ref()
        .map(|report| report.matched)
        .unwrap_or(true);
    let ok = sqlite.matched
        && user_store.matched
        && settings.iter().all(|file| file.copied)
        && local_storage_ok;

    Ok(VerifyReport {
        ok,
        new_root: new_root.display().to_string(),
        source_fingerprint,
        sqlite: Some(sqlite),
        user_store: Some(user_store),
        settings,
        local_storage,
        h2,
        warnings,
    })
}

fn verify_user_store(
    options: &VerifyOptions,
    warnings: &mut Vec<String>,
) -> Result<UserStoreVerifyReport> {
    let variants = load_variants(&options.old_root, &options.electron_user_data, warnings);
    let (merged, merge_report) = merge_variants(&variants);
    // 与迁移输出保持一致（pretty JSON + 结尾换行）。
    let expected_json = format!("{}\n", merged.to_pretty_json_string()?);
    let expected_sha256 = sha256_bytes(expected_json.as_bytes());
    let target_path = options.new_root.join(USER_STORE_DIR).join(USER_STORE_FILE);
    let (actual_sha256, tag_count, settings_keys) = if target_path.is_file() {
        let store = UserStore::from_file(&target_path)?;
        (
            sha256_file(&target_path)?,
            store.tag_configs.len(),
            store.settings.keys().cloned().collect::<Vec<_>>(),
        )
    } else {
        warnings.push(format!(
            "user-store output missing: {}",
            target_path.display()
        ));
        (String::new(), 0, Vec::new())
    };
    let matched = !expected_sha256.is_empty() && expected_sha256 == actual_sha256;
    Ok(UserStoreVerifyReport {
        expected_sha256,
        actual_sha256,
        tag_count,
        settings_keys,
        matched,
        merge: merge_report,
    })
}

fn verify_settings(
    options: &VerifyOptions,
    warnings: &mut Vec<String>,
) -> Result<Vec<FileCopyReport>> {
    let mut reports = Vec::new();
    for relative in SETTINGS_FILES {
        let source = options.electron_user_data.join(relative);
        if !source.is_file() {
            continue;
        }
        let target = options
            .new_root
            .join(SETTINGS_DIR)
            .join(settings_target_name(relative));
        let source_sha = sha256_file(&source)?;
        let bytes = fs::metadata(&source).ctx(&source)?.len();
        if !target.is_file() {
            warnings.push(format!(
                "settings file missing in new store: {}",
                target.display()
            ));
            reports.push(FileCopyReport {
                source: source.display().to_string(),
                target: target.display().to_string(),
                bytes,
                sha256: source_sha,
                copied: false,
            });
            continue;
        }
        let target_sha = sha256_file(&target)?;
        reports.push(FileCopyReport {
            source: source.display().to_string(),
            target: target.display().to_string(),
            bytes,
            sha256: source_sha.clone(),
            copied: source_sha == target_sha,
        });
    }
    Ok(reports)
}

/// 回滚：把新目录里的迁移产物移入 rollback-<ts>/（备份与旧目录保持不动）。
pub fn rollback(new_root: &Path) -> Result<RollbackReport> {
    let mut warnings = Vec::new();
    let backup = find_latest_backup(new_root)?;
    let rollback_dir = new_root.join(format!("{ROLLBACK_PREFIX}{}", now_ms()));
    fs::create_dir_all(&rollback_dir).ctx(&rollback_dir)?;

    let artifacts = [
        NEW_DB_FILE.to_string(),
        format!("{NEW_DB_FILE}-wal"),
        format!("{NEW_DB_FILE}-shm"),
        USER_STORE_DIR.to_string(),
        SETTINGS_DIR.to_string(),
        REPORT_FILE.to_string(),
        JOURNAL_FILE.to_string(),
        STAGING_DIR.to_string(),
    ];
    let mut moved = Vec::new();
    for artifact in artifacts {
        let source = new_root.join(&artifact);
        if !source.exists() {
            continue;
        }
        let target = rollback_dir.join(&artifact);
        match fs::rename(&source, &target) {
            Ok(()) => moved.push(artifact),
            Err(error) => warnings.push(format!(
                "failed to move {artifact} into rollback dir: {error}"
            )),
        }
    }

    let ok = backup.is_some() && !moved.is_empty();
    if backup.is_none() {
        warnings.push("no migration backup found under new_root/backup".to_string());
    }
    if moved.is_empty() {
        warnings.push("no migration artifacts found to roll back".to_string());
    }
    Ok(RollbackReport {
        ok,
        new_root: new_root.display().to_string(),
        backup_dir: backup.map(|path| path.display().to_string()),
        moved,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// 各步骤实现
// ---------------------------------------------------------------------------

struct BackupOutcome {
    path: String,
    files: usize,
    skipped: bool,
}

fn step_backup(
    options: &MigrateOptions,
    fingerprint: &str,
    warnings: &mut Vec<String>,
) -> Result<BackupOutcome> {
    let backup_root = options.new_root.join(BACKUP_DIR);
    // 清理上次备份中途崩溃遗留的 backup/<ts>.tmp-*（未完成备份，绝不复用/不当作最新备份）。
    if backup_root.is_dir() {
        if let Ok(entries) = fs::read_dir(&backup_root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.contains(".tmp-") && entry.path().is_dir() {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
        }
    }
    if let Some(existing) = find_backup_for_fingerprint(&backup_root, fingerprint)? {
        return Ok(BackupOutcome {
            path: existing.display().to_string(),
            files: count_manifest_files(&existing).unwrap_or(0),
            skipped: true,
        });
    }
    fs::create_dir_all(&backup_root).ctx(&backup_root)?;
    let temp_dir = backup_root.join(format!("{}.tmp-{}", now_ms(), process_suffix()));
    fs::create_dir_all(&temp_dir).ctx(&temp_dir)?;

    let mut manifest_files: Vec<serde_json::Value> = Vec::new();
    let mut copy = |source: &Path, relative: &str| -> Result<()> {
        if !source.is_file() {
            return Ok(());
        }
        let target = temp_dir.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).ctx(parent)?;
        }
        fs::copy(source, &target).ctx(source)?;
        let sha256 = sha256_file(source)?;
        let bytes = fs::metadata(source).ctx(source)?.len();
        manifest_files.push(serde_json::json!({
            "source": source.display().to_string(),
            "relative": relative,
            "bytes": bytes,
            "sha256": sha256,
        }));
        Ok(())
    };

    // Electron SQLite 三件套（WAL 必须一起备份）。
    copy(
        &options.electron_user_data.join("rankpeek.db"),
        "electron-user-data/rankpeek.db",
    )?;
    copy(
        &options.electron_user_data.join("rankpeek.db-wal"),
        "electron-user-data/rankpeek.db-wal",
    )?;
    copy(
        &options.electron_user_data.join("rankpeek.db-shm"),
        "electron-user-data/rankpeek.db-shm",
    )?;
    // user-store（含坏文件备份，便于排查）。
    for (root_name, root) in [
        ("local-data", &options.old_root),
        ("electron-user-data", &options.electron_user_data),
        (
            "electron-user-data/local-data",
            &options.electron_user_data.join("local-data"),
        ),
    ] {
        let directory = root.join("user-store");
        if !directory.is_dir() {
            continue;
        }
        let mut entries = fs::read_dir(&directory)
            .ctx(&directory)?
            .filter_map(|entry| entry.ok())
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            copy(&path, &format!("{root_name}/user-store/{file_name}"))?;
        }
    }
    // 设置/状态文件。
    for relative in SETTINGS_FILES {
        copy(
            &options.electron_user_data.join(relative),
            &format!("electron-user-data/{relative}"),
        )?;
    }
    let manifest = serde_json::json!({
        "version": 1,
        "source_fingerprint": fingerprint,
        "created_at_ms": now_ms(),
        "old_root": options.old_root.display().to_string(),
        "electron_user_data": options.electron_user_data.display().to_string(),
        "files": manifest_files,
    });
    let manifest_path = temp_dir.join("MANIFEST.json");
    let manifest_text =
        serde_json::to_string_pretty(&manifest).map_err(|source| StoreError::Json {
            path: manifest_path.clone(),
            source,
        })?;
    write_text_atomic(&manifest_path, &manifest_text)?;

    let final_dir = backup_root.join(format!("{}", now_ms()));
    fs::rename(&temp_dir, &final_dir).ctx(&final_dir)?;
    warnings.push(format!(
        "legacy data backed up to {} ({} files)",
        final_dir.display(),
        count_manifest_files(&final_dir).unwrap_or(0)
    ));
    Ok(BackupOutcome {
        path: final_dir.display().to_string(),
        files: count_manifest_files(&final_dir).unwrap_or(0),
        skipped: false,
    })
}

struct StagedOutcome {
    path: PathBuf,
    detail: String,
    source_sha256: String,
    skipped: bool,
}

fn step_stage_legacy_sqlite(
    options: &MigrateOptions,
    warnings: &mut Vec<String>,
) -> Result<StagedOutcome> {
    let staging_root = options.new_root.join(STAGING_DIR);
    let staging_dir = staging_root.join("legacy-db");
    let source_db = options.electron_user_data.join("rankpeek.db");
    if !source_db.is_file() {
        return Err(StoreError::InvalidData(format!(
            "legacy SQLite database not found: {}",
            source_db.display()
        )));
    }
    let source_sha256 = sha256_file(&source_db)?;
    let staged_db = staging_dir.join("rankpeek.db");
    if staged_db.is_file() && sha256_file(&staged_db).unwrap_or_default() == source_sha256 {
        return Ok(StagedOutcome {
            path: staging_dir,
            detail: "staging copy already up to date".to_string(),
            source_sha256,
            skipped: true,
        });
    }
    if staging_dir.exists() {
        fs::remove_dir_all(&staging_dir).ctx(&staging_dir)?;
    }
    fs::create_dir_all(&staging_root).ctx(&staging_root)?;
    let temp_dir = staging_root.join(format!("legacy-db.tmp-{}", process_suffix()));
    fs::create_dir_all(&temp_dir).ctx(&temp_dir)?;
    for suffix in ["", "-wal", "-shm"] {
        let source = sibling_path(&source_db, suffix);
        if !source.is_file() {
            continue;
        }
        let target = sibling_path(&temp_dir.join("rankpeek.db"), suffix);
        fs::copy(&source, &target).ctx(&source)?;
    }
    fs::rename(&temp_dir, &staging_dir).ctx(&staging_dir)?;
    let detail = format!(
        "copied db(+wal/shm if present) to staging; source sha256={}",
        source_sha256
    );
    if !sibling_path(&source_db, "-wal").is_file() {
        warnings.push(
            "legacy database has no -wal file; recent committed transactions may already be checkpointed"
                .to_string(),
        );
    }
    Ok(StagedOutcome {
        path: staging_dir,
        detail,
        source_sha256,
        skipped: false,
    })
}

fn step_migrate_sqlite(
    options: &MigrateOptions,
    staged: &StagedOutcome,
    warnings: &mut Vec<String>,
) -> Result<SqliteMigrationReport> {
    let source_db = staged.path.join("rankpeek.db");
    let source_sha256 = sha256_file(&source_db)?;
    let legacy = LegacySqlite::open(&source_db)?;
    let inventory = legacy.inventory()?;
    if inventory.integrity_check != "ok" {
        return Err(StoreError::InvalidData(format!(
            "legacy SQLite integrity_check failed: {}",
            inventory.integrity_check
        )));
    }
    warnings.extend(inventory.warnings.clone());
    let source_digests = legacy.digest_user_tables()?;
    let target_path = options.new_root.join(NEW_DB_FILE);

    // 快路径：目标已存在且内容与源一致 → 不重写。
    if target_path.is_file() {
        if let Ok(target) = LegacySqlite::open(&target_path) {
            let mut tables = Vec::new();
            let mut all_matched = true;
            for source_digest in &source_digests {
                let target_digest = legacy_digest(&target, &source_digest.table)?;
                let matched = source_digest.rows == target_digest.rows
                    && source_digest.sha256 == target_digest.sha256;
                all_matched &= matched;
                tables.push(TableDigestCompare {
                    table: source_digest.table.clone(),
                    source_rows: source_digest.rows,
                    target_rows: target_digest.rows,
                    source_sha256: source_digest.sha256.clone(),
                    target_sha256: target_digest.sha256,
                    matched,
                });
            }
            if all_matched {
                return Ok(SqliteMigrationReport {
                    source_path: source_db.display().to_string(),
                    source_sha256: source_sha256.clone(),
                    source_bytes: inventory.bytes,
                    source_wal_bytes: inventory.wal_bytes,
                    source_shm_bytes: inventory.shm_bytes,
                    integrity_check: inventory.integrity_check.clone(),
                    source_schema_versions: inventory
                        .schema_migrations
                        .iter()
                        .map(|row| row.version)
                        .collect(),
                    target_path: target_path.display().to_string(),
                    target_sha256: sha256_file(&target_path)?,
                    target_bytes: fs::metadata(&target_path).ctx(&target_path)?.len(),
                    tables,
                    copy: CopyReport {
                        tables: Vec::new(),
                        schema_migrations_rows: 0,
                        unknown_tables: inventory.unknown_tables.clone(),
                    },
                    matched: true,
                    skipped_write: true,
                });
            }
        }
    }

    // 建临时目标库并复制。
    let temp_db = options
        .new_root
        .join(format!("{NEW_DB_FILE}.tmp-{}", process_suffix()));
    remove_if_exists(&temp_db)?;
    let connection = legacy_sqlite::open_target(&temp_db)?;
    legacy_sqlite::create_schema(&connection)?;
    let transaction = connection.unchecked_transaction()?;
    let row_limit = options.fail_after_sqlite_rows;
    let copy = legacy.copy_user_tables_into(&connection, |_table, rows| {
        if let Some(limit) = row_limit {
            if rows >= limit {
                return Err(StoreError::InjectedFailure(0));
            }
        }
        Ok(())
    })?;
    if copy.schema_migrations_rows == 0 {
        let now_text = now_ms().to_string();
        for (version, name) in [
            (1, "1_init_user_database"),
            (2, "2_match_record_enhanced_summary_columns"),
            (3, "3_ai_analysis_match_bound_records"),
            (4, "4_remove_rankpeek_server_mock_ai_results"),
            (5, "5_match_records_account_retention_index"),
        ] {
            transaction.execute(
                "INSERT OR REPLACE INTO schema_migrations(version, name, applied_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![version, name, now_text],
            )?;
        }
    }
    transaction.commit()?;

    // 目标摘要对比。
    let mut tables = Vec::new();
    let mut matched = true;
    for source_digest in &source_digests {
        let target_digest = connection_digest(&connection, &source_digest.table)?;
        let table_matched = source_digest.rows == target_digest.rows
            && source_digest.sha256 == target_digest.sha256;
        matched &= table_matched;
        tables.push(TableDigestCompare {
            table: source_digest.table.clone(),
            source_rows: source_digest.rows,
            target_rows: target_digest.rows,
            source_sha256: source_digest.sha256.clone(),
            target_sha256: target_digest.sha256,
            matched: table_matched,
        });
    }
    // 迁移状态写入新库（供旧版/新版本都可见的审计痕迹）。
    for (index, name) in STEP_NAMES.iter().enumerate() {
        legacy_sqlite::record_state(
            &connection,
            name,
            "done",
            Some(&format!("step_index={index}")),
        )?;
    }
    drop(connection);
    sync_file(&temp_db)?;
    if !matched {
        remove_if_exists(&temp_db)?;
        return Err(StoreError::InvalidData(
            "sqlite copy digest mismatch; aborting before replacing target".to_string(),
        ));
    }
    atomic_replace(&temp_db, &target_path)?;

    Ok(SqliteMigrationReport {
        source_path: source_db.display().to_string(),
        source_sha256: source_sha256.clone(),
        source_bytes: inventory.bytes,
        source_wal_bytes: inventory.wal_bytes,
        source_shm_bytes: inventory.shm_bytes,
        integrity_check: inventory.integrity_check.clone(),
        source_schema_versions: inventory
            .schema_migrations
            .iter()
            .map(|row| row.version)
            .collect(),
        target_path: target_path.display().to_string(),
        target_sha256: sha256_file(&target_path)?,
        target_bytes: fs::metadata(&target_path).ctx(&target_path)?.len(),
        tables,
        copy,
        matched,
        skipped_write: false,
    })
}

fn step_migrate_user_store(
    options: &MigrateOptions,
    warnings: &mut Vec<String>,
) -> Result<UserStoreMigrationReport> {
    let variants = load_variants(&options.old_root, &options.electron_user_data, warnings);
    if variants.is_empty() {
        warnings.push("no readable user-store JSON variant found; writing defaults".to_string());
    }
    let (merged, merge_report) = merge_variants(&variants);
    let output_json = format!("{}\n", merged.to_pretty_json_string()?);
    let output_sha256 = sha256_bytes(output_json.as_bytes());
    let output_bytes = output_json.len() as u64;
    let output_path = options.new_root.join(USER_STORE_DIR).join(USER_STORE_FILE);
    let skipped_write = if output_path.is_file() {
        sha256_file(&output_path).unwrap_or_default() == output_sha256
    } else {
        false
    };
    if !skipped_write {
        write_text_atomic(&output_path, &output_json)?;
    }
    Ok(UserStoreMigrationReport {
        variants: merge_report.variants.clone(),
        merged_tag_ids: merge_report.merged_tag_ids.clone(),
        merged_settings_keys: merge_report.merged_settings_keys.clone(),
        output_path: output_path.display().to_string(),
        output_sha256,
        output_bytes,
        skipped_write,
        warnings: merge_report.warnings.clone(),
        merge: merge_report,
    })
}

fn step_migrate_settings(
    options: &MigrateOptions,
    warnings: &mut Vec<String>,
) -> Result<Vec<FileCopyReport>> {
    let mut reports = Vec::new();
    for relative in SETTINGS_FILES {
        let source = options.electron_user_data.join(relative);
        if !source.is_file() {
            continue;
        }
        let target = options
            .new_root
            .join(SETTINGS_DIR)
            .join(settings_target_name(relative));
        let source_sha = sha256_file(&source)?;
        let bytes = fs::metadata(&source).ctx(&source)?.len();
        let copied = if target.is_file() && sha256_file(&target).unwrap_or_default() == source_sha {
            false
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).ctx(parent)?;
            }
            copy_file_atomic(&source, &target)?;
            true
        };
        if !copied {
            warnings.push(format!(
                "settings file already up to date: {}",
                target.display()
            ));
        }
        reports.push(FileCopyReport {
            source: source.display().to_string(),
            target: target.display().to_string(),
            bytes,
            sha256: source_sha,
            copied,
        });
    }
    Ok(reports)
}

fn step_migrate_local_storage(
    options: &MigrateOptions,
    warnings: &mut Vec<String>,
) -> Result<Option<LocalStorageMigrationReport>> {
    let source_dir = leveldb_settings::chromium_local_storage_dir(&options.electron_user_data);
    if !source_dir.is_dir() {
        warnings.push(format!(
            "Electron Local Storage LevelDB not found at {}; local-storage settings migration skipped",
            source_dir.display()
        ));
        return Ok(None);
    }
    let staging_dir = options
        .new_root
        .join(STAGING_DIR)
        .join("local-storage-leveldb");
    let target_dir = options.new_root.join(SETTINGS_DIR);
    fs::create_dir_all(&target_dir).ctx(&target_dir)?;
    let report = match leveldb_settings::migrate_local_storage(
        &source_dir,
        &staging_dir,
        &target_dir,
    ) {
        Ok(report) => report,
        // M4 容错：旧版仍开着时 Chromium LevelDB 的文件被独占打开（Windows os error 33/32），
        // 该步降级为 warning 并跳过；SQLite/user-store/settings 等其余步骤照常完成（partial）。
        Err(error) if is_file_locked_error(&error) => {
            warnings.push(format!(
                "Electron Local Storage LevelDB is locked by the running legacy app ({error}); local-storage settings migration skipped (partial). Close the old RankPeek and rerun rp-store-cli migrate to finish this step."
            ));
            let _ = fs::remove_dir_all(&staging_dir);
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    warnings.extend(report.warnings.clone());
    let _ = fs::remove_dir_all(&staging_dir);
    Ok(Some(report))
}

/// 是否是“文件被其它进程锁定”（Windows ERROR_SHARING_VIOLATION=32 / LOCK_VIOLATION=33）。
fn is_file_locked_error(error: &StoreError) -> bool {
    if let StoreError::Io { source, .. } = error {
        if matches!(source.raw_os_error(), Some(32) | Some(33)) {
            return true;
        }
        if source.kind() == std::io::ErrorKind::WouldBlock
            || source.kind() == std::io::ErrorKind::PermissionDenied
        {
            // LevelDB 的 LOCK 独占失败在不同层可能被包装成 PermissionDenied；仅当消息里带 lock 才降级。
            let text = source.to_string().to_ascii_lowercase();
            return text.contains("lock") || text.contains("sharing");
        }
    }
    let text = error.to_string().to_ascii_lowercase();
    (text.contains("os error 33") || text.contains("os error 32"))
        || text.contains("lock violation")
        || text.contains("sharing violation")
        || (text.contains("lock") && (text.contains("io error") || text.contains("leveldb")))
}

fn build_h2_user_data_report(
    h2: &H2Inventory,
    export: Option<&H2ExportResult>,
) -> Option<H2UserDataReport> {
    if h2.user_table_markers.is_empty() {
        return None;
    }
    let exported_sql = export.and_then(|result| {
        if !result.ok {
            return None;
        }
        let path = Path::new(&result.sql_path);
        if !path.is_file() {
            return None;
        }
        Some(ExportedSqlInfo {
            path: result.sql_path.clone(),
            bytes: fs::metadata(path)
                .map(|metadata| metadata.len())
                .unwrap_or(0),
            sha256: sha256_file(path).unwrap_or_default(),
            insert_statements: count_insert_statements(path).unwrap_or(0),
        })
    });
    Some(H2UserDataReport {
        status: "pending_product_confirmation".to_string(),
        tables: h2.user_table_markers.clone(),
        exported_sql,
        notes: vec![
            "H2 里的用户数据表（AI 供应商设置/密钥、AI 运行记录、成本台账）不能当可重建缓存静默丢弃。".to_string(),
            "旧 H2 文件未删除、未修改；迁移过程只读。".to_string(),
            "已用 H2 官方 Script 工具导出 SQL（见 exported_sql）；待产品确认加解密方式后再决定是否迁入新库。".to_string(),
            "其余 H2 表（summoner/rank/match/opgg/cn/patch/lpl 等）按可重建缓存处理，不迁移。".to_string(),
        ],
    })
}

fn count_insert_statements(path: &Path) -> Result<u64> {
    use std::io::BufRead;
    let file = fs::File::open(path).ctx(path)?;
    let reader = std::io::BufReader::new(file);
    let mut count = 0u64;
    for line in reader.lines() {
        let line = line.ctx(path)?;
        if line.starts_with("INSERT INTO") {
            count += 1;
        }
    }
    Ok(count)
}

fn verify_local_storage(
    options: &VerifyOptions,
    warnings: &mut Vec<String>,
) -> Result<Option<LocalStorageVerifyReport>> {
    let source_dir = leveldb_settings::chromium_local_storage_dir(&options.electron_user_data);
    if !source_dir.is_dir() {
        return Ok(None);
    }
    let staging = options
        .new_root
        .join(format!(".verify-leveldb-{}", process_suffix()));
    let result = (|| -> Result<LocalStorageVerifyReport> {
        let inventory = leveldb_settings::read_local_storage_copy(&source_dir, &staging)?;
        let (_settings, expected_json) = leveldb_settings::settings_json_for_migration(&inventory)?;
        let expected_sha256 = sha256_bytes(expected_json.as_bytes());
        let target = options
            .new_root
            .join(SETTINGS_DIR)
            .join(leveldb_settings::OUTPUT_FILE_NAME);
        let actual_sha256 = if target.is_file() {
            sha256_file(&target)?
        } else {
            warnings.push(format!(
                "local-storage settings output missing: {}",
                target.display()
            ));
            String::new()
        };
        Ok(LocalStorageVerifyReport {
            source_dir: source_dir.display().to_string(),
            expected_sha256: expected_sha256.clone(),
            actual_sha256: actual_sha256.clone(),
            entries: inventory.entries.len(),
            origins: inventory.origins.clone(),
            matched: !expected_sha256.is_empty() && expected_sha256 == actual_sha256,
        })
    })();
    let _ = fs::remove_dir_all(&staging);
    result.map(Some)
}

// ---------------------------------------------------------------------------
// 源文件收集 / 指纹 / 读取
// ---------------------------------------------------------------------------

fn load_variants(
    old_root: &Path,
    electron_user_data: &Path,
    warnings: &mut Vec<String>,
) -> Vec<UserStoreVariant> {
    let candidates = [
        old_root.join("user-store").join(USER_STORE_FILE),
        electron_user_data.join("user-store").join(USER_STORE_FILE),
        electron_user_data
            .join("local-data")
            .join("user-store")
            .join(USER_STORE_FILE),
    ];
    let mut variants = Vec::new();
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        match UserStoreVariant::load(&path) {
            Ok(variant) => variants.push(variant),
            Err(error) => warnings.push(format!(
                "failed to parse user-store variant {}: {error}",
                path.display()
            )),
        }
    }
    variants
}

fn source_file_candidates(options: &MigrateOptions) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for name in ["rankpeek.db", "rankpeek.db-wal", "rankpeek.db-shm"] {
        files.push(options.electron_user_data.join(name));
    }
    for relative in SETTINGS_FILES {
        files.push(options.electron_user_data.join(relative));
    }
    files.push(options.old_root.join("user-store").join(USER_STORE_FILE));
    files.push(
        options
            .electron_user_data
            .join("user-store")
            .join(USER_STORE_FILE),
    );
    files.push(
        options
            .electron_user_data
            .join("local-data")
            .join("user-store")
            .join(USER_STORE_FILE),
    );
    // Electron Local Storage（LevelDB）用户设置：逐文件加入指纹。
    let leveldb_dir = leveldb_settings::chromium_local_storage_dir(&options.electron_user_data);
    if let Ok(entries) = fs::read_dir(&leveldb_dir) {
        let mut leveldb_files = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect::<Vec<_>>();
        leveldb_files.sort();
        files.extend(leveldb_files);
    }
    files
}

fn compute_source_fingerprint(options: &MigrateOptions) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"rp-store-source-fingerprint-v1\n");
    for path in source_file_candidates(options) {
        let label = path.to_string_lossy().replace('\\', "/").to_lowercase();
        hasher.update(label.as_bytes());
        hasher.update(b"\n");
        if path.is_file() {
            let metadata = fs::metadata(&path).ctx(&path)?;
            hasher.update(metadata.len().to_be_bytes());
            match sha256_file(&path) {
                Ok(sha) => hasher.update(sha.as_bytes()),
                // 旧版仍开着时 Chromium LevelDB 文件被独占：用 size + mtime 参与指纹，
                // 让迁移继续走到 Local Storage 步骤并降级为 warning（该步随后会重试/重跑补齐）。
                Err(error) if is_file_locked_error(&error) => {
                    let modified = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0);
                    hasher.update(b"locked:");
                    hasher.update(modified.to_be_bytes());
                }
                Err(error) => return Err(error),
            }
        } else {
            hasher.update(b"missing");
        }
        hasher.update(b"\n");
    }
    Ok(crate::checksum::to_hex(&hasher.finalize()))
}

// ---------------------------------------------------------------------------
// journal / 报告 / 文件工具
// ---------------------------------------------------------------------------

fn load_journal(new_root: &Path) -> Result<Option<Journal>> {
    let path = new_root.join(JOURNAL_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&path).ctx(&path)?;
    let journal = serde_json::from_slice(&bytes).ctx(&path)?;
    Ok(Some(journal))
}

fn save_journal(new_root: &Path, journal: &Journal) -> Result<()> {
    let path = new_root.join(JOURNAL_FILE);
    let text = serde_json::to_string_pretty(journal).map_err(|source| StoreError::Json {
        path: path.clone(),
        source,
    })?;
    write_text_atomic(&path, &text)
}

fn write_report(new_root: &Path, report: &MigrationReport) -> Result<()> {
    let path = new_root.join(REPORT_FILE);
    let text = serde_json::to_string_pretty(report).map_err(|source| StoreError::Json {
        path: path.clone(),
        source,
    })?;
    write_text_atomic(&path, &text)
}

pub(crate) fn write_text_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ctx(parent)?;
    }
    let temp = path.with_file_name(format!(
        "{}.tmp-{}",
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string()),
        process_suffix()
    ));
    fs::write(&temp, text).ctx(&temp)?;
    sync_file(&temp)?;
    atomic_replace(&temp, path)
}

fn copy_file_atomic(source: &Path, target: &Path) -> Result<()> {
    let temp = target.with_file_name(format!(
        "{}.tmp-{}",
        target
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string()),
        process_suffix()
    ));
    fs::copy(source, &temp).ctx(source)?;
    sync_file(&temp)?;
    atomic_replace(&temp, target)
}

fn sync_file(path: &Path) -> Result<()> {
    // Windows 上 FlushFileBuffers 需要写权限，只读句柄会失败。
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .ctx(path)?;
    file.sync_all().ctx(path)
}

/// 原子替换：先把旧目标改名为 .old-*，再改名新文件，最后删旧文件；中断可恢复。
pub fn atomic_replace(temp: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).ctx(parent)?;
    }
    if target.exists() {
        let old = old_sidecar_path(target);
        remove_if_exists(&old)?;
        fs::rename(target, &old).ctx(target)?;
        match fs::rename(temp, target) {
            Ok(()) => {
                let _ = fs::remove_file(&old);
                Ok(())
            }
            Err(error) => {
                let _ = fs::rename(&old, target);
                Err(StoreError::Io {
                    path: target.to_path_buf(),
                    source: error,
                })
            }
        }
    } else {
        fs::rename(temp, target).ctx(target)
    }
}

fn old_sidecar_path(target: &Path) -> PathBuf {
    target.with_file_name(format!(
        "{}.old-{}",
        target
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string()),
        process_suffix()
    ))
}

/// 启动时恢复上次原子替换中断留下的状态。
pub fn recover_pending_replacements(new_root: &Path) {
    let Ok(entries) = fs::read_dir(new_root) else {
        return;
    };
    let mut targets = BTreeMap::<String, Vec<PathBuf>>::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some((target, _)) = name.split_once(".old-") {
            targets
                .entry(target.to_string())
                .or_default()
                .push(entry.path());
        }
        if let Some((target, _)) = name.split_once(".tmp-") {
            let _ = fs::remove_file(entry.path());
            let _ = target;
        }
    }
    for (target_name, olds) in targets {
        let target = new_root.join(&target_name);
        if target.exists() {
            for old in olds {
                let _ = fs::remove_file(old);
            }
        } else if let Some(old) = olds.first() {
            let _ = fs::rename(old, &target);
        }
    }
    // staging 下的临时目录也清理。
    let staging = new_root.join(STAGING_DIR);
    if let Ok(entries) = fs::read_dir(&staging) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.contains(".tmp-") {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StoreError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    legacy_sqlite::sibling_with_suffix(path, suffix)
}

fn settings_target_name(relative: &str) -> String {
    relative.replace(['/', '\\'], "__")
}

fn find_latest_backup(new_root: &Path) -> Result<Option<PathBuf>> {
    let backup_root = new_root.join(BACKUP_DIR);
    if !backup_root.is_dir() {
        return Ok(None);
    }
    let mut candidates = Vec::new();
    for entry in fs::read_dir(&backup_root).ctx(&backup_root)?.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.contains(".tmp-") {
            continue;
        }
        if path.is_dir() && path.join("MANIFEST.json").is_file() {
            candidates.push(path);
        }
    }
    candidates.sort();
    Ok(candidates.pop())
}

fn find_backup_for_fingerprint(backup_root: &Path, fingerprint: &str) -> Result<Option<PathBuf>> {
    if !backup_root.is_dir() {
        return Ok(None);
    }
    for entry in fs::read_dir(backup_root).ctx(backup_root)?.flatten() {
        // 中途崩溃遗留的 .tmp-* 目录即使已写出 MANIFEST 也不能当作正式备份复用。
        if entry.file_name().to_string_lossy().contains(".tmp-") {
            continue;
        }
        let manifest = entry.path().join("MANIFEST.json");
        if !manifest.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&manifest) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        if value
            .get("source_fingerprint")
            .and_then(|value| value.as_str())
            == Some(fingerprint)
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

fn count_manifest_files(backup_dir: &Path) -> Result<usize> {
    let manifest = backup_dir.join("MANIFEST.json");
    let bytes = fs::read(&manifest).ctx(&manifest)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ctx(&manifest)?;
    Ok(value
        .get("files")
        .and_then(|files| files.as_array())
        .map(|files| files.len())
        .unwrap_or(0))
}

fn legacy_digest(legacy: &LegacySqlite, table: &str) -> Result<TableDigest> {
    legacy.digest_table(table)
}

fn connection_digest(connection: &rusqlite::Connection, table: &str) -> Result<TableDigest> {
    let columns = legacy_sqlite::table_column_names(connection, table)?;
    legacy_sqlite::digest_table(connection, table, &columns)
}

fn check_legacy_running(
    options: &MigrateOptions,
    h2: &H2Inventory,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if h2
        .files
        .iter()
        .any(|file| file.kind == h2_cache::H2FileKind::Lock)
    {
        // M4 容错：旧版仍开着时 H2 会有 lock 文件；H2 本来就不自动迁移，降级为 warning，
        // SQLite / user-store / settings / Local Storage 照常迁移（partial）。
        warnings.push(format!(
            "legacy RankPeek appears to be running (H2 lock file in {}); H2 cache is not migrated, other steps continue (partial)",
            h2.directory
        ));
    }
    let sqlite_wal = options.electron_user_data.join("rankpeek.db-wal");
    let wal_bytes = fs::metadata(&sqlite_wal)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if wal_bytes > 0 {
        warnings.push(format!(
            "legacy SQLite has a {wal_bytes}-byte -wal file; migration replays WAL on a copy (source is not modified)"
        ));
    }
    Ok(())
}

/// 把 Electron SQLite 三件套复制到指定目录，返回副本主库路径。
fn stage_sqlite_files(
    electron_user_data: &Path,
    staging_dir: &Path,
    warnings: &mut Vec<String>,
) -> Result<PathBuf> {
    let source_db = electron_user_data.join("rankpeek.db");
    if !source_db.is_file() {
        return Err(StoreError::InvalidData(format!(
            "legacy SQLite database not found: {}",
            source_db.display()
        )));
    }
    if staging_dir.exists() {
        fs::remove_dir_all(staging_dir).ctx(staging_dir)?;
    }
    fs::create_dir_all(staging_dir).ctx(staging_dir)?;
    let target_db = staging_dir.join("rankpeek.db");
    for suffix in ["", "-wal", "-shm"] {
        let source = sibling_path(&source_db, suffix);
        if !source.is_file() {
            if suffix == "-wal" {
                warnings.push("no -wal file found next to legacy db".to_string());
            }
            continue;
        }
        let target = sibling_path(&target_db, suffix);
        fs::copy(&source, &target).ctx(&source)?;
    }
    Ok(target_db)
}
