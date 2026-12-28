//! AI 与报告（旧后端 `io.rankpeek.ai` / `io.rankpeek.cost` 的可离线移植）。
//!
//! 边界：
//! - 只做**数据与算法**：Provider 配置/OpenAI 兼容客户端/四类报告生成/成本/报告落盘；
//! - 不发真实网络请求（真实 Provider 由设置注入 baseUrl + Key，测试用本地 mock 服务）；
//! - 不接触 UI/窗口；界面接线在 rp-app（lead 合入）。
//!
//! 验收入口：
//! - `examples/ai_mock_server.rs`：OpenAI 兼容本地测试服务（可配延迟/失败/流式）；
//! - `docs/research/ai-provider.md`：旧入口、字段、接口与对拍记录。

use std::time::Duration;

use thiserror::Error;

use crate::http::HttpError;

pub mod client;
pub mod coach;
pub mod cost;
pub mod mock_server;
pub mod prompt;
pub mod provider;
pub mod runs;
pub mod service;

pub use client::{AiChatMessage, AiChatResult, AiTokenUsage, ChatOptions, OpenAiCompatibleClient};
pub use coach::{
    build_coach_summary_input_hash, build_coach_summary_request, CoachAccountInput,
    CoachMatchInput, CoachSummaryBuildOptions, CoachSummaryDataQuality, CoachSummaryInput,
    CoachSummaryRequestBuild, COACH_SUMMARY_PROMPT_VERSION, COACH_SUMMARY_REQUIRED_MATCHES,
    COACH_SUMMARY_SCHEMA_VERSION,
};
pub use cost::{format_cny, load_ai_cost_summary, AiCostBreakdown, AiCostStore, AiCostSummary};
pub use provider::{
    default_provider_profiles, list_models, test_provider, AiProviderKey, AiProviderModelsResponse,
    AiProviderPricing, AiProviderProfile, AiProviderSettings, AiProviderStore,
    AiProviderTestResponse, ListAiProviderModelsRequest, RunnableProvider,
    SaveAiProviderKeyRequest, SaveAiProviderSettingsRequest, TestAiProviderRequest,
    AI_PROVIDER_NOT_CONFIGURED_CODE, CONFIGURATION_REQUIRED_MESSAGE, DEFAULT_BASE_URL,
    DEFAULT_MODEL, DEFAULT_PROVIDER_ID,
};
pub use runs::{AiRunList, AiRunRecord, AiRunStore};
pub use service::{
    AiAnalysisService, AiReportOutcome, AiServiceConfig, CoachSummaryAnalysisRequest,
    PostgameAnalysisRequest, PregameAnalysisRequest,
};

/// AI 链路统一错误。
#[derive(Debug, Error)]
pub enum AiError {
    /// 未配置服务商/Key（旧版 `AI_PROVIDER_NOT_CONFIGURED`）。
    #[error("{CONFIGURATION_REQUIRED_MESSAGE}")]
    NotConfigured,
    /// 配置非法（启用时缺 baseUrl/model、Key id 不匹配等）。
    #[error("AI configuration error: {0}")]
    InvalidConfig(String),
    /// 请求超时。
    #[error("AI request timed out after {0:?}")]
    Timeout(Duration),
    /// 连接失败。
    #[error("AI request connection failed: {0}")]
    Connect(String),
    /// TLS 错误。
    #[error("AI request TLS error: {0}")]
    Tls(String),
    /// 非 2xx 响应。
    #[error("AI provider request failed: HTTP {status}")]
    Http {
        /// 状态码。
        status: u16,
        /// 请求 URL。
        url: String,
    },
    /// 响应体超限。
    #[error("AI response body too large (limit {limit} bytes)")]
    BodyTooLarge {
        /// 上限。
        limit: usize,
    },
    /// 响应不是预期 JSON/SSE。
    #[error("AI response is invalid: {0}")]
    InvalidResponse(String),
    /// 本地文件 IO。
    #[error("AI storage io error at {path}: {message}")]
    Io {
        /// 路径。
        path: String,
        /// 错误描述。
        message: String,
    },
}

impl AiError {
    /// 机器可读 code（UI 据此本地化；旧前端只看 `AI_PROVIDER_NOT_CONFIGURED`）。
    pub fn code(&self) -> &'static str {
        match self {
            AiError::NotConfigured => AI_PROVIDER_NOT_CONFIGURED_CODE,
            AiError::InvalidConfig(_) => "AI_PROVIDER_INVALID_CONFIG",
            AiError::Timeout(_) => "AI_PROVIDER_TIMEOUT",
            AiError::Connect(_) | AiError::Tls(_) => "AI_PROVIDER_UNAVAILABLE",
            AiError::Http { .. } => "AI_PROVIDER_HTTP_ERROR",
            AiError::BodyTooLarge { .. } => "AI_PROVIDER_BODY_TOO_LARGE",
            AiError::InvalidResponse(_) => "AI_PROVIDER_INVALID_RESPONSE",
            AiError::Io { .. } => "AI_STORAGE_ERROR",
        }
    }
}

impl From<HttpError> for AiError {
    fn from(error: HttpError) -> Self {
        match error {
            HttpError::Timeout(timeout) => AiError::Timeout(timeout),
            HttpError::Connect(message) => AiError::Connect(message),
            HttpError::Tls(message) => AiError::Tls(message),
            HttpError::InvalidUrl(url) => AiError::InvalidConfig(format!("invalid URL: {url}")),
            HttpError::Status { status, url } => AiError::Http { status, url },
            HttpError::BodyTooLarge { limit } => AiError::BodyTooLarge { limit },
            HttpError::Other(message) => AiError::Connect(message),
        }
    }
}
