//! 首启旧数据迁移接入（非阻塞、失败不影响启动、可回滚）。
//!
//! 设计依据：`docs/research/storage-inventory.md` §11。
//! - 旧数据根：`RANKPEEK_LOCAL_DATA_ROOT` → `%USERPROFILE%\.rankpeek`（含 user-store/cache/hextech）；
//! - Electron userData：`%APPDATA%\RankPeek`（含 `rankpeek.db` 与设置）；
//! - 新数据根：`%LOCALAPPDATA%\RankPeek-Rust\data`（或 `RANKPEEK_UI_DATA_ROOT` 下的 `data`，
//!   可用 `RANKPEEK_MIGRATION_ROOT` 覆盖）。
//!
//! 迁移在后台线程调用 `rp_store::migrate`（旧数据只读、复制到新根、失败可续做）；
//! 界面只读状态、不阻塞启动；设置页提供“重试导入”和“回滚到旧版数据”（`rp_store::rollback`）。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui;
use rp_store::migrate::{self, MigrateOptions, MigrationReport};

/// 新数据根覆盖环境变量。
pub const MIGRATION_ROOT_ENV: &str = "RANKPEEK_MIGRATION_ROOT";
/// 旧后端数据根覆盖（与 rp-business 一致）。
pub const OLD_ROOT_ENV: &str = "RANKPEEK_LOCAL_DATA_ROOT";
/// Electron userData 覆盖（验收/测试用）。
pub const ELECTRON_DATA_ENV: &str = "RANKPEEK_ELECTRON_DATA";
/// 新用户目录覆盖（与设置持久化一致）。
pub const UI_DATA_ROOT_ENV: &str = "RANKPEEK_UI_DATA_ROOT";
/// 便携模式显式开关（默认构建验收/测试用；portable feature 构建恒为便携）。
pub const PORTABLE_ENV: &str = "RANKPEEK_PORTABLE";

/// 迁移报告文件名（与 rp-store `migrate::REPORT_FILE` 一致）。
const REPORT_FILE: &str = "migration-report.json";

/// 迁移配置（旧根/Electron userData/新根）。
#[derive(Debug, Clone)]
pub struct StorageConfig {
    /// 旧后端数据根（~/.rankpeek）。
    pub old_root: PathBuf,
    /// Electron userData（%APPDATA%/RankPeek）。
    pub electron_user_data: PathBuf,
    /// 新存储根。
    pub new_root: PathBuf,
    /// 是否备份旧数据（默认 true；测试可关掉加速）。
    pub backup: bool,
    /// 便携模式：不读取旧版用户数据、不执行旧数据迁移、不注册计划任务（保留手动提权）。
    pub portable: bool,
}

/// 便携模式判定：`portable` feature 构建恒为 true；通用构建可由 `RANKPEEK_PORTABLE=1/true/yes/on` 显式开启
/// （供验收/测试；正常安装版不设置该变量，行为不变）。
pub fn is_portable() -> bool {
    if cfg!(feature = "portable") {
        return true;
    }
    std::env::var(PORTABLE_ENV)
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

fn portable_sandbox_base() -> PathBuf {
    std::env::temp_dir().join("RankPeek-Portable")
}

impl StorageConfig {
    /// 从环境变量/系统目录解析默认配置。
    ///
    /// 便携模式（`portable` feature 或 `RANKPEEK_PORTABLE=1`）下默认**不指向任何真实旧版用户目录**：
    /// 只使用进程临时目录下的禁用占位路径（除非验收/测试显式用 `RANKPEEK_LOCAL_DATA_ROOT` /
    /// `RANKPEEK_ELECTRON_DATA` 注入隔离副本；`run_bootstrap` 仍会直接跳过，不读取、不迁移）。
    pub fn from_env() -> Self {
        let portable = is_portable();
        let ui_root = std::env::var_os(UI_DATA_ROOT_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| local_app_data().join("RankPeek-Rust"));
        let new_root = std::env::var_os(MIGRATION_ROOT_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| ui_root.join("data"));
        if portable {
            // 便携模式：默认旧版路径 = 临时目录下不存在的禁用占位（不读真实 %APPDATA% / ~/.rankpeek）。
            let disabled = portable_sandbox_base().join("legacy-disabled");
            let old_root = std::env::var_os(OLD_ROOT_ENV)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| disabled.join("old-root"));
            let electron_user_data = std::env::var_os(ELECTRON_DATA_ENV)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| disabled.join("electron-user-data"));
            return Self {
                old_root,
                electron_user_data,
                new_root,
                backup: true,
                portable: true,
            };
        }
        let old_root = std::env::var_os(OLD_ROOT_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".rankpeek"))
            })
            .unwrap_or_else(|| PathBuf::from(".rankpeek"));
        let electron_user_data = std::env::var_os(ELECTRON_DATA_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("APPDATA")
                    .filter(|value| !value.is_empty())
                    .map(|app_data| PathBuf::from(app_data).join("RankPeek"))
            })
            .unwrap_or_else(|| PathBuf::from("RankPeek"));
        Self {
            old_root,
            electron_user_data,
            new_root,
            backup: true,
            portable: false,
        }
    }

    /// 迁移报告路径（存在即视为已导入过）。
    pub fn report_path(&self) -> PathBuf {
        self.new_root.join(REPORT_FILE)
    }

    /// 是否已导入过（幂等判定）。
    pub fn already_migrated(&self) -> bool {
        self.report_path().is_file()
    }

    /// 是否检测到旧版数据（Electron 数据库或旧数据根目录）。
    /// 便携模式恒为 false：便携版不读取旧版用户数据。
    pub fn has_old_data(&self) -> bool {
        // 以配置为准（from_env 在便携模式/portable feature 下置 portable=true）；避免并行测试/环境变量竞争。
        if self.portable {
            return false;
        }
        self.electron_user_data.join("rankpeek.db").is_file()
            || self.old_root.join("user-store").is_dir()
            || self.old_root.join("hextech").is_dir()
    }
}

