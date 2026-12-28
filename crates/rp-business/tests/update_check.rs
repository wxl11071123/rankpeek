//! 更新检查与下载的离线/回环集成测试（不访问外网、不执行安装）。
//!
//! 覆盖旧版 `updateChecker.ts` 的关键行为：
//! - latest.yml 双源回退（第一源连不上 → 第二源成功）；
//! - 版本比较只升不降；
//! - 下载安装包并按 size/sha512 校验；
//! - 所有源失败时用缓存清单降级并标记 stale。

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use sha2::{Digest, Sha512};

use rp_business::cache::FileCache;
use rp_business::http::mock::MockTransport;
use rp_business::http::{HttpError, UreqTransport};
use rp_business::update::{verify_installer, UpdateChecker, UpdateConfig, MANIFEST_CACHE_KEY};

fn temp_root(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("rp-biz-update-{tag}-{unique}"));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

fn sha512_base64(bytes: &[u8]) -> String {
    let mut hasher = Sha512::new();
    hasher.update(bytes);
    base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
}

/// 最小 HTTP 服务：`/latest.yml` 返回清单，其余路径返回安装包字节；服务 `requests` 个请求。
fn spawn_server(
    manifest: String,
    installer: Vec<u8>,
    requests: usize,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let address = listener.local_addr().expect("addr");
    let base = format!("http://{address}");
    let handle = thread::spawn(move || {
        for stream in listener.incoming().take(requests) {
            let Ok(mut stream) = stream else {
                continue;
            };
            let mut buffer = [0_u8; 8192];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]);
            let payload = if request.contains("/latest.yml") {
                manifest.as_bytes().to_vec()
            } else {
                installer.clone()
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
    (base, handle)
}

fn closed_port_base() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("addr");
    drop(listener);
    format!("http://{address}")
}

fn manifest_for(version: &str, installer: &[u8]) -> String {
    format!(
        "version: {version}\npath: RankPeek Setup {version}.exe\nsha512: {}\nsize: {}\n",
        sha512_base64(installer),
        installer.len()
    )
}

#[test]
fn dual_source_falls_back_to_second_source() {
    let installer = b"installer-bytes".to_vec();
    let manifest = manifest_for("1.6.1", &installer);
    let (base, server) = spawn_server(manifest, installer.clone(), 1);
    let config = UpdateConfig::new([
        format!("{}/latest.yml", closed_port_base()),
        format!("{base}/latest.yml"),
    ])
    .with_download_base(&base);
    let checker = UpdateChecker::new(UreqTransport::new(), config);
    let outcome = checker.check("1.6.0");
    server.join().ok();
    assert!(outcome.configured);
    assert_eq!(outcome.sources_tried, 2);
    assert_eq!(outcome.errors.len(), 1, "errors={:?}", outcome.errors);
    assert!(!outcome.stale);
    assert_eq!(outcome.remote_version.as_deref(), Some("1.6.1"));
    let update = outcome.update.expect("update");
    assert_eq!(update.version, "1.6.1");
    assert_eq!(update.url, format!("{base}/RankPeek%20Setup%201.6.1.exe"));
    assert_eq!(update.size, Some(installer.len() as u64));
    assert!(update.sha512.is_some());
}

#[test]
fn download_verifies_sha512_and_size() {
    let installer = b"fake-installer-bytes-for-offline-test".to_vec();
    let manifest = manifest_for("1.6.1", &installer);
    let (base, server) = spawn_server(manifest, installer.clone(), 2);
    let config = UpdateConfig::new([format!("{base}/latest.yml")]).with_download_base(&base);
    let checker = UpdateChecker::new(UreqTransport::new(), config);
    let outcome = checker.check("1.6.0");
    let update = outcome.update.expect("update");
    let root = temp_root("download");
    let path = root.join("cache").join("updates").join("installer.exe");
    let report = checker.download_to(&update, &path).expect("download");
    server.join().ok();
    assert_eq!(report.bytes, installer.len());
    assert!(report.size_verified);
    assert!(report.sha512_verified);
    assert_eq!(fs::read(&path).expect("read downloaded"), installer);
    assert!(!root
        .join("cache")
        .join("updates")
        .join(".installer.exe.tmp")
        .exists());

    // 校验函数本身：内容被篡改必须报错（同长度）
    let mut tampered = installer.clone();
    tampered[0] ^= 0xff;
    let error = verify_installer(&update, &tampered).expect_err("tampered");
    assert!(matches!(
        error,
        rp_business::update::UpdateError::Integrity(_)
    ));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn no_update_when_remote_version_is_not_newer() {
    let installer = b"x".to_vec();
    let manifest = manifest_for("1.6.1", &installer);
    let (base, server) = spawn_server(manifest, installer.clone(), 1);
    let checker = UpdateChecker::new(
        UreqTransport::new(),
        UpdateConfig::new([format!("{base}/latest.yml")]),
    );
    let outcome = checker.check("1.6.1");
    server.join().ok();
    assert_eq!(outcome.remote_version.as_deref(), Some("1.6.1"));
    assert!(outcome.update.is_none());
    assert!(!outcome.stale);

    // 当前版本更高（只升不降）
    let (base, server) = spawn_server(manifest_for("1.6.1", &installer), installer, 1);
    let checker = UpdateChecker::new(
        UreqTransport::new(),
        UpdateConfig::new([format!("{base}/latest.yml")]),
    );
    let outcome = checker.check("1.7.0");
    server.join().ok();
    assert!(outcome.update.is_none());
}

#[test]
fn offline_falls_back_to_cached_manifest_marked_stale() {
    let root = temp_root("cache");
    let cache = FileCache::new(root.join("cache"));
    let manifest = manifest_for("1.6.1", b"installer");
    // 第一次：网络成功，写入缓存
    let online = UpdateChecker::new(
        MockTransport::new(vec![Ok(rp_business::http::HttpResponse {
            status: 200,
            body: manifest.clone().into_bytes(),
        })]),
        UpdateConfig::new(["https://update.invalid/latest.yml"])
            .with_download_base("https://download.invalid"),
    )
    .with_cache(cache.clone());
    let outcome = online.check("1.6.0");
    assert!(outcome.update.is_some());
    assert!(cache
        .get(MANIFEST_CACHE_KEY, 0)
        .expect("cache get")
        .is_some());

    // 第二次：网络全挂，用缓存清单降级（stale=true）
    let offline = UpdateChecker::new(
        MockTransport::new(vec![
            Err(HttpError::Connect("offline".into())),
            Err(HttpError::Connect("offline".into())),
        ]),
        UpdateConfig::new([
            "https://update.invalid/a.yml",
            "https://update.invalid/b.yml",
        ])
        .with_download_base("https://download.invalid"),
    )
    .with_cache(cache);
    let outcome = offline.check("1.6.0");
    assert!(outcome.stale);
    assert_eq!(outcome.sources_tried, 2);
    assert_eq!(outcome.remote_version.as_deref(), Some("1.6.1"));
    assert_eq!(outcome.update.expect("cached update").version, "1.6.1");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn all_sources_fail_without_cache_returns_errors() {
    let checker = UpdateChecker::new(
        MockTransport::new(vec![
            Err(HttpError::Connect("offline".into())),
            Ok(rp_business::http::HttpResponse {
                status: 500,
                body: Vec::new(),
            }),
        ]),
        UpdateConfig::new([
            "https://update.invalid/a.yml",
            "https://update.invalid/b.yml",
        ]),
    );
    let outcome = checker.check("1.6.0");
    assert!(outcome.configured);
    assert_eq!(outcome.sources_tried, 2);
    assert!(outcome.update.is_none());
    assert!(!outcome.stale);
    assert_eq!(outcome.errors.len(), 2);
}

#[test]
fn unconfigured_checker_reports_error_without_requests() {
    let checker = UpdateChecker::new(MockTransport::default(), UpdateConfig::default());
    let outcome = checker.check("1.6.0");
    assert!(!outcome.configured);
    assert_eq!(outcome.sources_tried, 0);
    assert_eq!(outcome.errors.len(), 1);
    assert!(!checker.configured());
}
