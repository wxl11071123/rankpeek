//! 出站 HTTP 抽象：真实实现基于 `ureq`，测试用 [`mock::MockTransport`]。
//!
//! 旧版数据包下载的约束（见 `AramggBundleService`）：
//! - 请求带 `User-Agent`（`RankPeek/<version>`），超时 8s；
//! - **不能声明 `Accept-Encoding: gzip`**：数据包本身是 `.json.gz`，中间层再压一遍会
//!   导致"字节数相同、sha256 不同"的校验失败；
//! - 非 200 一律失败；响应体有大小上限，避免异常响应吃内存。
//!
//! 本模块只做传输，重试/退避/完整性校验在 [`crate::hextech::service`] 与
//! [`crate::hextech::store`] 里。

use std::io::Read;
use std::time::Duration;

use thiserror::Error;

/// 单次 GET 请求参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// 完整 URL（http/https）。
    pub url: String,
    /// 出站 User-Agent。
    pub user_agent: String,
    /// 本次请求总超时（连接 + 读取）。
    pub timeout: Duration,
    /// 响应体字节上限。
    pub max_body_bytes: usize,
    /// 附加请求头（如 AI 客户端的 `Authorization: Bearer …`；按顺序发送）。
    pub headers: Vec<(String, String)>,
}

impl HttpRequest {
    /// 以默认 UA/超时/上限构造 GET 请求。
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            user_agent: format!("RankPeek/{}", crate::APP_VERSION),
            timeout: Duration::from_secs(8),
            max_body_bytes: 32 * 1024 * 1024,
            headers: Vec::new(),
        }
    }

    /// 追加一个请求头（同名重复时按顺序都发送）。
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// 覆盖 User-Agent。
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// 覆盖超时。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 覆盖响应体上限。
    pub fn with_max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
    }
}

/// 原始响应（不做 JSON 解析，也不对状态码做业务判断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// 响应体。
    pub body: Vec<u8>,
}

/// 网络错误分类（调用方据此决定是否重试/是否降级）。
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum HttpError {
    /// URL 非法。
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    /// 请求超时。
    #[error("request timed out after {0:?}")]
    Timeout(Duration),
    /// 连接失败（DNS/拒绝连接/断网）。
    #[error("connection failed: {0}")]
    Connect(String),
    /// TLS 握手/证书错误。
    #[error("TLS error: {0}")]
    Tls(String),
    /// 非 2xx 状态码（传输层把 4xx/5xx 视为错误，便于统一重试）。
    #[error("HTTP status {status} for {url}")]
    Status {
        /// 状态码。
        status: u16,
        /// 请求 URL。
        url: String,
    },
    /// 响应体超过上限。
    #[error("response body too large (limit {limit} bytes)")]
    BodyTooLarge {
        /// 上限字节数。
        limit: usize,
    },
    /// 其他传输错误。
    #[error("request failed: {0}")]
    Other(String),
}

/// 可替换的 HTTP 传输层。
pub trait HttpTransport {
    /// 发一次 GET，返回原始响应。
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError>;

    /// 发一次 POST（JSON 请求体），返回原始响应。
    ///
    /// 默认实现返回不支持：只跑离线 GET 的传输层（如 CLI 的离线模式）不需要实现。
    /// AI 客户端用它发 OpenAI 兼容的 `/chat/completions`、`/models` 请求。
    fn post(
        &self,
        request: &HttpRequest,
        body: &[u8],
        content_type: &str,
    ) -> Result<HttpResponse, HttpError> {
        let _ = (request, body, content_type);
        Err(HttpError::Other(
            "POST is not supported by this transport".to_string(),
        ))
    }
}

impl<T: HttpTransport + ?Sized> HttpTransport for &T {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        (*self).get(request)
    }

    fn post(
        &self,
        request: &HttpRequest,
        body: &[u8],
        content_type: &str,
    ) -> Result<HttpResponse, HttpError> {
        (*self).post(request, body, content_type)
    }
}

