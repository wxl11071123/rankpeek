//! OpenAI 兼容聊天客户端（旧 `OpenAiCompatibleChatClient` 移植）。
//!
//! 旧版行为：
//! - `POST {baseUrl}/chat/completions`，Bearer Key，`stream: true` + `stream_options.include_usage`；
//! - 厂商差异：deepseek/mimo → `thinking: {type, enabled|disabled}`；qwen → `enable_thinking` + `enable_search`；
//!   glm → thinking + `tools: [{type: web_search}]`；JSON 输出加 `response_format: {type: json_object}`；
//! - SSE：逐行只看 `data:`，`[DONE]` 结束；`choices[0].delta.content` 为增量；`usage` 出现时回调；
//! - 用量：`prompt_tokens` / `completion_tokens` / `total_tokens` / 缓存命中（`prompt_cache_hit_tokens`
//!   或 `prompt_tokens_details.cached_tokens`）/ 缓存未命中（缺省 = prompt - hit）；
//! - `GET {baseUrl}/models` 从 `data[]` / `models[]` 收集字符串或 `{id}`。
//!
//! Rust 侧差异：HTTP 传输层拿到的是完整响应体，SSE 是「响应结束后再逐行解析」；
//! 流式语义（delta 回调/usage 回调/错误）保持一致，UI 若要真·逐 token 再在传输层加流式读取。

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::http::{HttpRequest, HttpResponse, HttpTransport};

use super::AiError;

/// 默认连接/读超时（旧版 connect 5s / read 30s；Rust 传输层只有一个总超时，取读超时）。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// 响应体上限。
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// 一条聊天消息（旧 `OpenAiChatMessage`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatMessage {
    /// 角色：system / user / assistant。
    pub role: String,
    /// 内容。
    pub content: String,
}

impl AiChatMessage {
    /// 构造一条消息。
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
        }
    }

    /// system 消息。
    pub fn system(content: impl Into<String>) -> Self {
        Self::new("system", content)
    }

    /// user 消息。
    pub fn user(content: impl Into<String>) -> Self {
        Self::new("user", content)
    }
}

/// 聊天选项（旧 `ChatOptions`；Key 只在内存）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatOptions {
    /// 服务商 id（决定厂商差异字段）。
    pub provider_id: String,
    /// base URL（不带结尾 `/`）。
    pub base_url: String,
    /// 模型。
    pub model: String,
    /// 明文 Key。
    pub api_key: String,
    /// 总超时。
    pub timeout: Duration,
    /// 联网搜索（qwen/glm）。
    pub web_search_enabled: bool,
    /// 深度思考（deepseek/qwen/mimo/glm）。
    pub deep_thinking_enabled: bool,
    /// 是否要求 JSON 对象输出。
    pub json_object_response: bool,
}

impl ChatOptions {
    /// 用运行配置构造。
    pub fn new(
        provider_id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            base_url: base_url.into(),
            model: model.into(),
            api_key: api_key.into(),
            timeout: DEFAULT_TIMEOUT,
            web_search_enabled: false,
            deep_thinking_enabled: false,
            json_object_response: false,
        }
    }

    /// 设置联网搜索。
    pub fn with_web_search(mut self, enabled: bool) -> Self {
        self.web_search_enabled = enabled;
        self
    }

    /// 设置深度思考。
    pub fn with_deep_thinking(mut self, enabled: bool) -> Self {
        self.deep_thinking_enabled = enabled;
        self
    }

    /// 设置 JSON 输出。
    pub fn with_json_object(mut self, enabled: bool) -> Self {
        self.json_object_response = enabled;
        self
    }

    /// 设置超时。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn normalized(&self) -> Result<Self, AiError> {
        let mut base_url = self.base_url.trim().to_string();
        while base_url.ends_with('/') {
            base_url.pop();
        }
        if base_url.is_empty() {
            return Err(AiError::InvalidConfig(
                "AI provider base URL is not configured".to_string(),
            ));
        }
        let model = if self.model.trim().is_empty() {
            "default".to_string()
        } else {
            self.model.trim().to_string()
        };
        let provider_id = if self.provider_id.trim().is_empty() {
            "openai-compatible".to_string()
        } else {
            self.provider_id.trim().to_ascii_lowercase()
        };
        Ok(Self {
            provider_id,
            base_url,
            model,
            api_key: self.api_key.trim().to_string(),
            timeout: if self.timeout.is_zero() {
                DEFAULT_TIMEOUT
            } else {
                self.timeout
            },
            web_search_enabled: self.web_search_enabled,
            deep_thinking_enabled: self.deep_thinking_enabled,
            json_object_response: self.json_object_response,
        })
    }

    fn chat_url(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    fn models_url(&self) -> String {
        format!("{}/models", self.base_url)
    }
}

