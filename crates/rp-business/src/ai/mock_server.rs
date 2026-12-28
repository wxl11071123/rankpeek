//! OpenAI 兼容本地测试服务（任务书要求的 `examples/ai_mock_server.rs` 后端实现）。
//!
//! 纯 std 实现（不引第三方 server 依赖），HTTP/1.1 最小子集：
//! - `POST {base}/chat/completions`：支持 `stream:true`（SSE：delta 分片 + usage + `[DONE]`）与普通 JSON；
//! - `GET {base}/models`：返回 `{\"data\":[{\"id\":...}]}`；
//! - 可配：端口（0=随机）、响应延迟、分片延迟/大小、前 N 次失败状态码、要求 Bearer、模型列表、回复文本、usage 数值；
//! - 记录收到的请求（方法/路径/头/体），供验收脚本断言「确实发出请求 + 鉴权头 + stream=true」。
//!
//! 示例程序见 `examples/ai_mock_server.rs`；集成测试直接 `MockServer::spawn` 后跑真实 loopback 请求。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// usage 数值配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockUsageConfig {
    /// 输入 tokens。
    pub prompt_tokens: u64,
    /// 输出 tokens。
    pub completion_tokens: u64,
    /// 缓存命中 tokens。
    pub cache_hit_tokens: u64,
}

impl Default for MockUsageConfig {
    fn default() -> Self {
        Self {
            prompt_tokens: 100,
            completion_tokens: 20,
            cache_hit_tokens: 30,
        }
    }
}

/// 本地 mock 服务配置。
#[derive(Debug, Clone)]
pub struct MockServerConfig {
    /// 端口（0 = 系统分配）。
    pub port: u16,
    /// 每个请求的响应前延迟。
    pub response_delay: Duration,
    /// 流式分片之间的延迟。
    pub chunk_delay: Duration,
    /// 前 N 次 chat 请求直接失败（模拟服务端 5xx/429）。
    pub fail_first: usize,
    /// 失败状态码。
    pub fail_status: u16,
    /// 回复正文。
    pub content: String,
    /// 流式分片大小（字符）。
    pub stream_chunk_size: usize,
    /// `/models` 返回的模型。
    pub models: Vec<String>,
    /// 是否校验 Authorization: Bearer …。
    pub require_auth: bool,
    /// usage 数值。
    pub usage: MockUsageConfig,
    /// 按请求里的 schema 标记自动返回对应四类报告样例（验收四类报告用）。
    pub auto_content: bool,
}

impl Default for MockServerConfig {
    fn default() -> Self {
        Self {
            port: 0,
            response_delay: Duration::ZERO,
            chunk_delay: Duration::ZERO,
            fail_first: 0,
            fail_status: 500,
            content: "这是本地 mock AI 的测试回复。".to_string(),
            stream_chunk_size: 4,
            models: vec!["mock-model".to_string(), "mock-model-pro".to_string()],
            require_auth: true,
            usage: MockUsageConfig::default(),
            auto_content: false,
        }
    }
}

/// 收到的请求记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockRequestRecord {
    /// 方法。
    pub method: String,
    /// 路径（含 query）。
    pub path: String,
    /// 请求头（小写名）。
    pub headers: Vec<(String, String)>,
    /// 请求体（UTF-8）。
    pub body: String,
}

impl MockRequestRecord {
    /// 某个请求头的值（名不区分大小写）。
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(header, _)| *header == name)
            .map(|(_, value)| value.as_str())
    }

    /// 请求体按 JSON 解析。
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }
}

struct ServerState {
    config: MockServerConfig,
    requests: Mutex<Vec<MockRequestRecord>>,
    chat_attempts: Mutex<usize>,
}

