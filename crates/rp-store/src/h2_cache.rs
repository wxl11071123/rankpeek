//! 旧版 H2 缓存文件（Java 专有 MVStore 格式）的识别、盘点与导出方案。
//!
//! 旧版后端用 H2 2.3.232（MODE=PostgreSQL）把战绩/召唤师缓存写到
//! <localDataRoot>/cache/rankpeek-cache.mv.db，见 LocalDatabaseConfig.java:25-33。
//! H2 是 Java 专有二进制格式，Rust 侧不直接解析；这里负责：
//! 1. 识别文件类型与格式头；
//! 2. 扫描文件里出现的表名，提示是否存在“用户数据表”（AI key/成本等）；
//! 3. 生成并（可选）执行 H2 官方工具的 SQL 导出命令，供需要时人工迁移。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::error::{IoContext, Result, StoreError};

/// H2 中属于“用户数据”的表（不可当缓存丢弃；旧版 dev 库实测有数据）。
pub const H2_USER_TABLES: &[&str] = &[
    "ai_provider_keys",
    "ai_provider_settings",
    "ai_analysis_runs",
    "cost_events",
    "cost_rollups",
];

/// H2 中属于“可重建缓存”的表。
pub const H2_CACHE_TABLES: &[&str] = &[
    "summoner_cache",
    "rank_cache",
    "match_cache",
    "game_detail_cache",
    "match_data_scope_cache",
    "match_participant_cache",
    "player_match_index",
    "player_fetch_state",
    "opgg_champion_list_cache",
    "opgg_champion_detail_cache",
    "cn_champion_meta",
    "cn_meta_sync_jobs",
    "patch_versions",
    "patch_changes",
    "lpl_champion_usage",
    "playstyle_cards",
];

/// H2 目录里的文件类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum H2FileKind {
    /// 主数据库（.mv.db / .h2.db）。
    MainDatabase,
    /// H2 明文诊断日志（.trace.db）。
    Trace,
    /// 进程锁文件（.lock.db）。
    Lock,
    /// 临时/备份文件（.temp.db / .newFile / .oldFile / .corrupt.*）。
    Temp,
    /// 其它。
    Unknown,
}

impl H2FileKind {
    /// 稳定的字符串标识（写报告用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            H2FileKind::MainDatabase => "main_database",
            H2FileKind::Trace => "trace",
            H2FileKind::Lock => "lock",
            H2FileKind::Temp => "temp",
            H2FileKind::Unknown => "unknown",
        }
    }
}

/// 单个 H2 相关文件。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct H2FileInfo {
    /// 文件名。
    pub name: String,
    /// 字节数。
    pub bytes: u64,
    /// 类型。
    pub kind: H2FileKind,
}

/// H2 缓存盘点结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct H2Inventory {
    /// 缓存目录是否存在。
    pub present: bool,
    /// 目录路径。
    pub directory: String,
    /// 目录内 H2 文件。
    pub files: Vec<H2FileInfo>,
    /// 主数据库文件路径。
    pub main_database: Option<String>,
    /// 主数据库字节数。
    pub main_bytes: u64,
    /// 格式头（例如 H:2）。
    pub format: Option<String>,
    /// 文件头前 32 字节十六进制。
    pub header_hex: Option<String>,
    /// 是否识别为 H2 MVStore 文件。
    pub header_ok: bool,
    /// 文件里扫描到的用户数据表名。
    pub user_table_markers: Vec<String>,
    /// 文件里扫描到的缓存表名（只报告前若干）。
    pub cache_table_markers: Vec<String>,
    /// 结论提示。
    pub user_data_hint: String,
    /// 用户数据状态：pending_product_confirmation（发现用户数据表）或 none。
    pub user_data_status: String,
    /// H2 官方导出命令（需要 Java + h2 jar，路径由调用方提供）。
    pub export_command: Option<String>,
    /// 导出方案说明。
    pub export_notes: Vec<String>,
    /// 告警（例如发现 lock 文件，说明旧版可能仍在运行）。
    pub warnings: Vec<String>,
}

/// 判断单个文件属于 H2 的哪一类。
pub fn classify_h2_file(path: &Path) -> H2FileKind {
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.ends_with(".mv.db") || name.ends_with(".h2.db") {
        H2FileKind::MainDatabase
    } else if name.ends_with(".trace.db") {
        H2FileKind::Trace
    } else if name.ends_with(".lock.db") {
        H2FileKind::Lock
    } else if name.ends_with(".temp.db")
        || name.ends_with(".newfile")
        || name.ends_with(".oldfile")
        || name.contains(".corrupt.")
    {
        H2FileKind::Temp
    } else {
        H2FileKind::Unknown
    }
}