/// 迁移完成摘要（只含计数/路径，不含 puuid/昵称等敏感内容）。
#[derive(Debug, Clone)]
pub struct MigrationSummary {
    /// 是否成功。
    pub ok: bool,
    /// 是否复用了上次完成结果。
    pub reused: bool,
    /// 新存储根。
    pub new_root: PathBuf,
    /// 报告路径。
    pub report_path: PathBuf,
    /// 一行摘要（rp-store 提供）。
    pub summary: String,
    /// 各表行数（table, target_rows）。
    pub rows: Vec<(String, u64)>,
    /// 备份目录。
    pub backup_dir: Option<String>,
    /// 告警（截断展示）。
    pub warnings: Vec<String>,
    /// 耗时（毫秒）。
    pub duration_ms: u64,
    /// 完成时间（Unix 毫秒）。
    pub imported_at_unix_ms: u64,
}

impl MigrationSummary {
    fn from_report(report: &MigrationReport, report_path: &Path) -> Self {
        let rows = report
            .sqlite
            .as_ref()
            .map(|sqlite| {
                sqlite
                    .tables
                    .iter()
                    .map(|table| (table.table.clone(), table.target_rows))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            ok: report.ok,
            reused: report.reused_previous_run,
            new_root: PathBuf::from(&report.new_root),
            report_path: report_path.to_path_buf(),
            summary: report.summary_line(),
            rows,
            backup_dir: report.backup_dir.clone(),
            warnings: report.warnings.iter().take(5).cloned().collect(),
            duration_ms: report.finished_at_ms.saturating_sub(report.started_at_ms),
            imported_at_unix_ms: report.finished_at_ms,
        }
    }
}

/// 后台线程事件。
#[derive(Debug)]
pub enum StorageEvent {
    /// 无需导入/已导入过。
    Skipped(String),
    /// 导入完成。
    Imported(Box<MigrationSummary>),
    /// 导入失败（可重试）。
    Failed(String),
    /// 回滚完成。
    RolledBack(String),
    /// 回滚失败。
    RollbackFailed(String),
}

/// 界面上的迁移状态。
#[derive(Debug, Clone, Default)]
pub enum StorageState {
    /// 启动后正在检测/导入。
    #[default]
    Checking,
    /// 正在导入旧数据。
    Importing,
    /// 导入完成。
    Done(Box<MigrationSummary>),
    /// 无需导入（无旧数据或已导入过）。
    Skipped(String),
    /// 导入失败（可重试）。
    Failed(String),
    /// 正在回滚。
    RollingBack,
    /// 已回滚到旧版数据。
    RolledBack(String),
}

/// 验收/演示用延迟环境变量（毫秒，默认 0；只用于截图“导入中”状态，不改变产品行为）。
pub const MIGRATION_DELAY_ENV: &str = "RANKPEEK_MIGRATION_DELAY_MS";

/// 在后台线程执行首启迁移；完成后通过 channel 发事件并请求重绘。
pub fn spawn_bootstrap(ctx: egui::Context, config: StorageConfig, tx: Sender<StorageEvent>) {
    let _ = thread::Builder::new()
        .name("rp-storage-bootstrap".to_owned())
        .spawn(move || {
            if let Some(delay) = std::env::var(MIGRATION_DELAY_ENV)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
            {
                thread::sleep(std::time::Duration::from_millis(delay.min(30_000)));
            }
            let event = run_bootstrap(&config);
            if tx.send(event).is_ok() {
                ctx.request_repaint();
            }
        });
}

/// 在后台线程执行回滚（把新根里的迁移产物移入 rollback-<ts>/）。
pub fn spawn_rollback(ctx: egui::Context, new_root: PathBuf, tx: Sender<StorageEvent>) {
    let _ = thread::Builder::new()
        .name("rp-storage-rollback".to_owned())
        .spawn(move || {
            let event = run_rollback(&new_root);
            if tx.send(event).is_ok() {
                ctx.request_repaint();
            }
        });
}

/// 同步执行首启迁移（后台线程/测试调用）。
pub fn run_bootstrap(config: &StorageConfig) -> StorageEvent {
    // 便携模式：不读旧版用户数据、不执行迁移（首启直接跳过；旧版数据目录全程不打开）。
    // 以 config.portable 为准（from_env 已结合 portable feature / RANKPEEK_PORTABLE 计算）。
    if config.portable {
        return StorageEvent::Skipped(
            "便携模式：不读取旧版用户数据、不执行旧数据迁移（仅使用进程临时目录）".to_owned(),
        );
    }
    if config.already_migrated() {
        return StorageEvent::Skipped(format!(
            "已导入过（存在 {}）",
            config.report_path().display()
        ));
    }
    if !config.has_old_data() {
        return StorageEvent::Skipped(format!(
            "未检测到旧版数据（{} / {}）",
            config.old_root.display(),
            config.electron_user_data.display()
        ));
    }
    let mut options = MigrateOptions::new(
        &config.old_root,
        &config.electron_user_data,
        &config.new_root,
    );
    options.backup = config.backup;
    match migrate::migrate(&options) {
        Ok(report) if report.ok => {
            let summary = MigrationSummary::from_report(&report, &config.report_path());
            StorageEvent::Imported(Box::new(summary))
        }
        Ok(report) => StorageEvent::Failed(format!(
            "迁移未通过：{}（报告 {}）",
            report.summary_line(),
            config.report_path().display()
        )),
        Err(error) => StorageEvent::Failed(format!("迁移失败：{error}（旧数据未修改，可重试）")),
    }
}

/// 同步执行回滚（后台线程/测试调用）。
pub fn run_rollback(new_root: &Path) -> StorageEvent {
    match migrate::rollback(new_root) {
        Ok(report) => {
            if report.ok {
                StorageEvent::RolledBack(format!(
                    "已回滚：{} 个产物移入 rollback 目录（备份 {}）",
                    report.moved.len(),
                    report.backup_dir.unwrap_or_else(|| "—".to_owned())
                ))
            } else {
                let reason = if report.warnings.is_empty() {
                    "没有可回滚的迁移产物".to_owned()
                } else {
                    report.warnings.join("；")
                };
                StorageEvent::RollbackFailed(format!(
                    "回滚未完全成功：{reason}（已移动 {} 个产物）",
                    report.moved.len()
                ))
            }
        }
        Err(error) => StorageEvent::RollbackFailed(format!("回滚失败：{error}")),
    }
}

/// 创建迁移状态 channel。
pub fn channel() -> (Sender<StorageEvent>, Receiver<StorageEvent>) {
    mpsc::channel()
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_profiles_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-profiles/old-user-data")
    }