/// 基于 `ureq` 的真实实现。
///
/// 用 `native-tls`（Windows 上走 schannel），不引入 rustls/ring 的 C 构建依赖。
/// 超时按请求设置；不发送 `Accept-Encoding`。
#[derive(Debug, Default, Clone)]
pub struct UreqTransport;

impl UreqTransport {
    /// 新建传输层。
    pub fn new() -> Self {
        Self
    }
}

impl HttpTransport for UreqTransport {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        let tls =
            ureq::native_tls::TlsConnector::new().map_err(|e| HttpError::Tls(e.to_string()))?;
        let agent = ureq::AgentBuilder::new()
            .tls_connector(std::sync::Arc::new(tls))
            .build();
        let mut builder = agent
            .get(&request.url)
            .set("User-Agent", &request.user_agent)
            .timeout(request.timeout);
        for (name, value) in &request.headers {
            builder = builder.set(name, value);
        }
        let result = builder.call();
        match result {
            Ok(response) => read_response(response, request),
            Err(ureq::Error::Status(status, _response)) => Err(HttpError::Status {
                status,
                url: request.url.clone(),
            }),
            Err(ureq::Error::Transport(transport)) => Err(map_transport(&transport, request)),
        }
    }

    fn post(
        &self,
        request: &HttpRequest,
        body: &[u8],
        content_type: &str,
    ) -> Result<HttpResponse, HttpError> {
        let tls =
            ureq::native_tls::TlsConnector::new().map_err(|e| HttpError::Tls(e.to_string()))?;
        let agent = ureq::AgentBuilder::new()
            .tls_connector(std::sync::Arc::new(tls))
            .build();
        let mut builder = agent
            .post(&request.url)
            .set("User-Agent", &request.user_agent)
            .set("Content-Type", content_type)
            .set("Accept", "application/json, text/event-stream")
            .timeout(request.timeout);
        for (name, value) in &request.headers {
            builder = builder.set(name, value);
        }
        let result = builder.send_bytes(body);
        match result {
            Ok(response) => read_response(response, request),
            Err(ureq::Error::Status(status, _response)) => Err(HttpError::Status {
                status,
                url: request.url.clone(),
            }),
            Err(ureq::Error::Transport(transport)) => Err(map_transport(&transport, request)),
        }
    }
}

fn read_response(
    response: ureq::Response,
    request: &HttpRequest,
) -> Result<HttpResponse, HttpError> {
    let status = response.status();
    let limit = request.max_body_bytes;
    let mut body = Vec::new();
    let mut reader = response.into_reader().take(limit as u64 + 1);
    reader
        .read_to_end(&mut body)
        .map_err(|error| HttpError::Other(format!("failed to read response body: {error}")))?;
    if body.len() > limit {
        return Err(HttpError::BodyTooLarge { limit });
    }
    Ok(HttpResponse { status, body })
}

fn map_transport(transport: &ureq::Transport, request: &HttpRequest) -> HttpError {
    use ureq::ErrorKind;
    let message = transport.to_string();
    match transport.kind() {
        ErrorKind::InvalidUrl => HttpError::InvalidUrl(request.url.clone()),
        ErrorKind::Dns | ErrorKind::ConnectionFailed => HttpError::Connect(message),
        ErrorKind::Io => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("timed out") || lower.contains("timeout") {
                HttpError::Timeout(request.timeout)
            } else if lower.contains("tls")
                || lower.contains("certificate")
                || lower.contains("handshake")
            {
                HttpError::Tls(message)
            } else {
                HttpError::Connect(message)
            }
        }
        _ => HttpError::Other(message),
    }
}

/// 测试用假传输层：按顺序返回预置响应，并记录收到的请求。
///
/// 离线测试不需要任何真实网络；真实端点测试用 `#[ignore]` 单独跑。
/// 公开导出是为了让集成测试/下游 crate 也能完全离线地验证缓存与降级路径。
pub mod mock {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::{HttpError, HttpRequest, HttpResponse, HttpTransport};

