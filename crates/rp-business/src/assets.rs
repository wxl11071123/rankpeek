//! 静态资产索引（离线可复验）。
//!
//! 旧版图标缓存与安装包内置资产是两块真实静态数据：
//! - 旧版 LCU 图标缓存：`<dataRoot>/game-assets/lcu/{champion,item,spell,augment,profile}/{id}.png`
//!   （`AssetService` 的落盘位置，见盘点文档 §4.6）；
//! - 安装包内置资产：`<install>/resources/public/`（hextech-model / hextech-recommendation /
//!   branding 等版本化文件）。
//!
//! 本模块把目录扫描成可校验的索引（文件相对路径 + 字节数 + sha256），写入
//! `<dataRoot>/assets/index.json`，并提供离线校验：缺文件 / 大小不符 / 哈希不符 /
//! 索引外新增文件。整个流程不联网，也不依赖旧版进程。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::time::format_iso8601_utc;

/// 索引格式版本。
pub const INDEX_SCHEMA_VERSION: u32 = 1;
/// 索引文件名（位于 `<dataRoot>/assets/index.json`）。
pub const INDEX_FILE: &str = "index.json";
/// 旧版 LCU 图标缓存的来源标识。
pub const SOURCE_LEGACY_LCU: &str = "legacy-lcu";
/// 安装包内置资产的来源标识。
pub const SOURCE_PUBLIC: &str = "public";
/// 已知的 LCU 资产类别（其余归为 `other`）。
pub const KNOWN_KINDS: [&str; 5] = ["augment", "champion", "item", "profile", "spell"];

/// 静态资产索引错误。
#[derive(Debug, Error)]
pub enum AssetError {
    /// 文件 IO 错误。
    #[error("asset io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 原始错误。
        #[source]
        source: io::Error,
    },
    /// 索引 JSON 错误。
    #[error("asset index json error: {0}")]
    Json(#[from] serde_json::Error),
    /// 索引文件不存在。
    #[error("asset index not found: {0}")]
    IndexNotFound(String),
    /// 目录不存在或不是目录。
    #[error("asset root is not a directory: {0}")]
    MissingRoot(String),
    /// 索引里的来源没有对应的根目录。
    #[error("asset index references unknown source: {0}")]
    UnknownSource(String),
}

/// 一条资产记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetEntry {
    /// 来源（`legacy-lcu` / `public`）。
    pub source: String,
    /// 类别（`champion`/`item`/`spell`/`augment`/`profile`/`other`）。
    pub kind: String,
    /// 相对根目录的路径，统一用 `/`。
    pub relative_path: String,
    /// 字节数。
    pub bytes: u64,
    /// SHA-256（小写十六进制）。
    pub sha256: String,
}

/// 一个资产根目录的汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetRootSummary {
    /// 来源标识。
    pub source: String,
    /// 生成索引时的根目录（用于展示/排查）。
    pub root: String,
    /// 文件数。
    pub entries: usize,
    /// 总字节数。
    pub bytes: u64,
    /// 该根目录清单指纹：sha256(`source/relativePath:bytes:sha256\n` 排序拼接)。
    #[serde(default)]
    pub fingerprint: String,
}

/// 资产索引（写入 `assets/index.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetIndex {
    /// 格式版本。
    pub schema_version: u32,
    /// 生成时间（ISO-8601 UTC）。
    pub generated_at: String,
    /// 根目录汇总。
    pub roots: Vec<AssetRootSummary>,
    /// 资产条目（按来源 + 路径排序）。
    pub entries: Vec<AssetEntry>,
    /// 类别 → 条数。
    pub counts: BTreeMap<String, usize>,
    /// 总字节数。
    pub total_bytes: u64,
    /// 整份索引清单指纹：sha256(`source/relativePath:bytes:sha256\n` 排序拼接)。
    /// 用于和旧安装包 public 清单对拍（同一份资产必须得到同一个指纹）。
    #[serde(default)]
    pub fingerprint: String,
}

