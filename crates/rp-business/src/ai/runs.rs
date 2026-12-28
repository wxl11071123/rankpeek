//! AI 运行记录（旧 `LocalAiRunRepository` / `LocalAiRun` / `/api/v1/ai/runs` 移植）。
//!
//! 旧版语义：
//! - 每次分析创建一个 run：状态 started → succeeded / failed；
//! - 记录 endpoint（pregame/postgame/coach-summary）、provider、model、请求 sha256、响应原文/JSON、
//!   错误 code/message、token 用量、成本明细、创建/更新时间；
//! - 列表按 id 倒序，支持 endpoint/status 过滤与 limit/offset；单条按 id 读取；
//! - 落盘在本机 `<aux>/ai/runs.json`（只在本地，不上报）；上限 500 条。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::time::now_ms;

use super::cost::AiCostBreakdown;
use super::{AiError, AiTokenUsage};

/// 运行记录上限。
pub const MAX_AI_RUNS: usize = 500;

/// 一条 AI 运行记录（旧 `LocalAiRun` 的可见字段）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiRunRecord {
    /// 自增 id。
    pub id: u64,
    /// 端点：pregame / postgame / coach-summary。
    pub endpoint: String,
    /// 服务商。
    pub provider: String,
    /// 模型。
    pub model: String,
    /// 状态：started / succeeded / failed。
    pub status: String,
    /// 请求体 sha256。
    pub request_hash: String,
    /// 成功时的模型输出原文（旧 responseRawJson）。
    pub response_text: String,
    /// 失败 code。
    pub error_code: String,
    /// 失败 message。
    pub error_message: String,
    /// token 用量。
    pub usage: AiTokenUsage,
    /// 成本（未知/失败时 None）。
    pub cost: Option<AiCostBreakdown>,
    /// 创建时间（Unix 毫秒）。
    pub created_at: i64,
    /// 更新时间（Unix 毫秒）。
    pub updated_at: i64,
}

impl Default for AiRunRecord {
    fn default() -> Self {
        Self {
            id: 0,
            endpoint: String::new(),
            provider: String::new(),
            model: String::new(),
            status: "started".to_string(),
            request_hash: String::new(),
            response_text: String::new(),
            error_code: String::new(),
            error_message: String::new(),
            usage: AiTokenUsage::default(),
            cost: None,
            created_at: 0,
            updated_at: 0,
        }
    }
}

/// 运行列表（旧 `LocalAiRunListResponse` 加 total 便于 UI 分页）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiRunList {
    /// 过滤后的总条数。
    pub total: usize,
    /// 当前页（id 倒序）。
    pub runs: Vec<AiRunRecord>,
}

/// 运行记录存储文件。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RunFile {
    schema_version: u32,
    next_id: u64,
    runs: Vec<AiRunRecord>,
}

/// AI 运行记录存储（`<aux>/ai/runs.json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiRunStore {
    path: PathBuf,
}

impl AiRunStore {
    /// 指定文件路径。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 默认路径：`<aux>/ai/runs.json`。
    pub fn default_in(user_aux_dir: &Path) -> Self {
        Self::new(user_aux_dir.join("ai").join("runs.json"))
    }