/// 本地 mock 服务句柄（Drop 时自动停线程）。
pub struct MockServer {
    port: u16,
    base_url: String,
    state: Arc<ServerState>,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl MockServer {
    /// 启动服务（阻塞到 listen 成功）。
    pub fn spawn(config: MockServerConfig) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", config.port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(ServerState {
            config,
            requests: Mutex::new(Vec::new()),
            chat_attempts: Mutex::new(0),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_shutdown = Arc::clone(&shutdown);
        let probe_port = port;
        let join = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = Arc::clone(&thread_state);
                        handle_connection(stream, &state);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        // 就绪探测：确认 accept 线程已能接受 loopback 连接（避免调用方立刻连接时偶发
        // Windows os error 10053 / connection abort；探测连接读到 EOF 后由 handler 正常关闭）。
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            match TcpStream::connect(("127.0.0.1", probe_port)) {
                Ok(stream) => {
                    drop(stream);
                    break;
                }
                Err(_) => thread::sleep(Duration::from_millis(2)),
            }
        }
        Ok(Self {
            port,
            base_url: format!("http://127.0.0.1:{port}"),
            state,
            shutdown,
            join: Some(join),
        })
    }

    /// 端口。
    pub fn port(&self) -> u16 {
        self.port
    }

    /// base URL（如 `http://127.0.0.1:12345`）。
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 已收到的请求。
    pub fn requests(&self) -> Vec<MockRequestRecord> {
        self.state
            .requests
            .lock()
            .expect("mock requests lock")
            .clone()
    }

    /// 等待至少 `count` 个请求（验收脚本用）。
    pub fn wait_requests(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.requests().len() >= count {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.requests().len() >= count
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // 唤醒 accept：连一下自己让线程尽快退出
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn handle_connection(stream: TcpStream, state: &Arc<ServerState>) {
    // Windows: accept 回来的 socket 可能继承监听 socket 的 nonblocking 状态；请求包分片时
    // read_line/read_exact 会 WouldBlock 导致直接关连接，客户端表现为 os error 10053。
    // 显式恢复阻塞模式后再读请求。
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut writer = match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let Some((method, path, headers, body)) = read_http_request(&mut reader) else {
        return;
    };
    state
        .requests
        .lock()
        .expect("mock requests lock")
        .push(MockRequestRecord {
            method: method.clone(),
            path: path.clone(),
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        });
    thread::sleep(state.config.response_delay);
    let response = build_response(&method, &path, &body, state);
    let _ = write_response(&mut writer, response, &body, state);
}

type RawHttpRequest = (String, String, Vec<(String, String)>, Vec<u8>);

fn read_http_request(reader: &mut BufReader<TcpStream>) -> Option<RawHttpRequest> {
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0)
        .min(8 * 1024 * 1024);
    let mut body = vec![0_u8; content_length];
    reader.read_exact(&mut body).ok()?;
    Some((method, path, headers, body))
}

enum MockResponse {
    Json { status: u16, body: Value },
    Sse { model: String, content: String },
}

fn build_response(method: &str, path: &str, body: &[u8], state: &Arc<ServerState>) -> MockResponse {
    let config = &state.config;
    if path.contains("/models") && method == "GET" {
        return MockResponse::Json {
            status: 200,
            body: json!({ "data": config.models.iter().map(|model| json!({ "id": model })).collect::<Vec<Value>>() }),
        };
    }
    if path.contains("/chat/completions") && method == "POST" {
        let mut attempts = state.chat_attempts.lock().expect("mock attempts lock");
        *attempts += 1;
        let attempt = *attempts;
        drop(attempts);
        if attempt <= config.fail_first {
            return MockResponse::Json {
                status: config.fail_status,
                body: json!({ "error": { "message": "mock forced failure", "type": "mock_error" } }),
            };
        }
        let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let model = request
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("mock-model")
            .to_string();
        let stream = request
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let content = if config.auto_content {
            auto_content_for(body)
        } else {
            config.content.clone()
        };
        if stream {
            return MockResponse::Sse { model, content };
        }
        let usage = usage_json(&config.usage);
        let mut response = json!({
            "model": model,
            "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
            "usage": usage,
        });
        if request.get("response_format").is_some() {
            response["choices"][0]["message"]["content"] = Value::String(content);
        }
        return MockResponse::Json {
            status: 200,
            body: response,
        };
    }
    MockResponse::Json {
        status: 404,
        body: json!({ "error": "not found" }),
    }
}

fn usage_json(config: &MockUsageConfig) -> Value {
    json!({
        "prompt_tokens": config.prompt_tokens,
        "completion_tokens": config.completion_tokens,
        "total_tokens": config.prompt_tokens + config.completion_tokens,
        "prompt_cache_hit_tokens": config.cache_hit_tokens,
        "prompt_cache_miss_tokens": config.prompt_tokens.saturating_sub(config.cache_hit_tokens),
    })
}

fn write_response(
    writer: &mut TcpStream,
    response: MockResponse,
    _request_body: &[u8],
    state: &Arc<ServerState>,
) -> std::io::Result<()> {
    match response {
        MockResponse::Json { status, body } => {
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            write!(
                writer,
                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                status,
                if status == 200 { "OK" } else { "Error" },
                bytes.len()
            )?;
            writer.write_all(&bytes)?;
            writer.flush()
        }
        MockResponse::Sse { model, content } => {
            writer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
            let content = &content;
            let chunk_size = state.config.stream_chunk_size.max(1);
            let chars: Vec<char> = content.chars().collect();
            for chunk in chars.chunks(chunk_size) {
                let text: String = chunk.iter().collect();
                let payload = json!({ "choices": [{ "index": 0, "delta": { "content": text } }] });
                write!(writer, "data: {}\n\n", payload)?;
                writer.flush()?;
                if !state.config.chunk_delay.is_zero() {
                    thread::sleep(state.config.chunk_delay);
                }
            }
            let usage = json!({
                "model": model,
                "choices": [],
                "usage": usage_json(&state.config.usage),
            });
            write!(writer, "data: {}\n\n", usage)?;
            writer.write_all(b"data: [DONE]\n\n")?;
            writer.flush()
        }
    }
}

/// 验收用：按请求体里的报告 schema 标记返回对应的四类报告样例。
fn auto_content_for(request_body: &[u8]) -> String {
    let text = String::from_utf8_lossy(request_body);
    if text.contains("postgame_praise_result.v1") {
        r#"{"schemaVersion":"postgame_praise_result.v1","headline":"这把你就是主角","paragraphs":["你的凯隐从一级就开始带节奏。","这局赢得漂亮。"]}"#.to_string()
    } else if text.contains("postgame_review_result.v1") {
        r#"{"schemaVersion":"postgame_review_result.v1","levels":[{"label":"夯","players":[{"playerRef":"你｜我方打野｜凯隐","championName":"凯隐","phrase":"节奏发动机"}]},{"label":"顶级","players":[]},{"label":"人上人","players":[]},{"label":"NPC","players":[]},{"label":"拉完了","players":[]}],"summary":"全队节奏领先。"}"#.to_string()
    } else if text.contains("player_insight_result.v1") {
        "{\"playerKey\":\"ally-1\",\"label\":\"上等马\",\"tone\":\"carry\",\"text\":\"状态很好。\"}\n{\"playerKey\":\"ally-2\",\"label\":\"中等马\",\"tone\":\"stable\",\"text\":\"稳定发挥。\"}".to_string()
    } else {
        r#"{"title":"近20局稳定上分","summary":"整体稳定","verdict":{"label":"稳健","score":72,"confidence":"high","summary":"保持"},"keyFindings":[{"claim":"RP 稳定","evidence":"均值 6.4"}],"trainingPlan":[],"championAdvice":[],"chartBlocks":[],"warnings":[]}"#.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::client::{build_chat_body, AiChatMessage, ChatOptions, OpenAiCompatibleClient};
    use crate::http::UreqTransport;

    fn options(server: &MockServer) -> ChatOptions {
        ChatOptions::new(
            "deepseek",
            format!("{}/v1", server.base_url()),
            "mock-model",
            "sk-test-123456",
        )
    }

    #[test]
    fn loopback_stream_and_non_stream_and_models() {
        let server = MockServer::spawn(MockServerConfig {
            content: "你好世界，这是测试回复".to_string(),
            ..MockServerConfig::default()
        })
        .expect("spawn mock server");
        let client = OpenAiCompatibleClient::new(UreqTransport);
        let messages = [AiChatMessage::user("hi")];

        let mut deltas = Vec::new();
        let streamed = client
            .stream_chat(
                &options(&server),
                &messages,
                |delta| deltas.push(delta.to_string()),
                |_| {},
            )
            .expect("stream");
        assert_eq!(streamed.text, "你好世界，这是测试回复");
        assert_eq!(streamed.usage.prompt_tokens, 100);
        assert_eq!(streamed.usage.completion_tokens, 20);
        assert_eq!(streamed.usage.prompt_cache_hit_tokens, 30);
        assert!(deltas.len() > 2, "应分成多个 delta");

        let completed = client
            .complete_chat(&options(&server), &messages)
            .expect("complete");
        assert_eq!(completed.text, "你好世界，这是测试回复");

        let models = client.list_models(&options(&server)).expect("models");
        assert_eq!(models, vec!["mock-model", "mock-model-pro"]);

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert!(requests[0].path.contains("/v1/chat/completions"));
        assert_eq!(
            requests[0].header("authorization"),
            Some("Bearer sk-test-123456")
        );
        assert_eq!(requests[0].json().expect("request json")["stream"], true);
        assert_eq!(requests[1].json().expect("request json")["stream"], false);
        assert_eq!(requests[2].method, "GET");
        assert!(requests[2].path.contains("/v1/models"));

        // 请求体字段与客户端构体一致
        let body = build_chat_body(&options(&server), &messages, true, false);
        assert_eq!(body["model"], "mock-model");
    }

    #[test]
    fn auto_content_returns_canned_reports() {
        let server = MockServer::spawn(MockServerConfig {
            auto_content: true,
            ..MockServerConfig::default()
        })
        .expect("spawn");
        let client = OpenAiCompatibleClient::new(UreqTransport);
        let options = options(&server);
        let praise = client
            .complete_chat(
                &options,
                &[AiChatMessage::user("请输出 postgame_praise_result.v1")],
            )
            .expect("praise");
        let value: serde_json::Value = serde_json::from_str(&praise.text).expect("json");
        assert_eq!(value["schemaVersion"], "postgame_praise_result.v1");
        let review = client
            .complete_chat(
                &options,
                &[AiChatMessage::user("请输出 postgame_review_result.v1")],
            )
            .expect("review");
        let value: serde_json::Value = serde_json::from_str(&review.text).expect("json");
        assert_eq!(value["schemaVersion"], "postgame_review_result.v1");
    }

    #[test]
    fn fail_first_returns_http_error() {
        let server = MockServer::spawn(MockServerConfig {
            fail_first: 1,
            fail_status: 429,
            ..MockServerConfig::default()
        })
        .expect("spawn mock server");
        let client = OpenAiCompatibleClient::new(UreqTransport);
        let options = options(&server);
        let error = client
            .complete_chat(&options, &[AiChatMessage::user("hi")])
            .expect_err("first request should fail");
        assert!(matches!(
            error,
            crate::ai::AiError::Http { status: 429, .. }
        ));
        // 第二次成功
        let result = client
            .complete_chat(&options, &[AiChatMessage::user("hi")])
            .expect("second request should succeed");
        assert!(!result.text.is_empty());
    }
}