/// 索引校验报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetVerifyReport {
    /// 被校验的索引路径。
    pub index_path: String,
    /// 校验条目数。
    pub checked: usize,
    /// 缺失文件（相对路径）。
    pub missing: Vec<String>,
    /// 大小不符。
    pub size_mismatch: Vec<String>,
    /// 哈希不符。
    pub hash_mismatch: Vec<String>,
    /// 索引外新增文件。
    pub unexpected: Vec<String>,
    /// 是否全部通过。
    pub ok: bool,
}

impl AssetVerifyReport {
    fn finish(mut self) -> Self {
        self.ok = self.missing.is_empty()
            && self.size_mismatch.is_empty()
            && self.hash_mismatch.is_empty()
            && self.unexpected.is_empty();
        self
    }
}

/// 扫描一个资产根目录，生成条目（按相对路径排序）。
pub fn scan_root(
    source: &str,
    root: &Path,
) -> Result<(Vec<AssetEntry>, AssetRootSummary), AssetError> {
    if !root.is_dir() {
        return Err(AssetError::MissingRoot(root.to_string_lossy().into_owned()));
    }
    let mut entries = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read_dir = fs::read_dir(&dir).map_err(|error| AssetError::Io {
            path: dir.to_string_lossy().into_owned(),
            source: error,
        })?;
        for entry in read_dir {
            let entry = entry.map_err(|error| AssetError::Io {
                path: dir.to_string_lossy().into_owned(),
                source: error,
            })?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|error| AssetError::Io {
                path: path.to_string_lossy().into_owned(),
                source: error,
            })?;
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                let relative_path = relative_slash_path(root, &path);
                let bytes = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                let sha256 = sha256_file(&path).map_err(|error| AssetError::Io {
                    path: path.to_string_lossy().into_owned(),
                    source: error,
                })?;
                entries.push(AssetEntry {
                    source: source.to_string(),
                    kind: classify_kind(&relative_path).to_string(),
                    relative_path,
                    bytes,
                    sha256,
                });
            }
        }
    }
    entries.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    let summary = AssetRootSummary {
        source: source.to_string(),
        root: root.to_string_lossy().into_owned(),
        entries: entries.len(),
        bytes: entries.iter().map(|entry| entry.bytes).sum(),
        fingerprint: entries_fingerprint(&entries),
    };
    Ok((entries, summary))
}

/// 扫描多个根目录并生成索引。
pub fn build_index(
    roots: &[(String, PathBuf)],
    generated_at_ms: i64,
) -> Result<AssetIndex, AssetError> {
    let mut entries = Vec::new();
    let mut summaries = Vec::new();
    for (source, root) in roots {
        let (mut root_entries, summary) = scan_root(source, root)?;
        entries.append(&mut root_entries);
        summaries.push(summary);
    }
    entries.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.relative_path.cmp(&right.relative_path))
    });
    let mut counts = BTreeMap::new();
    for entry in &entries {
        *counts.entry(entry.kind.clone()).or_insert(0) += 1;
    }
    let total_bytes = entries.iter().map(|entry| entry.bytes).sum();
    let fingerprint = entries_fingerprint(&entries);
    Ok(AssetIndex {
        schema_version: INDEX_SCHEMA_VERSION,
        generated_at: format_iso8601_utc(generated_at_ms),
        roots: summaries,
        entries,
        counts,
        total_bytes,
        fingerprint,
    })
}

/// 原子写入索引（`<assets>/index.json`）。
pub fn write_index(path: &Path, index: &AssetIndex) -> Result<(), AssetError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| AssetError::Io {
        path: parent.to_string_lossy().into_owned(),
        source: error,
    })?;
    let bytes = serde_json::to_vec_pretty(index)?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "index.json".to_string());
    let temp = parent.join(format!(".{file_name}.tmp"));
    fs::write(&temp, bytes).map_err(|error| AssetError::Io {
        path: temp.to_string_lossy().into_owned(),
        source: error,
    })?;
    if path.exists() {
        fs::remove_file(path).map_err(|error| AssetError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })?;
    }
    fs::rename(&temp, path).map_err(|error| AssetError::Io {
        path: path.to_string_lossy().into_owned(),
        source: error,
    })
}