/// 一次调用的 token 用量（旧 `AiTokenUsage`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiTokenUsage {
    /// 服务商。
    pub provider: String,
    /// 模型（响应里的 model，缺省回退请求模型）。
    pub model: String,
    /// 输入 tokens。
    pub prompt_tokens: u64,
    /// 输出 tokens。
    pub completion_tokens: u64,
    /// 总 tokens。
    pub total_tokens: u64,
    /// 输入缓存命中 tokens。
    pub prompt_cache_hit_tokens: u64,
    /// 输入缓存未命中 tokens。
    pub prompt_cache_miss_tokens: u64,
}

/// 一次流式调用结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiChatResult {
    /// 累计文本。
    pub text: String,
    /// 最后一次 usage（服务端没给则全 0，但 provider/model 会填）。
    pub usage: AiTokenUsage,
}

/// OpenAI 兼容客户端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAiCompatibleClient<T: HttpTransport> {
    transport: T,
}

impl<T: HttpTransport> OpenAiCompatibleClient<T> {
    /// 用传输层构造。
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    /// 传输层引用（测试检查请求头/次数）。
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// 列出模型（旧 `listModels`）。
    pub fn list_models(&self, options: &ChatOptions) -> Result<Vec<String>, AiError> {
        let options = options.normalized()?;
        if options.api_key.is_empty() {
            return Err(AiError::NotConfigured);
        }
        let request = self.request(&options, &options.models_url());
        let response = self.transport.get(&request)?;
        ensure_success(&response, &request.url)?;
        parse_model_list(&response.body)
    }

    /// 非流式聊天（测试/简单调用；旧版未用，但 mock 服务可验）。
    pub fn complete_chat(
        &self,
        options: &ChatOptions,
        messages: &[AiChatMessage],
    ) -> Result<AiChatResult, AiError> {
        let options = options.normalized()?;
        let body = build_chat_body(&options, messages, false, options.json_object_response);
        let response = self.post_json(&options, &body)?;
        parse_completion_response(&response.body, &options)
    }

    /// 流式聊天：逐 delta 回调，最后返回累计文本 + usage（旧 `streamChat`/`streamJsonChat`）。
    pub fn stream_chat(
        &self,
        options: &ChatOptions,
        messages: &[AiChatMessage],
        mut on_delta: impl FnMut(&str),
        mut on_usage: impl FnMut(&AiTokenUsage),
    ) -> Result<AiChatResult, AiError> {
        let options = options.normalized()?;
        let body = build_chat_body(&options, messages, true, options.json_object_response);
        let response = self.post_json(&options, &body)?;
        parse_sse_response(&response.body, &options, &mut on_delta, &mut on_usage)
    }

    fn post_json(&self, options: &ChatOptions, body: &Value) -> Result<HttpResponse, AiError> {
        if options.api_key.is_empty() {
            return Err(AiError::NotConfigured);
        }
        let url = options.chat_url();
        let request = self.request(options, &url);
        let body = serde_json::to_vec(body)
            .map_err(|error| AiError::InvalidResponse(format!("request serialization: {error}")))?;
        let response = self.transport.post(&request, &body, "application/json")?;
        ensure_success(&response, &url)?;
        Ok(response)
    }

    fn request(&self, options: &ChatOptions, url: &str) -> HttpRequest {
        HttpRequest::get(url)
            .with_timeout(options.timeout)
            .with_max_body_bytes(MAX_RESPONSE_BYTES)
            .with_header("Authorization", format!("Bearer {}", options.api_key))
            .with_header("Accept", "application/json, text/event-stream")
    }
}

