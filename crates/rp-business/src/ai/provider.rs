//! AI 服务商配置（旧 `AiProviderSettingsService` / `AiProviderController` 移植）。
//!
//! 旧版语义（逐项对照旧后端 `io.rankpeek.ai`）：
//! - 6 个预置 profile：deepseek / qwen / mimo / minimax / glm / custom-openai-compatible；
//! - `settings` 一条默认配置（enabled/providerId/baseUrl/model/apiKey/WebSearch/深度思考/自定义价格），
//!   公开视图只返回 `apiKeySaved` + `apiKeyMasked`，**永不回显明文 Key**；
//! - `keys` 多把 Key（按 provider+baseUrl 归类），可保存/删除/选用；
//! - 掩码规则：长度 ≤8 → `****`；否则前 3 + `****` + 后 4；
//! - 启用时 baseUrl/model 必填；URL 去掉结尾 `/`；默认值 deepseek + `https://api.deepseek.com` + `deepseek-v4-flash`；
//! - 未配置时抛「Please configure AI provider and API key first.」（前端映射为中文提示）。
//!
//! 存储：`<dataRoot>/user-store/rp-business/ai/provider.json`（本 crate 用户态目录，原子写）。
//! Windows 用当前登录用户的 DPAPI 保护整个配置。成功校验后才原子替换旧文件。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::time::now_ms;

use super::AiError;

/// 默认服务商 id。
pub const DEFAULT_PROVIDER_ID: &str = "deepseek";
/// 默认 base URL。
pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
/// 默认模型（旧版 DEFAULT_MODEL）。
pub const DEFAULT_MODEL: &str = "deepseek-v4-flash";
/// 未配置时的用户提示（旧版同文案，前端按 code 本地化）。
pub const CONFIGURATION_REQUIRED_MESSAGE: &str = "Please configure AI provider and API key first.";
/// 未配置错误 code（旧前端 `AI_PROVIDER_NOT_CONFIGURED`）。
pub const AI_PROVIDER_NOT_CONFIGURED_CODE: &str = "AI_PROVIDER_NOT_CONFIGURED";

static KEY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 服务商 profile（旧 `AiProviderProfile`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderProfile {
    /// 服务商 id。
    pub id: String,
    /// 展示名。
    pub label: String,
    /// 协议方言（当前全部 openai-compatible）。
    pub dialect: String,
    /// 默认 base URL。
    pub default_base_url: String,
    /// 预置模型列表（旧版为空，靠 /models 刷新）。
    pub models: Vec<String>,
    /// 申请 Key 的页面。
    pub api_key_url: Option<String>,
    /// 支持联网搜索。
    pub supports_web_search: bool,
    /// 支持深度思考。
    pub supports_deep_thinking: bool,
}

fn profile(
    id: &str,
    label: &str,
    default_base_url: &str,
    api_key_url: Option<&str>,
    supports_web_search: bool,
    supports_deep_thinking: bool,
) -> AiProviderProfile {
    AiProviderProfile {
        id: id.to_string(),
        label: label.to_string(),
        dialect: "openai-compatible".to_string(),
        default_base_url: default_base_url.to_string(),
        models: Vec::new(),
        api_key_url: api_key_url.map(str::to_string),
        supports_web_search,
        supports_deep_thinking,
    }
}

/// 旧版 6 个预置服务商（顺序与旧版 `defaultProviderProfiles()` 一致）。
pub fn default_provider_profiles() -> Vec<AiProviderProfile> {
    vec![
        profile(
            "deepseek",
            "DeepSeek",
            DEFAULT_BASE_URL,
            Some("https://platform.deepseek.com/api_keys"),
            false,
            true,
        ),
        profile(
            "qwen",
            "Qwen / 通义千问",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            Some("https://bailian.console.aliyun.com/?apiKey=1#/api-key"),
            true,
            true,
        ),
        profile(
            "mimo",
            "MiMo / 小米",
            "https://api.xiaomimimo.com/v1",
            Some("https://platform.xiaomimimo.com/#/console/api-keys"),
            false,
            true,
        ),
        profile(
            "minimax",
            "MiniMax",
            "https://api.minimaxi.com/v1",
            Some("https://platform.minimaxi.com/user-center/basic-information/interface-key"),
            false,
            true,
        ),
        profile(
            "glm",
            "GLM / 智谱",
            "https://open.bigmodel.cn/api/paas/v4",
            Some("https://bigmodel.cn/usercenter/proj-mgmt/apikeys"),
            true,
            true,
        ),
        profile(
            "custom-openai-compatible",
            "自定义厂商（OpenAI Key 兼容）",
            "",
            None,
            true,
            true,
        ),
    ]
}

/// 查找 profile（未知 id 返回 None）。
pub fn find_provider_profile(provider_id: &str) -> Option<AiProviderProfile> {
    let normalized = provider_id.trim().to_ascii_lowercase();
    default_provider_profiles()
        .into_iter()
        .find(|profile| profile.id == normalized)
}

/// 默认 base URL（未知 id 返回空串，旧版同行为）。
pub fn default_base_url_for_provider(provider_id: &str) -> String {
    find_provider_profile(provider_id)
        .map(|profile| profile.default_base_url)
        .unwrap_or_default()
}