    fn test_config(tag: &str) -> Option<StorageConfig> {
        let profiles = test_profiles_root();
        let old_root = profiles.join("local-data");
        let electron = profiles.join("electron-user-data");
        if !electron.join("rankpeek.db").is_file() || !old_root.is_dir() {
            eprintln!("skip: test-profiles/old-user-data 副本不存在");
            return None;
        }
        let new_root = std::env::temp_dir().join(format!(
            "rp-storage-bootstrap-{tag}-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        Some(StorageConfig {
            old_root,
            electron_user_data: electron,
            new_root,
            backup: false,
            portable: false,
        })
    }

    #[test]
    fn bootstrap_is_idempotent_and_leaves_old_data_untouched() {
        let Some(config) = test_config("idempotent") else {
            return;
        };
        let source_db = config.electron_user_data.join("rankpeek.db");
        let source_len = std::fs::metadata(&source_db).expect("source db").len();
        match run_bootstrap(&config) {
            StorageEvent::Imported(summary) => {
                assert!(summary.ok, "迁移应成功: {}", summary.summary);
                assert!(summary.report_path.is_file(), "应写出迁移报告");
                assert!(!summary.rows.is_empty(), "应有 SQLite 行数摘要");
                assert_eq!(
                    std::fs::metadata(&source_db).expect("source db").len(),
                    source_len,
                    "旧库大小不应变化"
                );
            }
            StorageEvent::Skipped(reason) => panic!("首次导入不应跳过: {reason}"),
            StorageEvent::Failed(error) => panic!("迁移失败: {error}"),
            other => panic!("unexpected event: {other:?}"),
        }
        match run_bootstrap(&config) {
            StorageEvent::Skipped(reason) => assert!(reason.contains("已导入过"), "{reason}"),
            other => panic!("第二次启动应跳过，实际: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&config.new_root);
    }

    #[test]
    fn bootstrap_skips_when_no_old_data() {
        let root = std::env::temp_dir().join(format!(
            "rp-storage-empty-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        let config = StorageConfig {
            old_root: root.join("old"),
            electron_user_data: root.join("electron"),
            new_root: root.join("new"),
            backup: false,
            portable: false,
        };
        match run_bootstrap(&config) {
            StorageEvent::Skipped(reason) => {
                assert!(reason.contains("未检测到旧版数据"), "{reason}")
            }
            other => panic!("无旧数据应跳过，实际: {other:?}"),
        }
        assert!(!config.new_root.exists(), "跳过时不应创建新目录");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_moves_migrated_artifacts() {
        let Some(config) = test_config("rollback") else {
            return;
        };
        match run_bootstrap(&config) {
            StorageEvent::Imported(summary) => assert!(summary.ok),
            other => panic!("准备回滚的迁移失败: {other:?}"),
        }
        assert!(config.report_path().is_file());
        match run_rollback(&config.new_root) {
            StorageEvent::RolledBack(message) | StorageEvent::RollbackFailed(message) => {
                assert!(message.contains("回滚"), "{message}");
                assert!(
                    !config.report_path().exists(),
                    "回滚后迁移报告应被移入 rollback 目录"
                );
            }
            other => panic!("unexpected rollback event: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&config.new_root);
    }

    #[test]
    fn portable_mode_never_reads_or_migrates_old_user_data() {
        let root = std::env::temp_dir().join(format!(
            "rp-storage-portable-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        let old_root = root.join("old-root");
        let electron = root.join("electron-user-data");
        std::fs::create_dir_all(old_root.join("user-store")).expect("old user-store");
        std::fs::create_dir_all(electron.join("user-store")).expect("old electron");
        std::fs::write(electron.join("rankpeek.db"), b"legacy-db-fixture").expect("legacy db");
        let new_root = root.join("new-root");
        let config = StorageConfig {
            old_root,
            electron_user_data: electron,
            new_root: new_root.clone(),
            backup: false,
            portable: true,
        };
        assert!(
            !config.has_old_data(),
            "便携模式不得把旧版数据目录视为可迁移来源"
        );
        match run_bootstrap(&config) {
            StorageEvent::Skipped(reason) => {
                assert!(reason.contains("便携模式"), "{reason}");
                assert!(reason.contains("不读取旧版用户数据"), "{reason}");
            }
            other => panic!("便携模式应跳过迁移，实际: {other:?}"),
        }
        assert!(!new_root.exists(), "便携模式不得创建迁移新根/报告");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn portable_from_env_avoids_real_user_data_roots() {
        let previous = std::env::var_os(PORTABLE_ENV);
        let previous_old = std::env::var_os(OLD_ROOT_ENV);
        let previous_electron = std::env::var_os(ELECTRON_DATA_ENV);
        std::env::set_var(PORTABLE_ENV, "1");
        std::env::remove_var(OLD_ROOT_ENV);
        std::env::remove_var(ELECTRON_DATA_ENV);
        let config = StorageConfig::from_env();
        match previous {
            Some(value) => std::env::set_var(PORTABLE_ENV, value),
            None => std::env::remove_var(PORTABLE_ENV),
        }
        match previous_old {
            Some(value) => std::env::set_var(OLD_ROOT_ENV, value),
            None => std::env::remove_var(OLD_ROOT_ENV),
        }
        match previous_electron {
            Some(value) => std::env::set_var(ELECTRON_DATA_ENV, value),
            None => std::env::remove_var(ELECTRON_DATA_ENV),
        }
        assert!(config.portable, "RANKPEEK_PORTABLE=1 应识别为便携模式");
        let old = config.old_root.to_string_lossy().replace('\\', "/");
        let electron = config
            .electron_user_data
            .to_string_lossy()
            .replace('\\', "/");
        assert!(
            old.contains("RankPeek-Portable/legacy-disabled"),
            "便携默认旧根应为临时禁用占位: {old}"
        );
        assert!(
            electron.contains("RankPeek-Portable/legacy-disabled"),
            "便携默认 Electron 数据应为临时禁用占位: {electron}"
        );
        assert!(
            !old.contains("/.rankpeek") && !electron.contains("/AppData/Roaming/RankPeek"),
            "便携模式不得落回真实旧用户目录"
        );
        assert!(!config.has_old_data());
    }
}
