//! 真实 HTTP 传输层测试：在 127.0.0.1 上起一个最小 HTTP 服务，用 `ureq` 走完整
//! "manifest → 下载 gz → 校验 → 安装"链路。**不访问外网**，也不依赖真实分发服务器。

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;

use rp_business::hextech::store::sha256_hex;
use rp_business::hextech::{BundleConfig, BundleStore, HextechService};
use rp_business::http::UreqTransport;
use rp_business::paths::BusinessPaths;
use rp_business::time::SystemClock;

fn fixture_bundle_json() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("bundle")
        .join("bundle-16.21.6.json");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("gzip write");
    encoder.finish().expect("gzip finish")
}

fn temp_root(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("rp-biz-http-{tag}-{unique}"));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

/// 起一个只服务 2 个请求（manifest + 整包）的最小 HTTP/1.1 服务。
fn spawn_bundle_server(manifest: String, bundle_gz: Vec<u8>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let address = listener.local_addr().expect("local addr");
    let base_url = format!("http://{address}");
    let handle = thread::spawn(move || {
        for stream in listener.incoming().take(2) {
            let Ok(mut stream) = stream else {
                continue;
            };
            let mut buffer = [0_u8; 8192];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]);
            let payload = if request.contains("/manifest.json") {
                manifest.as_bytes().to_vec()
            } else {
                bundle_gz.clone()
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            stream.write_all(header.as_bytes()).ok();
            stream.write_all(&payload).ok();
            stream.flush().ok();
        }
    });
    (base_url, handle)
}

#[test]
fn real_ureq_installs_bundle_from_local_http_server() {
    let document = fixture_bundle_json();
    let bundle_gz = gzip(document.as_bytes());
    let manifest = format!(
        r#"{{"version":"16.21.6","file":"aramgg-16.21.6.json.gz","sha256":"{}","bytes":{},"minIntervalHours":36,"counts":{{"definitions":8,"globalStats":8,"matrices":2}}}}"#,
        sha256_hex(&bundle_gz),
        bundle_gz.len()
    );
    let (base_url, server) = spawn_bundle_server(manifest, bundle_gz.clone());

    let root = temp_root("install");
    let paths = BusinessPaths::new(&root);
    paths.init().expect("init layout");
    let store = BundleStore::new(paths.hextech_bundle_dir());
    let service = HextechService::new(
        store.clone(),
        UreqTransport::new(),
        Arc::new(SystemClock),
        BundleConfig::new(format!("{base_url}/aramgg")),
    );
    let result = service.check(true);
    assert!(result.updated, "error={:?}", result.error);
    assert!(result.downloaded);
    assert_eq!(result.status.local_version.as_deref(), Some("16.21.6"));
    assert_eq!(result.status.definitions, 8);
    assert_eq!(result.status.global_stats, 8);
    assert_eq!(result.status.matrices, 2);
    assert_eq!(result.status.bytes, bundle_gz.len() as u64);
    server.join().ok();

    // 安装结果可离线重载
    let loaded = store.load().expect("reload");
    assert_eq!(loaded.bundle.version, "16.21.6");
    assert_eq!(loaded.bundle.counts().matrices, 2);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn real_ureq_reports_connection_failure_against_closed_port() {
    // 拿一个刚释放的本地端口（大概率无人监听），验证真实传输层的连接失败分类。
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("addr");
    drop(listener);
    let root = temp_root("closed");
    let paths = BusinessPaths::new(&root);
    paths.init().expect("init layout");
    let service = HextechService::new(
        BundleStore::new(paths.hextech_bundle_dir()),
        UreqTransport::new(),
        Arc::new(SystemClock),
        BundleConfig::new(format!("http://{address}/aramgg")),
    );
    let result = service.check(true);
    assert!(!result.updated);
    assert!(result.error.is_some());
    assert!(!result.stale, "没有本地缓存时不应标记 stale");
    assert_eq!(
        service.snapshot().source,
        rp_business::hextech::SnapshotSource::Missing
    );
    fs::remove_dir_all(&root).ok();
}
