//! rp-store 命令行工具（迁移/校验/回滚/盘点）。
//!
//! 用法示例（PowerShell）：
//!   cargo run -p rp-store --bin rp-store-cli -- inspect --old-root <old> --electron-user-data <userdata>
//!   cargo run -p rp-store --bin rp-store-cli -- migrate --old-root <old> --electron-user-data <userdata> --new-root <new>
//!   cargo run -p rp-store --bin rp-store-cli -- verify  --old-root <old> --electron-user-data <userdata> --new-root <new>
//!   cargo run -p rp-store --bin rp-store-cli -- rollback --new-root <new>
//!
//! 输出 JSON 到 stdout；人类可读摘要到 stderr。退出码：0 成功，2 迁移失败，3 校验失败，4 回滚失败。

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rp_store::{
    h2_cache, legacy_match_detail, legacy_sqlite, leveldb_settings, migrate, user_store,
    MigrateOptions, VerifyOptions,
};

struct Arguments {
    command: String,
    values: HashMap<String, String>,
    flags: HashSet<String>,
}

impl Arguments {
    fn parse() -> Result<Self, String> {
        let mut raw = std::env::args().skip(1);
        let command = raw.next().ok_or_else(|| "missing subcommand".to_string())?;
        let mut values = HashMap::new();
        let mut flags = HashSet::new();
        let mut pending: Option<String> = None;
        for token in raw {
            if let Some(key) = pending.take() {
                values.insert(key, token);
                continue;
            }
            if let Some(rest) = token.strip_prefix("--") {
                if rest == "no-backup" {
                    flags.insert(rest.to_string());
                } else if let Some((key, value)) = rest.split_once('=') {
                    values.insert(key.to_string(), value.to_string());
                } else {
                    pending = Some(rest.to_string());
                }
            } else {
                return Err(format!("unexpected argument: {token}"));
            }
        }
        if let Some(key) = pending {
            return Err(format!("missing value for --{key}"));
        }
        Ok(Self {
            command,
            values,
            flags,
        })
    }

