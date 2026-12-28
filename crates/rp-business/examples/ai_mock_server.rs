//! OpenAI 兼容本地测试服务（整条 AI 链路验收用）。
//!
//! 用法：
//! ```text
//! cargo run -p rp-business --example ai_mock_server -- --port 8123
//! ```
//! 参数：
//! - `--port N`（默认 0 = 随机端口）
//! - `--delay-ms N` 响应前延迟 / `--chunk-delay-ms N` 流式分片间隔
//! - `--fail-first N` 前 N 次 chat 请求失败 / `--fail-status N` 失败码
//! - `--content TEXT` 回复正文 / `--chunk-size N` 流式分片字符数
//! - `--models a,b` /models 返回模型
//! - `--no-auth` 不校验 Authorization（默认校验任意 Bearer）
//! - `--print-requests` 打印收到的请求（默认开）
//! - `--exit-after-requests N` 收到 N 个请求后退出（脚本验收用）
//!
//! 例：`--port 0 --print-requests` 输出 `listening on http://127.0.0.1:<port>`。

use std::time::Duration;

use rp_business::ai::mock_server::{MockServer, MockServerConfig, MockUsageConfig};

fn main() {
    let mut config = MockServerConfig::default();
    let mut exit_after_requests: Option<usize> = None;
    let mut print_requests = true;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        let mut value = || args.next().unwrap_or_default();
        match argument.as_str() {
            "--port" => config.port = value().parse().unwrap_or(0),
            "--delay-ms" => {
                config.response_delay = Duration::from_millis(value().parse().unwrap_or(0));
            }
            "--chunk-delay-ms" => {
                config.chunk_delay = Duration::from_millis(value().parse().unwrap_or(0));
            }
            "--fail-first" => config.fail_first = value().parse().unwrap_or(0),
            "--fail-status" => config.fail_status = value().parse().unwrap_or(500),
            "--content" => config.content = value(),
            "--chunk-size" => config.stream_chunk_size = value().parse().unwrap_or(4).max(1),
            "--models" => {
                config.models = value()
                    .split(',')
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "--prompt-tokens" => config.usage.prompt_tokens = value().parse().unwrap_or(100),
            "--completion-tokens" => {
                config.usage.completion_tokens = value().parse().unwrap_or(20);
            }
            "--cache-hit-tokens" => {
                config.usage = MockUsageConfig {
                    cache_hit_tokens: value().parse().unwrap_or(30),
                    ..config.usage
                };
            }
            "--no-auth" => config.require_auth = false,
            "--auto-content" => config.auto_content = true,
            "--print-requests" => print_requests = true,
            "--no-print-requests" => print_requests = false,
            "--exit-after-requests" => exit_after_requests = value().parse().ok(),
            "--help" | "-h" => {
                println!("ai_mock_server: OpenAI-compatible local test server");
                println!(
                    "  --port N --delay-ms N --chunk-delay-ms N --fail-first N --fail-status N"
                );
                println!("  --content TEXT --chunk-size N --models a,b --prompt-tokens N --completion-tokens N");
                println!(
                    "  --cache-hit-tokens N --no-auth --print-requests --exit-after-requests N"
                );
                return;
            }
            other => eprintln!("unknown argument: {other}"),
        }
    }

    let server = match MockServer::spawn(config) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("failed to start mock server: {error}");
            std::process::exit(1);
        }
    };
    println!("listening on {}", server.base_url());
    println!(
        "OpenAI endpoints: {}/v1/chat/completions , {}/v1/models",
        server.base_url(),
        server.base_url()
    );
    let mut printed = 0_usize;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let requests = server.requests();
        if print_requests {
            for request in requests.iter().skip(printed) {
                let body = request.json().unwrap_or(serde_json::Value::Null);
                println!(
                    "[request] {} {} stream={} auth={}",
                    request.method,
                    request.path,
                    body.get("stream")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    request.header("authorization").is_some()
                );
            }
        }
        printed = printed.max(requests.len());
        if let Some(target) = exit_after_requests {
            if requests.len() >= target {
                println!("received {target} requests, exiting");
                return;
            }
        }
    }
}