/// 价格（CNY / 百万 tokens；旧 `AiProviderPricing` 的可空数值字段）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiProviderPricing {
    /// 币种（默认 CNY）。
    pub currency: String,
    /// 输入（缓存命中）价格。
    pub input_cache_hit_cny_per_million_tokens: Option<f64>,
    /// 输入（缓存未命中）价格。
    pub input_cache_miss_cny_per_million_tokens: Option<f64>,
    /// 输出价格。
    pub output_cny_per_million_tokens: Option<f64>,
}

impl AiProviderPricing {
    /// 归一化：负值丢弃、币种默认 CNY；三项全空返回 None（旧版 normalizePricing）。
    pub fn normalize(self) -> Option<Self> {
        let positive =
            |value: Option<f64>| value.filter(|value| value.is_finite() && *value >= 0.0);
        let input_cache_hit = positive(self.input_cache_hit_cny_per_million_tokens);
        let input_cache_miss = positive(self.input_cache_miss_cny_per_million_tokens);
        let output = positive(self.output_cny_per_million_tokens);
        if input_cache_hit.is_none() && input_cache_miss.is_none() && output.is_none() {
            return None;
        }
        let currency = self.currency.trim();
        Some(Self {
            currency: if currency.is_empty() {
                "CNY".to_string()
            } else {
                currency.to_string()
            },
            input_cache_hit_cny_per_million_tokens: input_cache_hit,
            input_cache_miss_cny_per_million_tokens: input_cache_miss,
            output_cny_per_million_tokens: output,
        })
    }
}

/// 公开设置视图（旧 `AiProviderSettings`；不包含明文 Key）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderSettings {
    /// 是否启用。
    pub enabled: bool,
    /// 服务商 id。
    pub provider_id: String,
    /// base URL。
    pub base_url: String,
    /// 模型。
    pub model: String,
    /// 选中的 Key id。
    pub api_key_id: Option<String>,
    /// 是否已保存 Key。
    pub api_key_saved: bool,
    /// 掩码后的 Key。
    pub api_key_masked: Option<String>,
    /// 联网搜索。
    pub web_search_enabled: bool,
    /// 深度思考。
    pub deep_thinking_enabled: bool,
    /// 自定义价格。
    pub pricing: Option<AiProviderPricing>,
}

impl AiProviderSettings {
    /// 旧版默认设置（未配置）。
    pub fn default_settings() -> Self {
        Self {
            enabled: false,
            provider_id: DEFAULT_PROVIDER_ID.to_string(),
            base_url: DEFAULT_BASE_URL.to_string(),
            model: DEFAULT_MODEL.to_string(),
            api_key_id: None,
            api_key_saved: false,
            api_key_masked: None,
            web_search_enabled: false,
            deep_thinking_enabled: false,
            pricing: None,
        }
    }
}

/// 公开 Key 视图（旧 `AiProviderKey`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderKey {
    /// Key id。
    pub id: String,
    /// 服务商 id。
    pub provider_id: String,
    /// base URL。
    pub base_url: String,
    /// 展示名。
    pub name: String,
    /// 掩码 Key。
    pub api_key_masked: String,
    /// 创建时间（Unix 毫秒）。
    pub created_at: i64,
    /// 更新时间（Unix 毫秒）。
    pub updated_at: i64,
}

/// 保存设置请求（旧 `AiProviderSettingsSaveRequest`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveAiProviderSettingsRequest {
    /// 是否启用。
    pub enabled: bool,
    /// 服务商 id。
    pub provider_id: String,
    /// base URL。
    pub base_url: String,
    /// 模型。
    pub model: String,
    /// 新 Key（明文，只进不出）。
    pub api_key: Option<String>,
    /// 选用已存 Key。
    pub api_key_id: Option<String>,
    /// 是否保留已存 Key（旧版 `saveApiKey`）。
    pub save_api_key: bool,
    /// 联网搜索。
    pub web_search_enabled: bool,
    /// 深度思考。
    pub deep_thinking_enabled: bool,
    /// 自定义价格。
    pub pricing: Option<AiProviderPricing>,
}

/// 保存 Key 请求（旧 `AiProviderKeySaveRequest`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveAiProviderKeyRequest {
    /// 服务商 id。
    pub provider_id: String,
    /// base URL。
    pub base_url: String,
    /// 展示名。
    pub name: String,
    /// 明文 Key。
    pub api_key: String,
}

/// 测试连接请求（旧 `AiProviderTestRequest`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TestAiProviderRequest {
    /// 服务商 id。
    pub provider_id: String,
    /// base URL。
    pub base_url: String,
    /// 模型。
    pub model: String,
    /// 临时 Key（优先）。
    pub api_key: Option<String>,
    /// 已存 Key id。
    pub api_key_id: Option<String>,
}

/// 测试连接结果（旧 `AiProviderTestResponse`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderTestResponse {
    /// 是否配置完整。
    pub configured: bool,
    /// 服务商。
    pub provider_id: String,
    /// 模型。
    pub model: String,
    /// 用户提示。
    pub message: String,
}