    /// 文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self) -> RunFile {
        let Ok(bytes) = fs::read(&self.path) else {
            return RunFile::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    fn save(&self, file: &RunFile) -> Result<(), AiError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|error| AiError::Io {
            path: parent.to_string_lossy().into_owned(),
            message: error.to_string(),
        })?;
        let bytes = serde_json::to_vec_pretty(file)
            .map_err(|error| AiError::InvalidResponse(format!("runs.json serialize: {error}")))?;
        let temp = parent.join(".runs.json.tmp");
        fs::write(&temp, &bytes).map_err(|error| AiError::Io {
            path: temp.to_string_lossy().into_owned(),
            message: error.to_string(),
        })?;
        if self.path.exists() {
            fs::remove_file(&self.path).map_err(|error| AiError::Io {
                path: self.path.to_string_lossy().into_owned(),
                message: error.to_string(),
            })?;
        }
        fs::rename(&temp, &self.path).map_err(|error| AiError::Io {
            path: self.path.to_string_lossy().into_owned(),
            message: error.to_string(),
        })
    }

    /// 创建 started 记录（旧 `createStartedRun`）。
    pub fn start(
        &self,
        endpoint: &str,
        provider: &str,
        model: &str,
        request_hash: &str,
    ) -> Result<AiRunRecord, AiError> {
        let mut file = self.load();
        file.schema_version = 1;
        let next_id = file.next_id.max(1);
        file.next_id = next_id + 1;
        let now = now_ms();
        let record = AiRunRecord {
            id: next_id,
            endpoint: endpoint.to_string(),
            provider: provider.to_string(),
            model: model.to_string(),
            status: "started".to_string(),
            request_hash: request_hash.to_string(),
            created_at: now,
            updated_at: now,
            ..AiRunRecord::default()
        };
        file.runs.push(record.clone());
        if file.runs.len() > MAX_AI_RUNS {
            let excess = file.runs.len() - MAX_AI_RUNS;
            file.runs.drain(0..excess);
        }
        self.save(&file)?;
        Ok(record)
    }

    /// 标记成功（旧 `markSucceeded`；响应原文 + 用量）。
    pub fn finish_succeeded(
        &self,
        run_id: u64,
        response_text: &str,
        usage: &AiTokenUsage,
    ) -> Result<AiRunRecord, AiError> {
        self.update(run_id, |record| {
            record.status = "succeeded".to_string();
            record.response_text = response_text.to_string();
            record.usage = usage.clone();
        })
    }

    /// 标记失败（旧 `markFailed`）。
    pub fn finish_failed(
        &self,
        run_id: u64,
        error_code: &str,
        error_message: &str,
    ) -> Result<AiRunRecord, AiError> {
        self.update(run_id, |record| {
            record.status = "failed".to_string();
            record.error_code = error_code.to_string();
            record.error_message = error_message.to_string();
        })
    }

    /// 写入成本明细（旧 `updateCost`；失败不影响主流程）。
    pub fn update_cost(&self, run_id: u64, cost: &AiCostBreakdown) -> Result<AiRunRecord, AiError> {
        self.update(run_id, |record| {
            record.cost = Some(cost.clone());
        })
    }

    fn update(
        &self,
        run_id: u64,
        mutate: impl FnOnce(&mut AiRunRecord),
    ) -> Result<AiRunRecord, AiError> {
        let mut file = self.load();
        let record = file
            .runs
            .iter_mut()
            .find(|record| record.id == run_id)
            .ok_or_else(|| AiError::InvalidConfig(format!("AI run not found: {run_id}")))?;
        mutate(record);
        record.updated_at = now_ms();
        let record = record.clone();
        self.save(&file)?;
        Ok(record)
    }

    /// 查询列表（旧 `listRuns`：id 倒序 + 过滤 + 分页）。
    pub fn list(
        &self,
        endpoint: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> AiRunList {
        let endpoint = endpoint.map(str::trim).filter(|value| !value.is_empty());
        let status = status.map(str::trim).filter(|value| !value.is_empty());
        let mut runs: Vec<AiRunRecord> = self
            .load()
            .runs
            .into_iter()
            .filter(|record| endpoint.is_none_or(|value| record.endpoint == value))
            .filter(|record| status.is_none_or(|value| record.status == value))
            .collect();
        runs.sort_by_key(|run| std::cmp::Reverse(run.id));
        let total = runs.len();
        let limit = limit.clamp(1, 200);
        let runs: Vec<AiRunRecord> = runs.into_iter().skip(offset).take(limit).collect();
        AiRunList { total, runs }
    }

    /// 单条读取（旧 `getRun`）。
    pub fn get(&self, run_id: u64) -> Option<AiRunRecord> {
        self.load()
            .runs
            .into_iter()
            .find(|record| record.id == run_id)
    }
}

/// 请求体 sha256（旧 `sha256(requestRawJson)`）。
pub fn request_hash(request_json: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(request_json);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> (AiRunStore, PathBuf) {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("rp-biz-ai-runs-{tag}-{unique}"));
        (AiRunStore::default_in(&dir), dir)
    }

    #[test]
    fn run_lifecycle_and_listing() {
        let (store, dir) = temp_store("lifecycle");
        let run = store
            .start("postgame", "deepseek", "deepseek-v4-flash", "abc")
            .expect("start");
        assert_eq!(run.id, 1);
        assert_eq!(run.status, "started");
        let usage = AiTokenUsage {
            provider: "deepseek".to_string(),
            model: "deepseek-v4-flash".to_string(),
            prompt_tokens: 100,
            completion_tokens: 20,
            total_tokens: 120,
            prompt_cache_hit_tokens: 30,
            prompt_cache_miss_tokens: 70,
        };
        let run = store
            .finish_succeeded(run.id, "{}\n", &usage)
            .expect("finish");
        assert_eq!(run.status, "succeeded");
        assert_eq!(run.usage.total_tokens, 120);
        let second = store
            .start("pregame", "qwen", "qwen-max", "def")
            .expect("start 2");
        store
            .finish_failed(second.id, "AI_PROVIDER_TIMEOUT", "timeout")
            .expect("fail");
        let list = store.list(None, None, 20, 0);
        assert_eq!(list.total, 2);
        assert_eq!(list.runs[0].id, 2, "id 倒序");
        assert_eq!(list.runs[1].id, 1);
        assert_eq!(store.list(Some("pregame"), None, 20, 0).total, 1);
        assert_eq!(store.list(None, Some("failed"), 20, 0).total, 1);
        assert_eq!(store.list(None, None, 1, 1).runs[0].id, 1);
        assert!(store.get(2).is_some());
        assert!(store.get(99).is_none());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn request_hash_is_stable() {
        let a = request_hash(b"{\"a\":1}");
        let b = request_hash(b"{\"a\":1}");
        let c = request_hash(b"{\"a\":2}");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }
}
