//! 本地测试包的数据目录布局与初始化/校验。
//!
//! 旧版数据根（`%APPDATA%\\RankPeek`，非 Windows 为 `~/.rankpeek`）下的布局被保留：
//!
//! ```text
//! <dataRoot>/
//!   cache/                      可重建缓存（旧版是 H2；新 Rust 版放 HTTP 响应缓存等）
//!   assets/                     静态资产索引（新位置；旧版 `game-assets/lcu` 只读兼容）
//!   reports/                    报告（AI 分析/教练总结等落盘）
//!   hextech/aramgg/             海斗自采数据包（与旧版完全一致的布局，可被旧版继续读取）
//!   game-assets/lcu/            旧版图标缓存（只读兼容，不主动迁移）
//!   user-store/                 用户库（工位3 负责，这里只做存在性校验）
//! ```
//!
//! [`BusinessPaths::init`] 只创建新目录，不删除/覆盖任何旧数据；[`BusinessPaths::verify`]
//! 返回只读校验报告，供 `rp-biz verify` 与测试包初始化流程使用。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// 可重建缓存目录名。
pub const CACHE_DIR: &str = "cache";
/// 静态资产目录名。
pub const ASSETS_DIR: &str = "assets";
/// 报告目录名。
pub const REPORTS_DIR: &str = "reports";
/// 海斗自采数据包目录（相对数据根，旧版兼容路径）。
pub const HEXTECH_BUNDLE_DIR: &str = "hextech/aramgg";
/// 旧版 LCU 图标缓存目录（只读兼容）。
pub const LEGACY_GAME_ASSETS_DIR: &str = "game-assets/lcu";
/// 旧版用户库文件（只读兼容）。
pub const USER_STORE_FILE: &str = "user-store/rankpeek-user-store.json";
/// 指定数据根的环境变量（旧版同名：`RANKPEEK_LOCAL_DATA_ROOT`）。
pub const LOCAL_DATA_ROOT_ENV: &str = "RANKPEEK_LOCAL_DATA_ROOT";

/// 数据根路径封装。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusinessPaths {
    root: PathBuf,
}

/// [`BusinessPaths::init`] 的结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutInit {
    /// 数据根（绝对化后的展示路径）。
    pub root: String,
    /// 本次新建的目录。
    pub created: Vec<String>,
    /// 已存在、未改动的目录。
    pub existing: Vec<String>,
}

/// 单个目录的校验结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirStatus {
    /// 布局里的逻辑名（`cache` / `assets` / `reports` / `hextechBundle`）。
    pub name: String,
    /// 绝对路径。
    pub path: String,
    /// 是否存在。
    pub exists: bool,
    /// 递归文件数。
    pub file_count: u64,
    /// 递归字节数。
    pub bytes: u64,
}

/// 只读校验报告。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutReport {
    /// 数据根。
    pub root: String,
    /// 新布局目录状态。
    pub dirs: Vec<DirStatus>,
    /// 旧版 LCU 图标缓存（存在才返回）。
    pub legacy_assets: Option<DirStatus>,
    /// 旧版用户库文件是否存在。
    pub user_store_exists: bool,
    /// 校验中发现的问题（目录缺失等）。
    pub warnings: Vec<String>,
}

impl BusinessPaths {
    /// 指定数据根。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 从环境变量 `RANKPEEK_LOCAL_DATA_ROOT` 解析；没有则用旧版默认规则。
    pub fn from_env() -> Self {
        match std::env::var_os(LOCAL_DATA_ROOT_ENV) {
            Some(value) if !value.is_empty() => Self::new(PathBuf::from(value)),
            _ => Self::new(Self::default_root()),
        }
    }

    /// 旧版默认数据根：Windows `%APPDATA%\\RankPeek`，否则 `~/.rankpeek`。
    pub fn default_root() -> PathBuf {
        if let Some(app_data) = std::env::var_os("APPDATA") {
            if !app_data.is_empty() {
                return PathBuf::from(app_data).join("RankPeek");
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            if !home.is_empty() {
                return PathBuf::from(home).join(".rankpeek");
            }
        }
        PathBuf::from(".rankpeek")
    }

    /// 数据根。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 可重建缓存目录。
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(CACHE_DIR)
    }

    /// 静态资产目录。
    pub fn assets_dir(&self) -> PathBuf {
        self.root.join(ASSETS_DIR)
    }

    /// 报告目录。
    pub fn reports_dir(&self) -> PathBuf {
        self.root.join(REPORTS_DIR)
    }

    /// 海斗自采数据包目录（旧版兼容）。
    pub fn hextech_bundle_dir(&self) -> PathBuf {
        self.root.join(HEXTECH_BUNDLE_DIR)
    }

    /// 旧版 LCU 图标缓存目录。
    pub fn legacy_game_assets_dir(&self) -> PathBuf {
        self.root.join(LEGACY_GAME_ASSETS_DIR)
    }