/// 刷新模型请求（旧 `AiProviderModelsRequest`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListAiProviderModelsRequest {
    /// 服务商 id。
    pub provider_id: String,
    /// base URL。
    pub base_url: String,
    /// 临时 Key（优先）。
    pub api_key: Option<String>,
    /// 已存 Key id。
    pub api_key_id: Option<String>,
}

/// 刷新模型结果（旧 `AiProviderModelsResponse`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderModelsResponse {
    /// 模型 id 列表。
    pub models: Vec<String>,
}

/// 运行所需的有效配置（已解出明文 Key；只在内存里用，不序列化）。
#[derive(Debug, Clone)]
pub struct RunnableProvider {
    /// 服务商 id。
    pub provider_id: String,
    /// base URL。
    pub base_url: String,
    /// 模型。
    pub model: String,
    /// 明文 Key。
    pub api_key: String,
    /// 联网搜索。
    pub web_search_enabled: bool,
    /// 深度思考。
    pub deep_thinking_enabled: bool,
    /// 自定义价格。
    pub pricing: Option<AiProviderPricing>,
}

/// 内存中的 settings（不直接交给 UI）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StoredSettings {
    enabled: bool,
    provider_id: String,
    base_url: String,
    model: String,
    api_key: String,
    api_key_masked: Option<String>,
    selected_api_key_id: Option<String>,
    web_search_enabled: bool,
    deep_thinking_enabled: bool,
    pricing: Option<AiProviderPricing>,
    updated_at: i64,
}

/// 内存中的 Key（不直接交给 UI）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StoredKey {
    id: String,
    provider_id: String,
    base_url: String,
    name: String,
    api_key: String,
    api_key_masked: String,
    created_at: i64,
    updated_at: i64,
}

/// provider.json 文件结构。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ProviderFile {
    schema_version: u32,
    settings: Option<StoredSettings>,
    keys: Vec<StoredKey>,
}

/// AI 服务商配置存储（settings + 多把 Key）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiProviderStore {
    path: PathBuf,
}

#[cfg(windows)]
fn protect(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>, AiError> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let fail =
        || AiError::InvalidConfig("当前 Windows 用户无法读写此 AI 密钥，已保留原配置".into());
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| fail())?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: input is borrowed for the duration of this call. User-scoped DPAPI
    // allocates the output with LocalAlloc. Never use the local-machine scope.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pbData.is_null() {
            return Err(fail());
        }
        let raw = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = raw.to_vec();
        raw.fill(0);
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

impl AiProviderStore {
    pub fn migrate_from(&self, legacy: &Self) -> Result<(), AiError> {
        if self.path == legacy.path || self.path.exists() || !legacy.path.is_file() {
            return Ok(());
        }
        let stored = legacy.try_read()?;
        self.save_file(&stored)?;
        if self.try_read()? != stored {
            return Err(AiError::InvalidConfig("AI 配置迁移校验失败".into()));
        }
        Ok(())
    }
    fn try_read(&self) -> Result<ProviderFile, AiError> {
        let bytes = match fs::read(&self.path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ProviderFile::default()),
            Err(e) => return Err(AiError::io(&self.path, e)),
        };
        let invalid = || AiError::InvalidConfig("AI 配置无法读取，已保留原文件".into());
        let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let encrypted = json.get("dpapi").is_some();
        let mut file: ProviderFile = if encrypted {
            #[cfg(windows)]
            {
                use base64::{engine::general_purpose::STANDARD, Engine};
                let blob = STANDARD
                    .decode(json["dpapi"].as_str().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
                serde_json::from_slice(&protect(&blob, false)?).map_err(|_| invalid())?
            }
            #[cfg(not(windows))]
            {
                return Err(invalid());
            }
        } else {
            if !json.is_object()
                || json
                    .get("schemaVersion")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1)
                    > 1
                || (json.get("settings").is_none() && json.get("keys").is_none())
            {
                return Err(invalid());
            }
            serde_json::from_value(json).map_err(|_| invalid())?
        };
        if file.schema_version == 0 {
            file.schema_version = 1
        }
        #[cfg(windows)]
        if !encrypted {
            self.save_file(&file)?;
        }
        Ok(file)
    }
    fn load_file(&self) -> ProviderFile {
        self.try_read().unwrap_or_default()
    }
    fn save_file(&self, file: &ProviderFile) -> Result<(), AiError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|e| AiError::io(parent, e))?;
        let bytes = serde_json::to_vec(file)
            .map_err(|_| AiError::InvalidResponse("AI 配置序列化失败".into()))?;
        #[cfg(windows)]
        let bytes = {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let sealed = protect(&bytes, true)?;
            if protect(&sealed, false)? != bytes {
                return Err(AiError::InvalidConfig("密钥保护校验失败".into()));
            }
            serde_json::json!({"schemaVersion":2,"dpapi":STANDARD.encode(sealed)})
                .to_string()
                .into_bytes()
        };
        use std::io::Write;
        let mut temp =
            tempfile::NamedTempFile::new_in(parent).map_err(|e| AiError::io(parent, e))?;
        temp.write_all(&bytes)
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|e| AiError::io(parent, e))?;
        temp.persist(&self.path)
            .map_err(|e| AiError::io(&self.path, e.error))?;
        Ok(())
    }
}