    /// MockTransport 收到的一次 POST。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MockPostedRequest {
        /// 请求参数。
        pub request: HttpRequest,
        /// 请求体字节。
        pub body: Vec<u8>,
        /// Content-Type。
        pub content_type: String,
    }

    impl MockPostedRequest {
        /// 请求体按 JSON 解析（测试里检查发包字段）。
        pub fn json(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).expect("mock posted body is valid JSON")
        }
    }

    /// 预置响应队列的假传输层。
    #[derive(Debug, Default)]
    pub struct MockTransport {
        responses: Mutex<VecDeque<Result<HttpResponse, HttpError>>>,
        requests: Mutex<Vec<HttpRequest>>,
        posts: Mutex<Vec<MockPostedRequest>>,
    }

    impl MockTransport {
        /// 用一串响应构造（按调用顺序消费）。
        pub fn new(responses: Vec<Result<HttpResponse, HttpError>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                requests: Mutex::new(Vec::new()),
                posts: Mutex::new(Vec::new()),
            }
        }

        /// 追加一个响应。
        pub fn push(&self, response: Result<HttpResponse, HttpError>) {
            self.responses
                .lock()
                .expect("mock responses lock")
                .push_back(response);
        }

        /// 已收到的请求（按顺序）。
        pub fn requests(&self) -> Vec<HttpRequest> {
            self.requests.lock().expect("mock requests lock").clone()
        }

        /// 已收到的请求数。
        pub fn request_count(&self) -> usize {
            self.requests.lock().expect("mock requests lock").len()
        }

        /// 已收到的 POST（按顺序）。
        pub fn posts(&self) -> Vec<MockPostedRequest> {
            self.posts.lock().expect("mock posts lock").clone()
        }

        /// 已收到的 POST 数。
        pub fn post_count(&self) -> usize {
            self.posts.lock().expect("mock posts lock").len()
        }
    }

    impl HttpTransport for MockTransport {
        fn get(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
            self.requests
                .lock()
                .expect("mock requests lock")
                .push(request.clone());
            self.responses
                .lock()
                .expect("mock responses lock")
                .pop_front()
                .unwrap_or_else(|| {
                    Err(HttpError::Other(
                        "mock transport: no response queued".to_string(),
                    ))
                })
        }

        fn post(
            &self,
            request: &HttpRequest,
            body: &[u8],
            content_type: &str,
        ) -> Result<HttpResponse, HttpError> {
            self.posts
                .lock()
                .expect("mock posts lock")
                .push(MockPostedRequest {
                    request: request.clone(),
                    body: body.to_vec(),
                    content_type: content_type.to_string(),
                });
            self.responses
                .lock()
                .expect("mock responses lock")
                .pop_front()
                .unwrap_or_else(|| {
                    Err(HttpError::Other(
                        "mock transport: no response queued".to_string(),
                    ))
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_defaults_are_sane() {
        let request = HttpRequest::get("https://example.invalid/manifest.json");
        assert_eq!(
            request.user_agent,
            format!("RankPeek/{}", crate::APP_VERSION)
        );
        assert_eq!(request.timeout, Duration::from_secs(8));
        assert!(request.max_body_bytes > 0);
    }

    #[test]
    fn request_builders_override_fields() {
        let request = HttpRequest::get("https://example.invalid/x")
            .with_user_agent("RankPeek/test")
            .with_timeout(Duration::from_millis(1500))
            .with_max_body_bytes(1024);
        assert_eq!(request.user_agent, "RankPeek/test");
        assert_eq!(request.timeout, Duration::from_millis(1500));
        assert_eq!(request.max_body_bytes, 1024);
    }

    #[test]
    fn invalid_url_is_classified() {
        let transport = UreqTransport::new();
        let error = transport
            .get(&HttpRequest::get("not a url"))
            .expect_err("invalid URL should fail");
        assert!(matches!(
            error,
            HttpError::InvalidUrl(_) | HttpError::Connect(_) | HttpError::Other(_)
        ));
    }
}