    fn value(&self, key: &str) -> Result<&str, String> {
        self.values
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| format!("missing required argument --{key}"))
    }

    fn optional(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    fn path(&self, key: &str) -> Result<PathBuf, String> {
        Ok(PathBuf::from(self.value(key)?))
    }

    fn optional_path(&self, key: &str) -> Option<PathBuf> {
        self.optional(key).map(PathBuf::from)
    }

    fn optional_u64(&self, key: &str) -> Result<Option<u64>, String> {
        match self.optional(key) {
            None => Ok(None),
            Some(text) => text
                .parse::<u64>()
                .map(Some)
                .map_err(|error| format!("invalid --{key}: {error}")),
        }
    }

    fn flag(&self, key: &str) -> bool {
        self.flags.contains(key)
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, Box<dyn Error>> {
    let arguments = Arguments::parse().map_err(MessageError)?;
    match arguments.command.as_str() {
        "inspect" => run_inspect(&arguments),
        "leveldb-inspect" => run_leveldb_inspect(&arguments),
        "match-detail" => run_match_detail(&arguments),
        "match-detail-inventory" => run_match_detail_inventory(&arguments),
        "migrate" => run_migrate(&arguments),
        "verify" => run_verify(&arguments),
        "rollback" => run_rollback(&arguments),
        "h2-export" => run_h2_export(&arguments),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(ExitCode::SUCCESS)
        }
        other => Err(MessageError(format!("unknown subcommand: {other}")).into()),
    }
}

fn run_inspect(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let old_root = arguments.optional_path("old-root").unwrap_or_default();
    let electron_user_data = arguments.path("electron-user-data")?;
    let h2 = if old_root.as_os_str().is_empty() {
        None
    } else {
        Some(h2_cache::inspect_h2_dir(&old_root.join("cache"))?)
    };
    let sqlite = if electron_user_data.join("rankpeek.db").is_file() {
        let staging = std::env::temp_dir().join(format!(
            "rp-store-inspect-{}-{}",
            std::process::id(),
            now_millis()
        ));
        let result = inspect_sqlite(&electron_user_data, &staging);
        let _ = std::fs::remove_dir_all(&staging);
        Some(result?)
    } else {
        None
    };
    let variants = if old_root.as_os_str().is_empty() {
        Vec::new()
    } else {
        user_store::load_variant_summaries(&old_root, &electron_user_data)
    };
    let local_storage = inspect_local_storage(&electron_user_data);
    let report = serde_json::json!({
        "old_root": old_root.display().to_string(),
        "electron_user_data": electron_user_data.display().to_string(),
        "h2": h2,
        "sqlite": sqlite,
        "user_store_variants": variants,
        "local_storage": local_storage,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(ExitCode::SUCCESS)
}

fn inspect_sqlite(
    electron_user_data: &Path,
    staging: &Path,
) -> Result<legacy_sqlite::SqliteInventory, Box<dyn Error>> {
    std::fs::create_dir_all(staging)?;
    let source_db = electron_user_data.join("rankpeek.db");
    let target_db = staging.join("rankpeek.db");
    for suffix in ["", "-wal", "-shm"] {
        let source = with_suffix(&source_db, suffix);
        if source.is_file() {
            std::fs::copy(&source, with_suffix(&target_db, suffix))?;
        }
    }
    let legacy = legacy_sqlite::LegacySqlite::open(&target_db)?;
    Ok(legacy.inventory()?)
}

fn inspect_local_storage(electron_user_data: &Path) -> Option<serde_json::Value> {
    let source_dir = leveldb_settings::chromium_local_storage_dir(electron_user_data);
    if !source_dir.is_dir() {
        return None;
    }
    let staging = std::env::temp_dir().join(format!(
        "rp-store-leveldb-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let result = leveldb_settings::read_local_storage_copy(&source_dir, &staging)
        .map(|inventory| {
            let settings = leveldb_settings::build_settings(&inventory);
            serde_json::json!({
                "present": inventory.present,
                "entries": inventory.entries.len(),
                "meta_entries": inventory.meta_entries,
                "origins": inventory.origins,
                "keys": inventory.entries.iter().map(|entry| entry.key.clone()).collect::<Vec<_>>(),
                "value_kinds": inventory.entries.iter().map(|entry| entry.value_kind.clone()).collect::<Vec<_>>(),
                "settings_keys": settings.settings.keys().cloned().collect::<Vec<_>>(),
                "applied_defaults": settings.applied_defaults,
                "unmapped": settings.unmapped,
                "warnings": inventory.warnings,
            })
        })
        .ok();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn run_leveldb_inspect(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let electron_user_data = arguments.path("electron-user-data")?;
    let source_dir = leveldb_settings::chromium_local_storage_dir(&electron_user_data);
    if !source_dir.is_dir() {
        return Err(MessageError(format!(
            "Electron Local Storage LevelDB not found: {}",
            source_dir.display()
        ))
        .into());
    }
    let staging = std::env::temp_dir().join(format!(
        "rp-store-leveldb-{}-{}",
        std::process::id(),
        now_millis()
    ));
    let inventory = leveldb_settings::read_local_storage_copy(&source_dir, &staging);
    let _ = std::fs::remove_dir_all(&staging);
    let inventory = inventory?;
    let settings = leveldb_settings::build_settings(&inventory);
    let report = serde_json::json!({
        "inventory": inventory,
        "settings": settings,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(ExitCode::SUCCESS)
}

fn run_match_detail(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let database = arguments.path("db")?;
    let match_id = arguments.value("match-id")?;
    let store = legacy_match_detail::MatchDetailStore::open_readonly(&database)?;
    match store.get_by_match_id(match_id) {
        Some(detail) => {
            println!("{}", serde_json::to_string_pretty(&detail)?);
            Ok(ExitCode::SUCCESS)
        }
        None => {
            eprintln!("match detail not found: {match_id}");
            Ok(ExitCode::from(2))
        }
    }
}

fn run_match_detail_inventory(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let database = arguments.path("db")?;
    let store = legacy_match_detail::MatchDetailStore::open_readonly(&database)?;
    let inventory = store.inventory()?;
    println!("{}", serde_json::to_string_pretty(&inventory)?);
    Ok(ExitCode::SUCCESS)
}

fn run_migrate(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let old_root = arguments.path("old-root")?;
    let electron_user_data = arguments.path("electron-user-data")?;
    let new_root = arguments.path("new-root")?;
    let mut options = MigrateOptions::new(old_root, electron_user_data, new_root);
    options.backup = !arguments.flag("no-backup");
    options.fail_after_step = arguments
        .optional_u64("fail-after")?
        .map(|value| value as usize);
    options.fail_after_sqlite_rows = arguments.optional_u64("fail-after-rows")?;
    if let (Some(java), Some(h2_jar), Some(output_sql)) = (
        arguments.optional_path("java"),
        arguments.optional_path("h2-jar"),
        arguments.optional_path("h2-out"),
    ) {
        options.h2_export = Some(migrate::H2ExportOptions {
            java_exe: java,
            h2_jar,
            output_sql,
        });
    }
    let report = migrate::migrate(&options)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    eprintln!("{}", report.summary_line());
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn run_verify(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let options = VerifyOptions::new(
        arguments.path("old-root")?,
        arguments.path("electron-user-data")?,
        arguments.path("new-root")?,
    );
    let report = migrate::verify(&options)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}

fn run_rollback(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let new_root = arguments.path("new-root")?;
    let report = migrate::rollback(&new_root)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(4)
    })
}

fn run_h2_export(arguments: &Arguments) -> Result<ExitCode, Box<dyn Error>> {
    let cache_dir = arguments.path("cache-dir")?;
    let java = arguments.path("java")?;
    let h2_jar = arguments.path("h2-jar")?;
    let output_sql = arguments.path("out")?;
    let main_db = cache_dir.join("rankpeek-cache.mv.db");
    if !main_db.is_file() {
        return Err(
            MessageError(format!("H2 main database not found: {}", main_db.display())).into(),
        );
    }
    let without_extension = h2_cache::strip_mv_extension(&main_db);
    let result = h2_cache::export_h2_sql(&java, &h2_jar, &without_extension, &output_sql)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(if result.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(5)
    })
}

fn print_help() {
    eprintln!("rp-store-cli <inspect|migrate|verify|rollback|h2-export> [options]");
    eprintln!("  --old-root <dir>             旧后端数据根（~/.rankpeek）");
    eprintln!("  --electron-user-data <dir>   Electron userData（%APPDATA%/RankPeek）");
    eprintln!("  --new-root <dir>             新存储根目录");
    eprintln!("  --no-backup                  跳过迁移前备份");
    eprintln!("  --fail-after <n>             测试用：第 n 步后中断");
    eprintln!("  --fail-after-rows <n>        测试用：复制到第 n 行时中断");
    eprintln!("  --java/--h2-jar/--h2-out     H2 导出参数");
    eprintln!("  --cache-dir <dir>            H2 缓存目录（h2-export 用）");
    eprintln!(
        "  leveldb-inspect              解析 Electron Local Storage（LevelDB）设置（只读副本）"
    );
    eprintln!("  --out <file>                 h2-export 输出 SQL");
    eprintln!("  match-detail --db <sqlite> --match-id <id>   读旧库单场对局详情（JSON）");
    eprintln!("  match-detail-inventory --db <sqlite>         盘点旧库详情覆盖与字段完整度");
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

#[derive(Debug)]
struct MessageError(String);

impl std::fmt::Display for MessageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl Error for MessageError {}