impl AiProviderStore {
    /// 指定 provider.json 路径。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 默认路径：`<user_aux_dir>/ai/provider.json`。
    pub fn default_in(user_aux_dir: &Path) -> Self {
        Self::new(user_aux_dir.join("ai").join("provider.json"))
    }

    /// 文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 公开设置（未配置返回默认）。
    pub fn get_settings(&self) -> AiProviderSettings {
        self.load_file()
            .settings
            .map(|stored| self.to_public_settings(&stored))
            .unwrap_or_else(AiProviderSettings::default_settings)
    }

    /// 保存设置（旧版同语义：新 Key > 指定 Key id > 保留已存 Key）。
    pub fn save_settings(
        &self,
        request: &SaveAiProviderSettingsRequest,
    ) -> Result<AiProviderSettings, AiError> {
        let mut file = self.try_read()?;
        let existing = file.settings.clone();
        let provider_id = normalize_provider_id(&request.provider_id);
        let base_url = normalize_base_url(&request.base_url, &provider_id, request.enabled)?;
        let model = normalize_model(&request.model, request.enabled)?;
        let (api_key, api_key_masked, selected_api_key_id) =
            self.resolve_api_key_storage(request, existing.as_ref(), &provider_id, &base_url)?;
        let stored = StoredSettings {
            enabled: request.enabled,
            provider_id,
            base_url,
            model,
            api_key,
            api_key_masked,
            selected_api_key_id,
            web_search_enabled: request.web_search_enabled,
            deep_thinking_enabled: request.deep_thinking_enabled,
            pricing: request
                .pricing
                .clone()
                .and_then(AiProviderPricing::normalize),
            updated_at: now_ms(),
        };
        let public = self.to_public_settings(&stored);
        file.schema_version = 1;
        file.settings = Some(stored);
        self.save_file(&file)?;
        Ok(public)
    }

    /// 列出某个 provider+baseUrl 下的公开 Key。
    pub fn list_keys(&self, provider_id: &str, base_url: &str) -> Vec<AiProviderKey> {
        let provider_id = normalize_provider_id(provider_id);
        let base_url = normalize_base_url_for_test(base_url, &provider_id);
        self.load_file()
            .keys
            .into_iter()
            .filter(|key| key.provider_id == provider_id && key.base_url == base_url)
            .map(|key| AiProviderKey {
                id: key.id,
                provider_id: key.provider_id,
                base_url: key.base_url,
                name: key.name,
                api_key_masked: key.api_key_masked,
                created_at: key.created_at,
                updated_at: key.updated_at,
            })
            .collect()
    }

    /// 保存一把 Key（同 provider+baseUrl+完整 Key 已存在时更新，不重复）。
    pub fn save_key(&self, request: &SaveAiProviderKeyRequest) -> Result<AiProviderKey, AiError> {
        let provider_id = normalize_provider_id(&request.provider_id);
        let base_url = normalize_base_url_for_test(&request.base_url, &provider_id);
        let raw_key = request.api_key.trim();
        if raw_key.is_empty() {
            return Err(AiError::InvalidConfig("apiKey is required".to_string()));
        }
        let mut file = self.try_read()?;
        let now = now_ms();
        let masked = mask_api_key(raw_key);
        let mut name = request.name.trim().to_string();
        if name.is_empty() {
            name = format!("{}-{masked}", provider_label_for(&provider_id));
        }
        let existing = file.keys.iter_mut().find(|key| {
            key.provider_id == provider_id && key.base_url == base_url && key.api_key == raw_key
        });
        let stored = if let Some(key) = existing {
            key.name = name;
            key.api_key_masked = masked;
            key.updated_at = now;
            key.clone()
        } else {
            let key = StoredKey {
                id: create_key_id(&provider_id, &base_url, now),
                provider_id: provider_id.clone(),
                base_url: base_url.clone(),
                name,
                api_key: raw_key.to_string(),
                api_key_masked: masked,
                created_at: now,
                updated_at: now,
            };
            file.keys.push(key.clone());
            key
        };
        file.schema_version = 1;
        self.save_file(&file)?;
        Ok(AiProviderKey {
            id: stored.id,
            provider_id: stored.provider_id,
            base_url: stored.base_url,
            name: stored.name,
            api_key_masked: stored.api_key_masked,
            created_at: stored.created_at,
            updated_at: stored.updated_at,
        })
    }

    /// 删除 Key；若默认设置正引用它，一并清空（旧版 clearDefaultApiKeyIfSelected）。
    pub fn delete_key(&self, key_id: &str) -> Result<(), AiError> {
        let key_id = key_id.trim();
        if key_id.is_empty() {
            return Err(AiError::InvalidConfig("apiKeyId is required".to_string()));
        }
        let mut file = self.try_read()?;
        file.keys.retain(|key| key.id != key_id);
        if let Some(settings) = file.settings.as_mut() {
            if settings.selected_api_key_id.as_deref() == Some(key_id) {
                settings.selected_api_key_id = None;
                settings.api_key.clear();
                settings.api_key_masked = None;
                settings.updated_at = now_ms();
            }
        }
        self.save_file(&file)
    }