/// 读取索引文件。
pub fn read_index(path: &Path) -> Result<AssetIndex, AssetError> {
    if !path.is_file() {
        return Err(AssetError::IndexNotFound(
            path.to_string_lossy().into_owned(),
        ));
    }
    let bytes = fs::read(path).map_err(|error| AssetError::Io {
        path: path.to_string_lossy().into_owned(),
        source: error,
    })?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// 按索引校验目录：缺文件 / 大小不符 / 哈希不符 / 索引外新增文件。
pub fn verify_index(
    index_path: &Path,
    index: &AssetIndex,
    roots: &[(String, PathBuf)],
) -> Result<AssetVerifyReport, AssetError> {
    let root_map: BTreeMap<&str, &Path> = roots
        .iter()
        .map(|(source, path)| (source.as_str(), path.as_path()))
        .collect();
    let mut report = AssetVerifyReport {
        index_path: index_path.to_string_lossy().into_owned(),
        checked: index.entries.len(),
        missing: Vec::new(),
        size_mismatch: Vec::new(),
        hash_mismatch: Vec::new(),
        unexpected: Vec::new(),
        ok: false,
    };
    let mut indexed_paths: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for entry in &index.entries {
        let Some(root) = root_map.get(entry.source.as_str()) else {
            return Err(AssetError::UnknownSource(entry.source.clone()));
        };
        indexed_paths
            .entry(entry.source.as_str())
            .or_default()
            .insert(entry.relative_path.clone());
        let path = root.join(
            entry
                .relative_path
                .replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        let display = format!("{}/{}", entry.source, entry.relative_path);
        if !path.is_file() {
            report.missing.push(display);
            continue;
        }
        let actual_bytes = fs::metadata(&path)
            .map_err(|error| AssetError::Io {
                path: path.to_string_lossy().into_owned(),
                source: error,
            })?
            .len();
        if actual_bytes != entry.bytes {
            report.size_mismatch.push(display);
            continue;
        }
        let actual_sha = sha256_file(&path).map_err(|error| AssetError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })?;
        if actual_sha != entry.sha256 {
            report.hash_mismatch.push(display);
        }
    }
    // 索引外新增文件（只比较路径，不重复算哈希）
    for (source, root) in roots {
        if !root.is_dir() {
            return Err(AssetError::MissingRoot(root.to_string_lossy().into_owned()));
        }
        let known = indexed_paths.get(source.as_str());
        for relative_path in collect_relative_paths(root)? {
            let is_known = known.is_some_and(|set| set.contains(&relative_path));
            if !is_known {
                report.unexpected.push(format!("{source}/{relative_path}"));
            }
        }
    }
    Ok(report.finish())
}

/// 根据相对路径的第一段判断资产类别。
///
/// LCU 图标缓存用已知类别（`champion/item/spell/augment/profile`）；安装包 public 的
/// 顶层目录（`hextech-model`/`hextech-recommendation`/`branding` 等）按目录名归类；
/// 顶层散文件归 `other`。
pub fn classify_kind(relative_path: &str) -> &'static str {
    let first = relative_path.split('/').next().unwrap_or_default();
    let lower = first.to_ascii_lowercase();
    if let Some(kind) = KNOWN_KINDS.iter().copied().find(|kind| *kind == lower) {
        return kind;
    }
    if first.is_empty() || lower == "other" {
        return "other";
    }
    // 顶层目录名本身可读时按它归类（静态字符串无法动态返回，用 match 覆盖 public 已知目录）
    match lower.as_str() {
        "hextech-model" => "hextech-model",
        "hextech-recommendation" => "hextech-recommendation",
        "branding" => "branding",
        _ => "other",
    }
}

/// 计算文件 SHA-256（流式读取，大文件不占内存）。
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    Ok(output)
}

