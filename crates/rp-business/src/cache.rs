//! 通用本地文件缓存：数据文件 + sidecar 元数据，支持 TTL、过期读与原子写。
//!
//! 设计目标（与旧版"网络失败返回缓存并标记 stale"的降级行为对齐）：
//! - [`FileCache::get`] **过期也返回**，由调用方决定是否标记 stale，而不是直接当未命中；
//! - 写入先落临时文件再 rename，避免半截文件被读到；
//! - key 只允许 `[A-Za-z0-9._-]`，防止 `..` 之类路径穿越。
//!
//! 缓存目录布局：`<root>/<key>.bin` + `<root>/<key>.json`（元数据）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 缓存 key 最大长度。
const MAX_KEY_LEN: usize = 128;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 缓存错误。
#[derive(Debug, Error)]
pub enum CacheError {
    /// key 非法（空、过长、含路径分隔符或 `..`）。
    #[error("invalid cache key: {0}")]
    InvalidKey(String),
    /// 文件 IO 错误。
    #[error("cache io error: {0}")]
    Io(#[from] io::Error),
    /// 元数据 JSON 错误。
    #[error("cache metadata error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheMeta {
    key: String,
    stored_at_ms: i64,
    expires_at_ms: Option<i64>,
}

/// 一条缓存记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    /// key。
    pub key: String,
    /// 原始字节。
    pub bytes: Vec<u8>,
    /// 写入时间（Unix 毫秒）。
    pub stored_at_ms: i64,
    /// 过期时间（Unix 毫秒；`None` 表示不过期）。
    pub expires_at_ms: Option<i64>,
}

impl CacheEntry {
    /// 在 `now_ms` 时刻是否已过期。
    pub fn is_expired(&self, now_ms: i64) -> bool {
        matches!(self.expires_at_ms, Some(expires) if now_ms >= expires)
    }
}

/// 命中结果：过期命中也会返回（`expired=true`），供离线降级使用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheHit {
    /// 缓存记录。
    pub entry: CacheEntry,
    /// 是否已过期。
    pub expired: bool,
}

/// 缓存统计。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    /// 记录数。
    pub entries: usize,
    /// 数据总字节数。
    pub bytes: u64,
    /// 已过期记录数。
    pub expired: usize,
}

/// 文件缓存。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCache {
    root: PathBuf,
}

impl FileCache {
    /// 指定缓存目录（不存在时首次写入自动创建）。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 缓存目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 读取缓存；不存在返回 `Ok(None)`，过期仍返回（`expired=true`）。
    ///
    /// `now_ms` 只用于标记 `expired`，不改变"过期也可读"的行为。
    pub fn get(&self, key: &str, now_ms: i64) -> Result<Option<CacheHit>, CacheError> {
        validate_key(key)?;
        let data_path = self.data_path(key);
        let meta_path = self.meta_path(key);
        if !data_path.is_file() || !meta_path.is_file() {
            return Ok(None);
        }
        let meta: CacheMeta = serde_json::from_slice(&fs::read(&meta_path)?)?;
        let bytes = fs::read(&data_path)?;
        let entry = CacheEntry {
            key: key.to_string(),
            bytes,
            stored_at_ms: meta.stored_at_ms,
            expires_at_ms: meta.expires_at_ms,
        };
        let expired = entry.is_expired(now_ms);
        Ok(Some(CacheHit { entry, expired }))
    }

    /// 写入缓存（`ttl=None` 表示不过期），`now_ms` 由调用方传入便于测试。
    pub fn put(
        &self,
        key: &str,
        bytes: &[u8],
        ttl: Option<Duration>,
        now_ms: i64,
    ) -> Result<(), CacheError> {
        validate_key(key)?;
        fs::create_dir_all(&self.root)?;
        let data_path = self.data_path(key);
        write_atomic(&data_path, bytes)?;
        let meta = CacheMeta {
            key: key.to_string(),
            stored_at_ms: now_ms,
            expires_at_ms: ttl.map(|ttl| now_ms.saturating_add(ttl.as_millis() as i64)),
        };
        write_atomic(&self.meta_path(key), &serde_json::to_vec(&meta)?)?;
        Ok(())
    }

    /// 删除一条缓存；返回是否确实删掉了数据文件。
    pub fn remove(&self, key: &str) -> Result<bool, CacheError> {
        validate_key(key)?;
        let data_path = self.data_path(key);
        let meta_path = self.meta_path(key);
        let existed = data_path.exists() || meta_path.exists();
        if data_path.exists() {
            fs::remove_file(&data_path)?;
        }
        if meta_path.exists() {
            fs::remove_file(&meta_path)?;
        }
        Ok(existed)
    }