    /// 解析可运行配置（旧 `requireRunnableSettings`）。
    pub fn resolve_runnable(&self) -> Result<RunnableProvider, AiError> {
        let stored = self.try_read()?.settings.unwrap_or_default();
        if !stored.enabled
            || stored.provider_id.trim().is_empty()
            || stored.base_url.trim().is_empty()
            || stored.model.trim().is_empty()
            || stored.api_key.trim().is_empty()
        {
            return Err(AiError::NotConfigured);
        }
        Ok(RunnableProvider {
            provider_id: stored.provider_id,
            base_url: stored.base_url,
            model: stored.model,
            api_key: stored.api_key,
            web_search_enabled: stored.web_search_enabled,
            deep_thinking_enabled: stored.deep_thinking_enabled,
            pricing: stored.pricing,
        })
    }

    /// 解析测试连接配置：请求里给了 Key/KeyId 就用，否则回退默认设置。
    pub fn resolve_test_config(
        &self,
        request: &TestAiProviderRequest,
    ) -> (
        String,
        String,
        String,
        String,
        bool,
        Option<AiProviderPricing>,
    ) {
        let file = self.load_file();
        let existing = file.settings.unwrap_or_default();
        let provider_id = normalize_provider_id(&first_non_blank(&[
            request.provider_id.as_str(),
            existing.provider_id.as_str(),
            DEFAULT_PROVIDER_ID,
        ]));
        let base_url = normalize_base_url_for_test(
            &first_non_blank(&[
                request.base_url.as_str(),
                existing.base_url.as_str(),
                default_base_url_for_provider(&provider_id).as_str(),
            ]),
            &provider_id,
        );
        let model = blank_to_default(
            &first_non_blank(&[
                request.model.as_str(),
                existing.model.as_str(),
                DEFAULT_MODEL,
            ]),
            DEFAULT_MODEL,
        );
        let mut api_key = request
            .api_key
            .clone()
            .unwrap_or_default()
            .trim()
            .to_string();
        if api_key.is_empty() {
            if let Some(key_id) = request
                .api_key_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
            {
                if let Some(key) = file.keys.iter().find(|key| key.id == key_id) {
                    api_key = key.api_key.clone();
                }
            }
        }
        if api_key.is_empty() {
            api_key = existing.api_key;
        }
        let configured = !base_url.is_empty() && !model.is_empty() && !api_key.is_empty();
        (
            provider_id,
            base_url,
            model,
            api_key,
            configured,
            existing.pricing,
        )
    }

    /// 解析模型列表配置（Key 解析规则同测试连接）。
    pub fn resolve_model_config(
        &self,
        request: &ListAiProviderModelsRequest,
    ) -> (String, String, String, bool) {
        let test_request = TestAiProviderRequest {
            provider_id: request.provider_id.clone(),
            base_url: request.base_url.clone(),
            model: String::new(),
            api_key: request.api_key.clone(),
            api_key_id: request.api_key_id.clone(),
        };
        let (provider_id, base_url, _model, api_key, _configured, _pricing) =
            self.resolve_test_config(&test_request);
        let configured = !base_url.is_empty() && !api_key.is_empty();
        (provider_id, base_url, api_key, configured)
    }

    fn resolve_api_key_storage(
        &self,
        request: &SaveAiProviderSettingsRequest,
        existing: Option<&StoredSettings>,
        provider_id: &str,
        base_url: &str,
    ) -> Result<(String, Option<String>, Option<String>), AiError> {
        let request_key = request.api_key.clone().unwrap_or_default();
        let request_key = request_key.trim();
        if !request_key.is_empty() {
            return Ok((
                request_key.to_string(),
                Some(mask_api_key(request_key)),
                None,
            ));
        }
        if let Some(key_id) = request
            .api_key_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let key = self
                .try_read()?
                .keys
                .into_iter()
                .find(|key| key.id == key_id)
                .ok_or_else(|| AiError::InvalidConfig("apiKeyId is not found".to_string()))?;
            if key.provider_id != provider_id || key.base_url != base_url {
                return Err(AiError::InvalidConfig(
                    "apiKeyId does not match provider and baseUrl".to_string(),
                ));
            }
            return Ok((key.api_key, Some(key.api_key_masked), Some(key.id)));
        }
        if let Some(existing) = existing {
            if !existing.api_key.trim().is_empty() {
                return Ok((
                    existing.api_key.clone(),
                    existing.api_key_masked.clone(),
                    existing.selected_api_key_id.clone(),
                ));
            }
        }
        Ok((String::new(), None, None))
    }

    fn to_public_settings(&self, stored: &StoredSettings) -> AiProviderSettings {
        let provider_id = blank_to_default(&stored.provider_id, DEFAULT_PROVIDER_ID);
        AiProviderSettings {
            enabled: stored.enabled,
            base_url: blank_to_default(
                &stored.base_url,
                &default_base_url_for_provider(&provider_id),
            ),
            model: blank_to_default(&stored.model, DEFAULT_MODEL),
            provider_id,
            api_key_id: stored.selected_api_key_id.clone(),
            api_key_saved: !stored.api_key.trim().is_empty(),
            api_key_masked: if stored.api_key.trim().is_empty() {
                None
            } else {
                stored
                    .api_key_masked
                    .clone()
                    .or_else(|| Some(mask_api_key(&stored.api_key)))
            },
            web_search_enabled: stored.web_search_enabled,
            deep_thinking_enabled: stored.deep_thinking_enabled,
            pricing: stored.pricing.clone(),
        }
    }
}