/// 清单指纹：按 `source/relativePath:bytes:sha256` 排序后拼接，再取 sha256。
pub fn entries_fingerprint(entries: &[AssetEntry]) -> String {
    let mut lines: Vec<String> = entries
        .iter()
        .map(|entry| {
            format!(
                "{}/{}:{}:{}",
                entry.source, entry.relative_path, entry.bytes, entry.sha256
            )
        })
        .collect();
    lines.sort();
    let mut hasher = Sha256::new();
    for line in lines {
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn collect_relative_paths(root: &Path) -> Result<Vec<String>, AssetError> {
    let mut paths = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read_dir = fs::read_dir(&dir).map_err(|error| AssetError::Io {
            path: dir.to_string_lossy().into_owned(),
            source: error,
        })?;
        for entry in read_dir {
            let entry = entry.map_err(|error| AssetError::Io {
                path: dir.to_string_lossy().into_owned(),
                source: error,
            })?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|error| AssetError::Io {
                path: path.to_string_lossy().into_owned(),
                source: error,
            })?;
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                paths.push(relative_slash_path(root, &path));
            }
        }
    }
    paths.sort();
    Ok(paths)
}

fn relative_slash_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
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
        let root = std::env::temp_dir().join(format!("rp-biz-assets-{tag}-{unique}"));
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, bytes).expect("write");
    }

    fn sample_roots(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = temp_root(tag);
        let lcu = base.join("game-assets").join("lcu");
        let public = base.join("public");
        write_file(&lcu, "champion/1.png", b"champion-1");
        write_file(&lcu, "champion/157.png", b"champion-157");
        write_file(&lcu, "item/1001.png", b"item-1001");
        write_file(&lcu, "augment/3176.png", b"augment-3176");
        write_file(&public, "hextech-model/W1.f32", b"W1");
        write_file(
            &public,
            "hextech-recommendation/recommendation-pack.json",
            b"{}",
        );
        (base, lcu, public)
    }

    fn roots(lcu: &Path, public: &Path) -> Vec<(String, PathBuf)> {
        vec![
            (SOURCE_LEGACY_LCU.to_string(), lcu.to_path_buf()),
            (SOURCE_PUBLIC.to_string(), public.to_path_buf()),
        ]
    }

    #[test]
    fn scans_roots_and_classifies_kinds() {
        let (base, lcu, public) = sample_roots("scan");
        let (entries, summary) = scan_root(SOURCE_LEGACY_LCU, &lcu).expect("scan lcu");
        assert_eq!(entries.len(), 4);
        assert_eq!(summary.entries, 4);
        assert!(entries.iter().any(|entry| entry.kind == "champion"));
        assert!(entries.iter().any(|entry| entry.kind == "item"));
        assert!(entries.iter().any(|entry| entry.kind == "augment"));
        assert!(entries
            .iter()
            .all(|entry| entry.relative_path.contains('/')));
        let (public_entries, _) = scan_root(SOURCE_PUBLIC, &public).expect("scan public");
        assert_eq!(public_entries.len(), 2);
        assert_eq!(public_entries[0].kind, "hextech-model");
        assert_eq!(classify_kind("other/thing.bin"), "other");
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn build_write_read_roundtrip() {
        let (base, lcu, public) = sample_roots("roundtrip");
        let index = build_index(&roots(&lcu, &public), 1_793_109_247_445).expect("build");
        assert_eq!(index.schema_version, INDEX_SCHEMA_VERSION);
        assert_eq!(index.entries.len(), 6);
        assert_eq!(index.total_bytes, 10 + 12 + 9 + 12 + 2 + 2);
        assert_eq!(index.counts.get("champion"), Some(&2));
        assert_eq!(index.roots.len(), 2);
        assert_eq!(index.generated_at, "2026-10-27T13:54:07.445Z");
        assert_eq!(index.fingerprint.len(), 64);
        assert_eq!(index.roots[0].fingerprint.len(), 64);
        assert_ne!(index.roots[0].fingerprint, index.roots[1].fingerprint);
        // 指纹稳定：同样内容重复构建结果一致
        let rebuilt = build_index(&roots(&lcu, &public), 1_793_109_247_445).expect("rebuild");
        assert_eq!(rebuilt.fingerprint, index.fingerprint);
        let path = base.join("assets").join(INDEX_FILE);
        write_index(&path, &index).expect("write");
        let loaded = read_index(&path).expect("read");
        assert_eq!(loaded, index);
        // 重复写入覆盖成功
        write_index(&path, &index).expect("rewrite");
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn verify_detects_missing_size_hash_and_unexpected() {
        let (base, lcu, public) = sample_roots("verify");
        let index = build_index(&roots(&lcu, &public), 0).expect("build");
        let index_path = base.join("assets").join(INDEX_FILE);
        write_index(&index_path, &index).expect("write");
        let report = verify_index(&index_path, &index, &roots(&lcu, &public)).expect("verify ok");
        assert!(report.ok, "report={report:?}");
        assert_eq!(report.checked, 6);

        fs::remove_file(lcu.join("champion").join("1.png")).expect("remove");
        write_file(&lcu, "item/1001.png", b"item-1001-changed");
        write_file(&lcu, "champion/999.png", b"new");
        let report = verify_index(&index_path, &index, &roots(&lcu, &public)).expect("verify");
        assert!(!report.ok);
        assert_eq!(report.missing.len(), 1);
        assert!(report.missing[0].contains("champion/1.png"));
        assert_eq!(report.size_mismatch.len(), 1);
        assert!(report.size_mismatch[0].contains("item/1001.png"));
        assert_eq!(report.unexpected.len(), 1);
        assert!(report.unexpected[0].contains("champion/999.png"));
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn verify_reports_hash_mismatch_with_same_size() {
        let (base, lcu, public) = sample_roots("hash");
        let index = build_index(&roots(&lcu, &public), 0).expect("build");
        let index_path = base.join("assets").join(INDEX_FILE);
        write_index(&index_path, &index).expect("write");
        // 同长度不同内容：只有哈希能发现
        write_file(&lcu, "champion/1.png", b"CHAMPION-1");
        let report = verify_index(&index_path, &index, &roots(&lcu, &public)).expect("verify");
        assert!(!report.ok);
        assert_eq!(report.size_mismatch.len(), 0);
        assert_eq!(report.hash_mismatch.len(), 1);
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn missing_index_and_roots_are_errors() {
        let (base, lcu, public) = sample_roots("errors");
        let index = build_index(&roots(&lcu, &public), 0).expect("build");
        let path = base.join("assets").join(INDEX_FILE);
        assert!(matches!(
            read_index(&path),
            Err(AssetError::IndexNotFound(_))
        ));
        assert!(matches!(
            scan_root(SOURCE_LEGACY_LCU, &base.join("nope")),
            Err(AssetError::MissingRoot(_))
        ));
        let mut broken = index.clone();
        broken.entries.push(AssetEntry {
            source: "unknown".into(),
            kind: "other".into(),
            relative_path: "x".into(),
            bytes: 1,
            sha256: "0".repeat(64),
        });
        assert!(matches!(
            verify_index(&path, &broken, &roots(&lcu, &public)),
            Err(AssetError::UnknownSource(_))
        ));
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn sha256_file_matches_known_vector() {
        let base = temp_root("sha");
        let path = base.join("abc.bin");
        fs::write(&path, b"abc").expect("write");
        assert_eq!(
            sha256_file(&path).expect("hash"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        fs::remove_dir_all(&base).ok();
    }

    /// 可选真机只读校验：设置 `RANKPEEK_LEGACY_DATA_ROOT` 后扫描真实旧图标缓存。
    #[test]
    fn real_legacy_icon_cache_can_be_indexed_when_env_set() {
        let Ok(root) = std::env::var("RANKPEEK_LEGACY_DATA_ROOT") else {
            eprintln!("skip: RANKPEEK_LEGACY_DATA_ROOT 未设置");
            return;
        };
        let lcu = PathBuf::from(root).join("game-assets").join("lcu");
        let (entries, summary) = scan_root(SOURCE_LEGACY_LCU, &lcu).expect("scan real icons");
        assert!(summary.entries >= 400, "entries={}", summary.entries);
        for kind in KNOWN_KINDS {
            assert!(
                entries.iter().any(|entry| entry.kind == kind),
                "缺少类别 {kind}"
            );
        }
        eprintln!(
            "real legacy icon cache: entries={} bytes={}",
            summary.entries, summary.bytes
        );
    }
}