    /// 统计当前缓存（`now_ms` 用于判断过期条数）。
    pub fn stats(&self, now_ms: i64) -> Result<CacheStats, CacheError> {
        if !self.root.is_dir() {
            return Ok(CacheStats {
                entries: 0,
                bytes: 0,
                expired: 0,
            });
        }
        let mut entries = 0_usize;
        let mut bytes = 0_u64;
        let mut expired = 0_usize;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("bin") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let meta_path = self.meta_path(stem);
            if !meta_path.is_file() {
                continue;
            }
            let Ok(meta_bytes) = fs::read(&meta_path) else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<CacheMeta>(&meta_bytes) else {
                continue;
            };
            entries += 1;
            bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            if matches!(meta.expires_at_ms, Some(expires) if now_ms >= expires) {
                expired += 1;
            }
        }
        Ok(CacheStats {
            entries,
            bytes,
            expired,
        })
    }

    /// 清空缓存目录下的 `.bin`/`.json` 文件；返回删除的 key 数。
    pub fn clear(&self) -> Result<usize, CacheError> {
        if !self.root.is_dir() {
            return Ok(0);
        }
        let mut removed = 0_usize;
        for entry in fs::read_dir(&self.root)? {
            let path = entry?.path();
            if !path.is_file() {
                continue;
            }
            let extension = path.extension().and_then(|ext| ext.to_str());
            if matches!(extension, Some("bin") | Some("json")) {
                fs::remove_file(&path)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn data_path(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.bin"))
    }

    fn meta_path(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.json"))
    }
}

fn validate_key(key: &str) -> Result<(), CacheError> {
    if key.is_empty() || key.len() > MAX_KEY_LEN {
        return Err(CacheError::InvalidKey(key.to_string()));
    }
    if key.contains("..")
        || key.starts_with('.')
        || !key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(CacheError::InvalidKey(key.to_string()));
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "cache".to_string());
    let temp = parent.join(format!(".{file_name}.{sequence}.tmp"));
    fs::write(&temp, bytes)?;
    match fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            fs::remove_file(&temp).ok();
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("rp-biz-cache-{tag}-{unique}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn put_then_get_roundtrip() {
        let dir = temp_dir("roundtrip");
        let cache = FileCache::new(&dir);
        cache
            .put("bundle.manifest", b"{\"version\":1}", None, 1_000)
            .expect("put");
        let hit = cache
            .get("bundle.manifest", 1_000)
            .expect("get")
            .expect("hit");
        assert_eq!(hit.entry.bytes, b"{\"version\":1}");
        assert_eq!(hit.entry.stored_at_ms, 1_000);
        assert_eq!(hit.entry.expires_at_ms, None);
        assert!(!hit.expired);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn expired_entry_is_returned_and_flagged() {
        let dir = temp_dir("expiry");
        let cache = FileCache::new(&dir);
        cache
            .put("manifest", b"cached", Some(Duration::from_secs(60)), 1_000)
            .expect("put");
        let fresh = cache.get("manifest", 1_000).expect("get").expect("hit");
        assert!(!fresh.expired);
        // 命中时 is_expired 由调用方按当前时间判断（写入 1000ms + TTL 60s = 61000ms 过期）
        assert!(!fresh.entry.is_expired(60_999));
        assert!(fresh.entry.is_expired(61_000));
        let stats = cache.stats(61_000).expect("stats");
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.expired, 1);
        assert_eq!(stats.bytes, 6);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_entry_is_none() {
        let dir = temp_dir("missing");
        let cache = FileCache::new(&dir);
        assert!(cache.get("nope", 0).expect("get").is_none());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_keys_are_rejected() {
        let dir = temp_dir("keys");
        let cache = FileCache::new(&dir);
        for key in [
            "",
            "..",
            "../escape",
            "a/b",
            "a\\b",
            ".hidden",
            "with space",
        ] {
            let error = cache.get(key, 0).expect_err("should reject");
            assert!(matches!(error, CacheError::InvalidKey(_)), "key={key}");
        }
        assert!(cache.get("ok-key_1.2", 0).is_ok());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn overwrite_is_atomic_and_removes_temp() {
        let dir = temp_dir("overwrite");
        let cache = FileCache::new(&dir);
        cache.put("k", b"first", None, 1).expect("put 1");
        cache.put("k", b"second", None, 2).expect("put 2");
        let hit = cache.get("k", 2).expect("get").expect("hit");
        assert_eq!(hit.entry.bytes, b"second");
        assert_eq!(hit.entry.stored_at_ms, 2);
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn remove_and_clear() {
        let dir = temp_dir("remove");
        let cache = FileCache::new(&dir);
        cache.put("a", b"1", None, 1).expect("put a");
        cache.put("b", b"2", None, 1).expect("put b");
        assert!(cache.remove("a").expect("remove"));
        assert!(cache.get("a", 1).expect("get").is_none());
        assert_eq!(cache.clear().expect("clear"), 2);
        assert_eq!(cache.stats(1).expect("stats").entries, 0);
        fs::remove_dir_all(&dir).ok();
    }
}