/// Key 掩码（旧版 maskApiKey 同规则）。
pub fn mask_api_key(api_key: &str) -> String {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "****".to_string();
    }
    let prefix: String = chars.iter().take(3).collect();
    let suffix: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{prefix}****{suffix}")
}

fn normalize_provider_id(provider_id: &str) -> String {
    let trimmed = provider_id.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        DEFAULT_PROVIDER_ID.to_string()
    } else {
        trimmed
    }
}

fn normalize_base_url(base_url: &str, provider_id: &str, enabled: bool) -> Result<String, AiError> {
    let mut normalized = blank_to_default(base_url, &default_base_url_for_provider(provider_id));
    while normalized.ends_with('/') {
        normalized.pop();
    }
    if enabled && normalized.trim().is_empty() {
        return Err(AiError::InvalidConfig(
            "baseUrl is required when AI is enabled".to_string(),
        ));
    }
    Ok(normalized)
}

fn normalize_base_url_for_test(base_url: &str, provider_id: &str) -> String {
    let mut normalized = blank_to_default(base_url, &default_base_url_for_provider(provider_id));
    while normalized.ends_with('/') {
        normalized.pop();
    }
    normalized
}

fn normalize_model(model: &str, enabled: bool) -> Result<String, AiError> {
    let trimmed = model.trim();
    if enabled && trimmed.is_empty() {
        return Err(AiError::InvalidConfig(
            "model is required when AI is enabled".to_string(),
        ));
    }
    Ok(blank_to_default(trimmed, DEFAULT_MODEL))
}

fn blank_to_default(value: &str, default_value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        default_value.to_string()
    } else {
        trimmed.to_string()
    }
}

fn first_non_blank(values: &[&str]) -> String {
    values
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_string()
}

fn provider_label_for(provider_id: &str) -> String {
    find_provider_profile(provider_id)
        .map(|profile| profile.label)
        .unwrap_or_else(|| provider_id.to_string())
}

fn create_key_id(provider_id: &str, base_url: &str, now: i64) -> String {
    let sequence = KEY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    hasher.update(provider_id.as_bytes());
    hasher.update(b"|");
    hasher.update(base_url.as_bytes());
    hasher.update(b"|");
    hasher.update(now.to_le_bytes());
    hasher.update(sequence.to_le_bytes());
    let digest = hasher.finalize();
    let suffix: String = digest
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("key-{now:x}-{suffix}")
}

impl AiError {
    pub(crate) fn io(path: &Path, error: io::Error) -> Self {
        AiError::Io {
            path: path.to_string_lossy().into_owned(),
            message: error.to_string(),
        }
    }
}

/// 测试连接（旧 `AiProviderSettingsService.testProvider`）：发一次 JSON 聊天请求。
pub fn test_provider<T: crate::http::HttpTransport>(
    transport: T,
    store: &AiProviderStore,
    request: &TestAiProviderRequest,
) -> AiProviderTestResponse {
    let (provider_id, base_url, model, api_key, configured, _pricing) =
        store.resolve_test_config(request);
    if !configured {
        return AiProviderTestResponse {
            configured: false,
            provider_id,
            model,
            message: CONFIGURATION_REQUIRED_MESSAGE.to_string(),
        };
    }
    let client = super::OpenAiCompatibleClient::new(transport);
    let options = super::ChatOptions::new(&provider_id, &base_url, &model, &api_key)
        .with_timeout(std::time::Duration::from_secs(15))
        .with_json_object(true);
    let messages = [
        super::AiChatMessage::system(
            "You are RankPeek's AI provider connection tester. Reply only with a JSON object.",
        ),
        super::AiChatMessage::user("Return {\"ok\":true}."),
    ];
    match client.stream_chat(&options, &messages, |_| {}, |_| {}) {
        Ok(_) => AiProviderTestResponse {
            configured: true,
            provider_id,
            model,
            message: "AI provider connection succeeded.".to_string(),
        },
        Err(error) => AiProviderTestResponse {
            configured: false,
            provider_id,
            model,
            message: error.to_string(),
        },
    }
}