/// 盘点一个 H2 缓存目录（只读，不打开数据库）。
pub fn inspect_h2_dir(directory: &Path) -> Result<H2Inventory> {
    let mut inventory = H2Inventory {
        present: directory.is_dir(),
        directory: directory.display().to_string(),
        files: Vec::new(),
        main_database: None,
        main_bytes: 0,
        format: None,
        header_hex: None,
        header_ok: false,
        user_table_markers: Vec::new(),
        cache_table_markers: Vec::new(),
        user_data_hint: String::new(),
        user_data_status: "none".to_string(),
        export_command: None,
        export_notes: default_export_notes(),
        warnings: Vec::new(),
    };

    if !inventory.present {
        inventory.user_data_hint = "H2 cache directory not found (nothing to migrate)".to_string();
        return Ok(inventory);
    }

    let mut entries = std::fs::read_dir(directory)
        .ctx(directory)?
        .filter_map(|entry| entry.ok())
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                inventory
                    .warnings
                    .push(format!("failed to stat {}: {error}", path.display()));
                continue;
            }
        };
        if !metadata.is_file() {
            continue;
        }
        let kind = classify_h2_file(&path);
        inventory.files.push(H2FileInfo {
            name: entry.file_name().to_string_lossy().to_string(),
            bytes: metadata.len(),
            kind,
        });
        if kind == H2FileKind::MainDatabase
            && inventory
                .main_database
                .as_ref()
                .map(|existing| {
                    entry.file_name().to_string_lossy() == "rankpeek-cache.mv.db"
                        || existing.contains("rankpeek-cache")
                })
                .unwrap_or(true)
        {
            inventory.main_database = Some(path.display().to_string());
            inventory.main_bytes = metadata.len();
        }
        if kind == H2FileKind::Lock {
            inventory.warnings.push(format!(
                "found H2 lock file '{}'; the legacy backend may still be running — close RankPeek before migrating",
                entry.file_name().to_string_lossy()
            ));
        }
    }

    if let Some(main) = &inventory.main_database {
        let path = PathBuf::from(main);
        inspect_main_database(&path, &mut inventory)?;
    } else {
        inventory.user_data_hint = "no H2 main database file (.mv.db/.h2.db) found".to_string();
    }

    Ok(inventory)
}

fn inspect_main_database(path: &Path, inventory: &mut H2Inventory) -> Result<()> {
    let mut file = std::fs::File::open(path).ctx(path)?;
    let mut header = [0u8; 32];
    let read = file.read(&mut header).ctx(path)?;
    let header = &header[..read];
    inventory.header_hex = Some(crate::checksum::to_hex(header));
    let format = parse_mvstore_header(header);
    inventory.header_ok = format.is_some();
    inventory.format = format;

    if !inventory.header_ok {
        inventory
            .warnings
            .push("file header does not look like H2 MVStore (expected 'H:2,' prefix)".to_string());
    }

    let markers = scan_ascii_markers(path, H2_USER_TABLES)?;
    inventory.user_table_markers = markers.iter().map(|marker| marker.to_string()).collect();
    let cache_markers = scan_ascii_markers(path, H2_CACHE_TABLES)?;
    inventory.cache_table_markers = cache_markers
        .iter()
        .map(|marker| marker.to_string())
        .collect();

    inventory.user_data_status = if inventory.user_table_markers.is_empty() {
        "none".to_string()
    } else {
        "pending_product_confirmation".to_string()
    };

    inventory.user_data_hint = if inventory.user_table_markers.is_empty() {
        "no H2 user-data table names found in file; H2 likely contains only rebuildable caches"
            .to_string()
    } else {
        format!(
            "H2 user-data table names present: {} — do NOT discard silently; use the H2 export command if these tables hold data (旧版 dev 缓存实测有 5 条 AI key/68 条 AI runs)",
            inventory.user_table_markers.join(", ")
        )
    };

    inventory.export_command = Some(render_export_command_template(path));
    Ok(())
}

fn default_export_notes() -> Vec<String> {
    vec![
        "H2 is a Java-only binary format; rp-store does not parse it.".to_string(),
        "Default policy: H2 cache tables are rebuildable and NOT migrated.".to_string(),
        "If user-owned tables (ai_provider_keys/settings, ai_analysis_runs, cost_events/rollups) may hold data, export with the official H2 Script tool (java + h2-2.3.232.jar) and import into the new store manually.".to_string(),
        "Export SQL contains sensitive data (API keys, puuid, player names); keep it out of git and reports.".to_string(),
    ]
}

/// 解析 MVStore 文件头，返回形如 "H:2" 的格式串。
pub fn parse_mvstore_header(header: &[u8]) -> Option<String> {
    if header.len() < 3 || header[0] != b'H' || header[1] != b':' {
        return None;
    }
    let end = header
        .iter()
        .position(|byte| *byte == b',')
        .unwrap_or(header.len().min(8));
    let text = std::str::from_utf8(&header[..end]).ok()?;
    if text.len() < 3 {
        return None;
    }
    Some(text.to_string())
}