    /// 旧版用户库文件。
    pub fn user_store_path(&self) -> PathBuf {
        self.root.join(USER_STORE_FILE)
    }

    /// 本 crate 自有的用户态小数据目录（抽签历史等；不动 rp-store 的 user-store.json）。
    pub fn user_aux_dir(&self) -> PathBuf {
        self.root.join("user-store").join("rp-business")
    }

    /// 新布局要求的目录（逻辑名, 路径）。
    pub fn required_dirs(&self) -> [(&'static str, PathBuf); 4] {
        [
            ("cache", self.cache_dir()),
            ("assets", self.assets_dir()),
            ("reports", self.reports_dir()),
            ("hextechBundle", self.hextech_bundle_dir()),
        ]
    }

    /// 创建新布局目录（幂等；不删除任何已有数据）。
    pub fn init(&self) -> io::Result<LayoutInit> {
        let mut created = Vec::new();
        let mut existing = Vec::new();
        for (_, path) in self.required_dirs() {
            if path.is_dir() {
                existing.push(display(&path));
            } else {
                fs::create_dir_all(&path)?;
                created.push(display(&path));
            }
        }
        Ok(LayoutInit {
            root: display(&self.root),
            created,
            existing,
        })
    }

    /// 只读校验：目录存在性、文件数/字节数、旧数据兼容项。
    pub fn verify(&self) -> LayoutReport {
        let mut dirs = Vec::new();
        let mut warnings = Vec::new();
        for (name, path) in self.required_dirs() {
            let status = dir_status(name, &path);
            if !status.exists {
                warnings.push(format!("缺少目录 {name}: {}", status.path));
            }
            dirs.push(status);
        }
        let legacy = self.legacy_game_assets_dir();
        let legacy_assets = if legacy.is_dir() {
            Some(dir_status("legacyGameAssets", &legacy))
        } else {
            None
        };
        LayoutReport {
            root: display(&self.root),
            dirs,
            legacy_assets,
            user_store_exists: self.user_store_path().is_file(),
            warnings,
        }
    }
}

fn dir_status(name: &str, path: &Path) -> DirStatus {
    let (file_count, bytes) = if path.is_dir() {
        dir_usage(path)
    } else {
        (0, 0)
    };
    DirStatus {
        name: name.to_string(),
        path: display(path),
        exists: path.is_dir(),
        file_count,
        bytes,
    }
}

/// 递归统计目录下的文件数与字节数（不跟随符号链接；忽略读不了的子项）。
fn dir_usage(path: &Path) -> (u64, u64) {
    let mut files = 0_u64;
    let mut bytes = 0_u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                files += 1;
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (files, bytes)
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("rp-biz-paths-{tag}-{unique}"));
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    #[test]
    fn init_creates_layout_and_is_idempotent() {
        let root = temp_root("init");
        let paths = BusinessPaths::new(&root);
        let first = paths.init().expect("init");
        assert_eq!(first.created.len(), 4);
        assert!(paths.cache_dir().is_dir());
        assert!(paths.assets_dir().is_dir());
        assert!(paths.reports_dir().is_dir());
        assert!(paths.hextech_bundle_dir().is_dir());
        let second = paths.init().expect("re-init");
        assert!(second.created.is_empty());
        assert_eq!(second.existing.len(), 4);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn verify_reports_missing_dirs() {
        let root = temp_root("verify");
        let paths = BusinessPaths::new(&root);
        let report = paths.verify();
        assert_eq!(report.dirs.len(), 4);
        assert!(report.dirs.iter().all(|d| !d.exists));
        assert_eq!(report.warnings.len(), 4);
        assert!(!report.user_store_exists);
        assert!(report.legacy_assets.is_none());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn verify_counts_files_and_legacy_items() {
        let root = temp_root("counts");
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init");
        fs::write(paths.cache_dir().join("a.bin"), b"hello").expect("write");
        fs::create_dir_all(paths.legacy_game_assets_dir().join("champion")).expect("legacy dir");
        fs::write(
            paths
                .legacy_game_assets_dir()
                .join("champion")
                .join("1.png"),
            [1_u8, 2],
        )
        .expect("png");
        fs::create_dir_all(root.join("user-store")).expect("user store dir");
        fs::write(paths.user_store_path(), b"{}").expect("user store");
        let report = paths.verify();
        assert!(report.warnings.is_empty());
        let cache = report
            .dirs
            .iter()
            .find(|d| d.name == "cache")
            .expect("cache");
        assert_eq!(cache.file_count, 1);
        assert_eq!(cache.bytes, 5);
        assert!(report.user_store_exists);
        let legacy = report.legacy_assets.expect("legacy");
        assert_eq!(legacy.file_count, 1);
        fs::remove_dir_all(&root).ok();
    }
}