/// 拉取模型列表（旧 `AiProviderSettingsService.listModels`）。
pub fn list_models<T: crate::http::HttpTransport>(
    transport: T,
    store: &AiProviderStore,
    request: &ListAiProviderModelsRequest,
) -> Result<AiProviderModelsResponse, AiError> {
    let (provider_id, base_url, api_key, configured) = store.resolve_model_config(request);
    if !configured {
        return Err(AiError::InvalidConfig(
            CONFIGURATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let client = super::OpenAiCompatibleClient::new(transport);
    let options = super::ChatOptions::new(&provider_id, &base_url, "models", &api_key)
        .with_timeout(std::time::Duration::from_secs(15));
    let models = client.list_models(&options)?;
    Ok(AiProviderModelsResponse { models })
}
#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> (AiProviderStore, std::path::PathBuf) {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("rp-biz-ai-provider-{tag}-{unique}"));
        let store = AiProviderStore::default_in(&dir);
        (store, dir)
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_migrates_plaintext_and_preserves_unreadable_files() {
        let dir = tempfile::tempdir().unwrap();
        let old = AiProviderStore::new(dir.path().join("old.json"));
        let current = AiProviderStore::default_in(dir.path());
        let key = "sk-synthetic-provider-for-test";
        let raw = serde_json::json!({"schemaVersion":1,"keys":[{"apiKey":key}],"settings":{"apiKey":key}});
        fs::write(old.path(), raw.to_string()).unwrap();
        current.migrate_from(&old).unwrap();
        for store in [old, current] {
            let file = store.try_read().unwrap();
            assert_eq!(file.keys[0].api_key, key);
            assert_eq!(file.settings.unwrap().api_key, key);
            assert!(!fs::read_to_string(store.path()).unwrap().contains(key));
            let invalid = br#"{"schemaVersion":2,"dpapi":"broken"}"#;
            fs::write(store.path(), invalid).unwrap();
            assert!(store.delete_key("1").is_err());
            assert_eq!(fs::read(store.path()).unwrap(), invalid);
        }
    }
    #[test]
    fn profiles_match_old_list() {
        let profiles = default_provider_profiles();
        assert_eq!(profiles.len(), 6);
        let ids: Vec<&str> = profiles.iter().map(|profile| profile.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "deepseek",
                "qwen",
                "mimo",
                "minimax",
                "glm",
                "custom-openai-compatible"
            ]
        );
        assert_eq!(profiles[0].default_base_url, DEFAULT_BASE_URL);
        assert_eq!(
            default_base_url_for_provider("qwen"),
            "https://dashscope.aliyuncs.com/compatible-mode/v1"
        );
        assert_eq!(
            find_provider_profile("DEEPSEEK").expect("deepseek").label,
            "DeepSeek"
        );
    }

    #[test]
    fn masks_keys_without_echoing_plaintext() {
        assert_eq!(mask_api_key("sk-1234567890abcdef"), "sk-****cdef");
        assert_eq!(mask_api_key("short"), "****");
        assert_eq!(mask_api_key("12345678"), "****");
        assert_eq!(mask_api_key(""), "");
    }

    #[test]
    fn default_settings_match_old() {
        let (store, dir) = temp_store("default");
        let settings = store.get_settings();
        assert!(!settings.enabled);
        assert_eq!(settings.provider_id, DEFAULT_PROVIDER_ID);
        assert_eq!(settings.base_url, DEFAULT_BASE_URL);
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert!(!settings.api_key_saved);
        assert!(settings.api_key_masked.is_none());
        assert!(store.resolve_runnable().is_err());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_settings_masks_and_persists_key() {
        let (store, dir) = temp_store("save");
        let request = SaveAiProviderSettingsRequest {
            enabled: true,
            provider_id: "deepseek".to_string(),
            base_url: "https://api.deepseek.com/".to_string(),
            model: "deepseek-v4-flash".to_string(),
            api_key: Some("sk-test-abcdefgh".to_string()),
            web_search_enabled: false,
            deep_thinking_enabled: true,
            ..SaveAiProviderSettingsRequest::default()
        };
        let settings = store.save_settings(&request).expect("save");
        assert!(settings.enabled);
        assert!(settings.api_key_saved);
        assert_eq!(settings.api_key_masked.as_deref(), Some("sk-****efgh"));
        assert_eq!(settings.base_url, "https://api.deepseek.com");
        assert!(settings.deep_thinking_enabled);

        // Windows 落盘使用 DPAPI，公开视图只返回掩码
        let raw = fs::read_to_string(store.path()).expect("read provider.json");
        assert_eq!(raw.contains("sk-test-abcdefgh"), !cfg!(windows));
        let reloaded = store.get_settings();
        assert_eq!(reloaded.api_key_masked, settings.api_key_masked);
        assert_eq!(reloaded.api_key_id, None);

        let runnable = store.resolve_runnable().expect("runnable");
        assert_eq!(runnable.api_key, "sk-test-abcdefgh");
        assert!(runnable.deep_thinking_enabled);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn enabled_settings_require_base_url_and_model() {
        let (store, dir) = temp_store("require");
        let mut request = SaveAiProviderSettingsRequest {
            enabled: true,
            provider_id: "custom-openai-compatible".to_string(),
            base_url: String::new(),
            model: String::new(),
            api_key: Some("sk-test-abcdefgh".to_string()),
            ..SaveAiProviderSettingsRequest::default()
        };
        assert!(store.save_settings(&request).is_err());
        request.base_url = "http://127.0.0.1:8123/v1".to_string();
        assert!(store.save_settings(&request).is_err(), "model 仍为空");
        request.model = "mock-model".to_string();
        let settings = store.save_settings(&request).expect("save");
        assert_eq!(settings.base_url, "http://127.0.0.1:8123/v1");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn keys_crud_and_delete_clears_selected_key() {
        let (store, dir) = temp_store("keys");
        let key = store
            .save_key(&SaveAiProviderKeyRequest {
                provider_id: "deepseek".to_string(),
                base_url: "https://api.deepseek.com".to_string(),
                name: "my-key".to_string(),
                api_key: "sk-key-one-123456".to_string(),
            })
            .expect("save key");
        assert_eq!(key.name, "my-key");
        assert_eq!(key.api_key_masked, "sk-****3456");
        let keys = store.list_keys("deepseek", "https://api.deepseek.com/");
        assert_eq!(keys.len(), 1);
        // 同 Key 重复保存 → 更新而不是新增
        store
            .save_key(&SaveAiProviderKeyRequest {
                provider_id: "deepseek".to_string(),
                base_url: "https://api.deepseek.com".to_string(),
                name: "renamed".to_string(),
                api_key: "sk-key-one-123456".to_string(),
            })
            .expect("resave");
        assert_eq!(
            store
                .list_keys("deepseek", "https://api.deepseek.com")
                .len(),
            1
        );

        // 用 key id 保存设置 → 选中该 Key
        let settings = store
            .save_settings(&SaveAiProviderSettingsRequest {
                enabled: true,
                provider_id: "deepseek".to_string(),
                base_url: "https://api.deepseek.com".to_string(),
                model: "deepseek-v4-flash".to_string(),
                api_key_id: Some(key.id.clone()),
                ..SaveAiProviderSettingsRequest::default()
            })
            .expect("save settings with key id");
        assert_eq!(settings.api_key_id.as_deref(), Some(key.id.as_str()));
        assert_eq!(settings.api_key_masked.as_deref(), Some("sk-****3456"));

        store.delete_key(&key.id).expect("delete key");
        assert!(store
            .list_keys("deepseek", "https://api.deepseek.com")
            .is_empty());
        let settings = store.get_settings();
        assert!(!settings.api_key_saved);
        assert_eq!(settings.api_key_id, None);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_provider_and_models_against_mock_server() {
        use crate::ai::mock_server::{MockServer, MockServerConfig};
        let (store, dir) = temp_store("mocktest");
        let server = MockServer::spawn(MockServerConfig::default()).expect("spawn");
        store
            .save_settings(&SaveAiProviderSettingsRequest {
                enabled: true,
                provider_id: "deepseek".to_string(),
                base_url: format!("{}/v1", server.base_url()),
                model: "mock-model".to_string(),
                api_key: Some("sk-mock-123456".to_string()),
                ..SaveAiProviderSettingsRequest::default()
            })
            .expect("save");
        let response = test_provider(
            crate::http::UreqTransport,
            &store,
            &TestAiProviderRequest::default(),
        );
        assert!(response.configured, "message={}", response.message);
        assert_eq!(response.message, "AI provider connection succeeded.");
        let models = list_models(
            crate::http::UreqTransport,
            &store,
            &ListAiProviderModelsRequest::default(),
        )
        .expect("models");
        assert_eq!(models.models, vec!["mock-model", "mock-model-pro"]);

        // 错误 Key/不可达地址 → configured=false + 错误文案（不 panic）
        let broken = AiProviderStore::new(dir.join("broken.json"));
        broken
            .save_settings(&SaveAiProviderSettingsRequest {
                enabled: true,
                provider_id: "custom-openai-compatible".to_string(),
                base_url: "http://127.0.0.1:1/v1".to_string(),
                model: "mock-model".to_string(),
                api_key: Some("sk-mock-123456".to_string()),
                ..SaveAiProviderSettingsRequest::default()
            })
            .expect("save broken");
        let response = test_provider(
            crate::http::UreqTransport,
            &broken,
            &TestAiProviderRequest::default(),
        );
        assert!(!response.configured);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_config_falls_back_to_stored_settings() {
        let (store, dir) = temp_store("testcfg");
        store
            .save_settings(&SaveAiProviderSettingsRequest {
                enabled: true,
                provider_id: "deepseek".to_string(),
                base_url: "https://api.deepseek.com".to_string(),
                model: "deepseek-v4-flash".to_string(),
                api_key: Some("sk-stored-123456".to_string()),
                ..SaveAiProviderSettingsRequest::default()
            })
            .expect("save");
        let (provider_id, base_url, model, api_key, configured, pricing) =
            store.resolve_test_config(&TestAiProviderRequest::default());
        assert_eq!(provider_id, "deepseek");
        assert_eq!(base_url, "https://api.deepseek.com");
        assert_eq!(model, "deepseek-v4-flash");
        assert_eq!(api_key, "sk-stored-123456");
        assert!(configured);
        assert!(pricing.is_none());
        fs::remove_dir_all(&dir).ok();
    }
}