/// 生成 H2 官方工具的导出命令（参数数组，避免 shell 转义问题）。
pub fn build_export_command(
    java_exe: &Path,
    h2_jar: &Path,
    database_without_extension: &Path,
    output_sql: &Path,
) -> Vec<String> {
    let db = database_without_extension
        .to_string_lossy()
        .replace('\\', "/");
    let url = format!(
        "jdbc:h2:file:{db};ACCESS_MODE_DATA=r;MODE=PostgreSQL;DATABASE_TO_UPPER=false;IFEXISTS=TRUE"
    );
    vec![
        java_exe.display().to_string(),
        "-cp".to_string(),
        h2_jar.display().to_string(),
        "org.h2.tools.Script".to_string(),
        "-url".to_string(),
        url,
        "-user".to_string(),
        "sa".to_string(),
        "-password".to_string(),
        String::new(),
        "-script".to_string(),
        output_sql.display().to_string(),
    ]
}

fn render_export_command_template(main_db: &Path) -> String {
    let without_extension = strip_mv_extension(main_db);
    let db = without_extension.to_string_lossy().replace('\\', "/");
    format!(
        "java -cp <h2-2.3.232.jar> org.h2.tools.Script -url \"jdbc:h2:file:{db};ACCESS_MODE_DATA=r;MODE=PostgreSQL;DATABASE_TO_UPPER=false;IFEXISTS=TRUE\" -user sa -password \"\" -script <out.sql>"
    )
}

/// rankpeek-cache.mv.db -> rankpeek-cache
pub fn strip_mv_extension(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    for suffix in [".mv.db", ".h2.db"] {
        if let Some(stripped) = text.strip_suffix(suffix) {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

/// 导出结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct H2ExportResult {
    /// 命令是否成功（退出码 0 且输出文件存在）。
    pub ok: bool,
    /// 输出 SQL 路径。
    pub sql_path: String,
    /// 输出 SQL 字节数。
    pub sql_bytes: u64,
    /// 实际执行的命令（脱敏后）。
    pub command: Vec<String>,
    /// stderr 末尾（诊断用）。
    pub stderr_tail: String,
}

/// 调用 H2 官方 Script 工具导出 SQL（需要本机 Java + h2 jar）。
pub fn export_h2_sql(
    java_exe: &Path,
    h2_jar: &Path,
    database_without_extension: &Path,
    output_sql: &Path,
) -> Result<H2ExportResult> {
    if !java_exe.is_file() {
        return Err(StoreError::Unsupported(format!(
            "java executable not found: {}",
            java_exe.display()
        )));
    }
    if !h2_jar.is_file() {
        return Err(StoreError::Unsupported(format!(
            "h2 jar not found: {}",
            h2_jar.display()
        )));
    }
    if let Some(parent) = output_sql.parent() {
        std::fs::create_dir_all(parent).ctx(parent)?;
    }
    let arguments = build_export_command(java_exe, h2_jar, database_without_extension, output_sql);
    let output = Command::new(&arguments[0])
        .args(&arguments[1..])
        .output()
        .map_err(|error| StoreError::Io {
            path: java_exe.to_path_buf(),
            source: error,
        })?;
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let stderr_tail = stderr
        .chars()
        .rev()
        .take(2000)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    let sql_bytes = std::fs::metadata(output_sql)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let ok = output.status.success() && sql_bytes > 0;
    Ok(H2ExportResult {
        ok,
        sql_path: output_sql.display().to_string(),
        sql_bytes,
        command: arguments,
        stderr_tail,
    })
}

fn scan_ascii_markers(path: &Path, markers: &[&'static str]) -> Result<Vec<&'static str>> {
    let mut file = std::fs::File::open(path).ctx(path)?;
    let overlap = markers
        .iter()
        .map(|marker| marker.len())
        .max()
        .unwrap_or(0)
        .saturating_sub(1);
    let mut buffer = vec![0u8; 1024 * 1024 + overlap];
    let mut carry = 0usize;
    let mut found = Vec::new();
    loop {
        let read = file.read(&mut buffer[carry..]).ctx(path)?;
        if read == 0 {
            break;
        }
        let total = carry + read;
        let haystack = &buffer[..total];
        for marker in markers {
            if found.contains(marker) {
                continue;
            }
            if contains(haystack, marker.as_bytes()) {
                found.push(*marker);
            }
        }
        if found.len() == markers.len() {
            break;
        }
        let copy_len = overlap.min(total);
        buffer.copy_within(total - copy_len..total, 0);
        carry = copy_len;
    }
    Ok(found)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}