/// 构造聊天请求体（旧 `buildRequestBody`；公开给 mock 服务/测试核对）。
pub fn build_chat_body(
    options: &ChatOptions,
    messages: &[AiChatMessage],
    stream: bool,
    json_object_response: bool,
) -> Value {
    let mut body = json!({
        "model": options.model,
        "messages": messages
            .iter()
            .map(|message| json!({ "role": message.role, "content": message.content }))
            .collect::<Vec<Value>>(),
    });
    body["stream"] = Value::Bool(stream);
    if stream {
        body["stream_options"] = json!({ "include_usage": true });
    }
    apply_provider_options(&mut body, options, json_object_response);
    if json_object_response {
        body["response_format"] = json!({ "type": "json_object" });
    }
    body
}

fn apply_provider_options(body: &mut Value, options: &ChatOptions, json_object_response: bool) {
    match options.provider_id.as_str() {
        "deepseek" | "mimo" => apply_thinking(body, options.deep_thinking_enabled),
        "qwen" => {
            body["enable_thinking"] =
                Value::Bool(!json_object_response && options.deep_thinking_enabled);
            if options.web_search_enabled {
                body["enable_search"] = Value::Bool(true);
            }
        }
        "glm" => {
            apply_thinking(body, options.deep_thinking_enabled);
            if options.web_search_enabled {
                body["tools"] = json!([{ "type": "web_search" }]);
            }
        }
        _ => {}
    }
}

fn apply_thinking(body: &mut Value, enabled: bool) {
    body["thinking"] = json!({ "type": if enabled { "enabled" } else { "disabled" } });
    if enabled {
        body["reasoning_effort"] = Value::String("high".to_string());
    }
}

fn ensure_success(response: &HttpResponse, url: &str) -> Result<(), AiError> {
    if !(200..300).contains(&response.status) {
        return Err(AiError::Http {
            status: response.status,
            url: url.to_string(),
        });
    }
    Ok(())
}

fn parse_completion_response(body: &[u8], options: &ChatOptions) -> Result<AiChatResult, AiError> {
    let root: Value = serde_json::from_slice(body)
        .map_err(|error| AiError::InvalidResponse(format!("response is not JSON: {error}")))?;
    let text = root
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let usage = read_usage(&root, options);
    Ok(AiChatResult { text, usage })
}

fn parse_sse_response(
    body: &[u8],
    options: &ChatOptions,
    on_delta: &mut impl FnMut(&str),
    on_usage: &mut impl FnMut(&AiTokenUsage),
) -> Result<AiChatResult, AiError> {
    let text = std::str::from_utf8(body)
        .map_err(|error| AiError::InvalidResponse(format!("SSE body is not UTF-8: {error}")))?;
    let mut collected = String::new();
    let mut usage = AiTokenUsage {
        provider: options.provider_id.clone(),
        model: options.model.clone(),
        ..AiTokenUsage::default()
    };
    let mut done = false;
    for line in text.split('\n') {
        let line = line.trim();
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            done = true;
            break;
        }
        let chunk: Value = serde_json::from_str(data).map_err(|error| {
            AiError::InvalidResponse(format!("stream chunk is not JSON: {error}"))
        })?;
        if let Some(chunk_usage) = chunk.get("usage").filter(|usage| usage.is_object()) {
            usage = read_usage_from(chunk_usage, &chunk, options);
            on_usage(&usage);
        }
        if let Some(content) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
            .filter(|content| !content.is_empty())
        {
            collected.push_str(content);
            on_delta(content);
        }
    }
    if !done && collected.is_empty() && usage.total_tokens == 0 {
        return Err(AiError::InvalidResponse(
            "stream response has no content and no [DONE]".to_string(),
        ));
    }
    Ok(AiChatResult {
        text: collected,
        usage,
    })
}

fn read_usage(root: &Value, options: &ChatOptions) -> AiTokenUsage {
    let usage = root.get("usage").filter(|usage| usage.is_object());
    match usage {
        Some(usage) => read_usage_from(usage, root, options),
        None => AiTokenUsage {
            provider: options.provider_id.clone(),
            model: options.model.clone(),
            ..AiTokenUsage::default()
        },
    }
}

fn read_usage_from(usage: &Value, root: &Value, options: &ChatOptions) -> AiTokenUsage {
    let prompt_tokens = read_long(usage, "prompt_tokens");
    let cache_hit = usage
        .get("prompt_cache_hit_tokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            usage
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    let cache_miss = usage
        .get("prompt_cache_miss_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| prompt_tokens.saturating_sub(cache_hit));
    let response_model = root
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| options.model.clone());
    AiTokenUsage {
        provider: options.provider_id.clone(),
        model: response_model,
        prompt_tokens,
        completion_tokens: read_long(usage, "completion_tokens"),
        total_tokens: read_long(usage, "total_tokens"),
        prompt_cache_hit_tokens: cache_hit,
        prompt_cache_miss_tokens: cache_miss,
    }
}

fn read_long(value: &Value, field: &str) -> u64 {
    value.get(field).and_then(Value::as_u64).unwrap_or(0)
}

fn parse_model_list(body: &[u8]) -> Result<Vec<String>, AiError> {
    let root: Value = serde_json::from_slice(body).map_err(|error| {
        AiError::InvalidResponse(format!("models response is not JSON: {error}"))
    })?;
    let mut models = Vec::new();
    for node in [root.get("data"), root.get("models")].into_iter().flatten() {
        let Some(items) = node.as_array() else {
            continue;
        };
        for item in items {
            let id = item
                .as_str()
                .map(str::to_string)
                .or_else(|| item.get("id").and_then(Value::as_str).map(str::to_string));
            if let Some(id) = id.filter(|id| !id.trim().is_empty()) {
                if !models.iter().any(|existing| existing == &id) {
                    models.push(id);
                }
            }
        }
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::MockTransport;
    use crate::http::HttpResponse;

    fn options(provider: &str) -> ChatOptions {
        ChatOptions::new(
            provider,
            "http://127.0.0.1:9/v1",
            "mock-model",
            "sk-test-123456",
        )
    }

    fn sse(chunks: &[&str], usage: Option<Value>) -> Vec<u8> {
        let mut body = String::new();
        for chunk in chunks {
            body.push_str(&format!("data: {chunk}\n\n"));
        }
        if let Some(usage) = usage {
            body.push_str(&format!("data: {usage}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        body.into_bytes()
    }

    #[test]
    fn provider_options_match_old_client() {
        let messages = [AiChatMessage::system("sys"), AiChatMessage::user("hi")];
        let deepseek = build_chat_body(
            &options("deepseek").with_deep_thinking(true),
            &messages,
            true,
            false,
        );
        assert_eq!(deepseek["thinking"]["type"], "enabled");
        assert_eq!(deepseek["reasoning_effort"], "high");
        assert_eq!(deepseek["stream"], true);
        assert_eq!(deepseek["stream_options"]["include_usage"], true);

        let qwen = build_chat_body(
            &options("qwen")
                .with_deep_thinking(true)
                .with_web_search(true),
            &messages,
            false,
            true,
        );
        assert_eq!(qwen["enable_thinking"], false, "JSON 输出时关闭思考");
        assert_eq!(qwen["enable_search"], true);
        assert_eq!(qwen["response_format"]["type"], "json_object");
        assert_eq!(qwen["stream"], false);

        let glm = build_chat_body(
            &options("glm").with_web_search(true),
            &messages,
            true,
            false,
        );
        assert_eq!(glm["tools"][0]["type"], "web_search");
        assert_eq!(glm["thinking"]["type"], "disabled");

        let custom = build_chat_body(&options("custom-openai-compatible"), &messages, true, false);
        assert!(custom.get("thinking").is_none());
        assert!(custom.get("enable_search").is_none());
    }

    #[test]
    fn stream_parses_deltas_and_usage() {
        let usage = json!({
            "prompt_tokens": 100,
            "completion_tokens": 20,
            "total_tokens": 120,
            "prompt_cache_hit_tokens": 30,
            "model": "mock-model-1"
        });
        let body = sse(
            &[
                "{\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}",
                "{\"choices\":[{\"delta\":{\"content\":\"，世界\"}}]}",
            ],
            Some(json!({ "choices": [], "model": "mock-model-1", "usage": usage })),
        );
        let transport = MockTransport::new(vec![Ok(HttpResponse { status: 200, body })]);
        let client = OpenAiCompatibleClient::new(transport);
        let mut deltas = Vec::new();
        let mut usages = Vec::new();
        let result = client
            .stream_chat(
                &options("deepseek"),
                &[AiChatMessage::user("hi")],
                |delta| {
                    deltas.push(delta.to_string());
                },
                |usage| usages.push(usage.clone()),
            )
            .expect("stream");
        assert_eq!(deltas, vec!["你好", "，世界"]);
        assert_eq!(result.text, "你好，世界");
        assert_eq!(result.usage.total_tokens, 120);
        assert_eq!(result.usage.prompt_cache_hit_tokens, 30);
        assert_eq!(result.usage.prompt_cache_miss_tokens, 70);
        assert_eq!(result.usage.model, "mock-model-1");
        assert_eq!(usages.len(), 1);

        let posts = client.transport().posts();
        assert_eq!(posts.len(), 1);
        let request = &posts[0].request;
        assert_eq!(request.url, "http://127.0.0.1:9/v1/chat/completions");
        assert!(request
            .headers
            .iter()
            .any(|(name, value)| name == "Authorization" && value == "Bearer sk-test-123456"));
        assert_eq!(posts[0].json()["stream"], true);
    }

    #[test]
    fn completes_non_stream_response() {
        let body = json!({
            "model": "mock-model-1",
            "choices": [{ "message": { "role": "assistant", "content": "ok" } }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13 }
        });
        let transport = MockTransport::new(vec![Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&body).expect("body"),
        })]);
        let client = OpenAiCompatibleClient::new(transport);
        let result = client
            .complete_chat(&options("deepseek"), &[AiChatMessage::user("hi")])
            .expect("chat");
        assert_eq!(result.text, "ok");
        assert_eq!(result.usage.total_tokens, 13);
        assert_eq!(client.transport().posts()[0].json()["stream"], false);
    }

    #[test]
    fn lists_models_from_data_and_models_arrays() {
        let body = json!({
            "data": [{ "id": "deepseek-v4-flash" }, { "id": "deepseek-v4-pro" }],
            "models": ["deepseek-chat", "deepseek-v4-pro"]
        });
        let transport = MockTransport::new(vec![Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&body).expect("body"),
        })]);
        let client = OpenAiCompatibleClient::new(transport);
        let models = client.list_models(&options("deepseek")).expect("models");
        assert_eq!(
            models,
            vec!["deepseek-v4-flash", "deepseek-v4-pro", "deepseek-chat"]
        );
        let requests = client.transport().requests();
        assert_eq!(requests[0].url, "http://127.0.0.1:9/v1/models");
    }

    #[test]
    fn errors_are_classified() {
        let client = OpenAiCompatibleClient::new(MockTransport::default());
        let mut without_key = options("deepseek");
        without_key.api_key.clear();
        assert!(matches!(
            client.complete_chat(&without_key, &[AiChatMessage::user("hi")]),
            Err(AiError::NotConfigured)
        ));

        let transport = MockTransport::new(vec![Ok(HttpResponse {
            status: 401,
            body: Vec::new(),
        })]);
        let client = OpenAiCompatibleClient::new(transport);
        assert!(matches!(
            client.stream_chat(
                &options("deepseek"),
                &[AiChatMessage::user("hi")],
                |_| {},
                |_| {}
            ),
            Err(AiError::Http { status: 401, .. })
        ));

        let transport = MockTransport::new(vec![Ok(HttpResponse {
            status: 200,
            body: b"data: not-json\n\n".to_vec(),
        })]);
        let client = OpenAiCompatibleClient::new(transport);
        assert!(matches!(
            client.stream_chat(
                &options("deepseek"),
                &[AiChatMessage::user("hi")],
                |_| {},
                |_| {}
            ),
            Err(AiError::InvalidResponse(_))
        ));
    }
}
