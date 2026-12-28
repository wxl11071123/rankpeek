//! RankPeek public Worker endpoints. Never include player or credential data in feedback.
use rp_business::http::{HttpError, HttpRequest, HttpTransport};
use rp_business::update::{UpdateConfig, UpdateInfo};
use std::time::Duration;

pub const API: &str = match option_env!("RANKPEEK_API") {
    Some(value) => value,
    None => "https://api.example.invalid",
};
pub const CDN: &str = match option_env!("RANKPEEK_CDN") {
    Some(value) => value,
    None => "https://dl.example.invalid/v2/",
};
pub const MIRROR: &str = match option_env!("RANKPEEK_MIRROR") {
    Some(value) => value,
    None => "https://api.example.invalid/download/v2/",
};
pub const CHANNEL: &str = "stable-v2";

pub fn update_config() -> UpdateConfig {
    UpdateConfig::new([format!("{CDN}latest.yml"), format!("{MIRROR}latest.yml")])
        .with_download_base(CDN)
}

pub fn can_download(info: &UpdateInfo) -> bool {
    let parts: Vec<_> = info.version.split('.').collect();
    let name = format!("RankPeek-Setup-{}.exe", info.version);
    !crate::storage_bootstrap::is_portable()
        && parts.len() == 3
        && parts[0] == "2"
        && parts
            .iter()
            .all(|s| !s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit()))
        && info
            .sha512
            .as_ref()
            .is_some_and(|s| s.len() == 88 && s.ends_with("=="))
        && info
            .size
            .is_some_and(|n| n > 0 && n <= rp_business::update::DEFAULT_MAX_INSTALLER_BYTES as u64)
        && std::iter::once(&info.url).chain(&info.mirrors).all(|url| {
            [CDN, MIRROR]
                .iter()
                .any(|base| url == &format!("{base}{name}"))
        })
}

pub fn download(info: UpdateInfo) -> Result<std::path::PathBuf, String> {
    if !can_download(&info) {
        return Err("安装包来源或校验信息不完整".into());
    }
    let directory = crate::settings_store::ui_data_root().join("updates");
    std::fs::create_dir_all(&directory).map_err(|_| "无法创建更新目录")?;
    let path = directory.join(format!("RankPeek-Setup-{}.exe", info.version));
    let mut urls = vec![info.url];
    for url in info.mirrors {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    rp_business::transfer::download(
        &urls,
        &path,
        info.size.unwrap(),
        info.sha512.as_deref().unwrap(),
    )?;
    Ok(path)
}

// Keep the installer locked against replacement while verifying and launching it.
pub fn install(info: &UpdateInfo, file: &std::path::Path) -> Result<(), String> {
    if !can_download(info) {
        return Err("无效的安装包".into());
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1);
    }
    let _guard = opts.open(file).map_err(|_| "安装包已移动或不可读")?;
    if !rp_business::transfer::verified(file, info.size.unwrap(), info.sha512.as_deref().unwrap()) {
        return Err("文件已变化，请重新下载".into());
    }
    // Interactive NSIS remembers the install directory via HKCU. Never silently install.
    std::process::Command::new(file)
        .spawn()
        .map_err(|_| "启动安装程序失败")?;
    Ok(())
}

fn installation_id() -> Result<String, String> {
    use std::hash::{BuildHasher, RandomState};
    let dir = crate::settings_store::ui_data_root();
    let path = dir.join("feedback-id");
    if let Ok(value) = std::fs::read_to_string(&path) {
        if value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(value);
        }
    }
    // Per-profile pseudonym for rate limiting. No hardware or account identifiers.
    let id = format!(
        "{:016x}{:016x}",
        RandomState::new().hash_one(0u8),
        RandomState::new().hash_one(1u8)
    );
    std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(path, &id))
        .map_err(|_| "无法保存反馈标识")?;
    Ok(id)
}

pub fn submit(message: &str, contact: &str) -> Result<(), String> {
    send(
        &rp_business::http::UreqTransport::new(),
        message,
        contact,
        &installation_id()?,
    )
}

fn send(http: &impl HttpTransport, message: &str, contact: &str, id: &str) -> Result<(), String> {
    let message = message.trim();
    let contact = contact.trim();
    if message.chars().count() < 3
        || message.encode_utf16().count() > 2000
        || contact.encode_utf16().count() > 180
    {
        return Err("反馈需 3–2000 字，联系方式最多 180 字".into());
    }
    let payload = serde_json::json!({
        "installationId": id, "category":"other", "message":message, "contact":contact,
        "platform":"win32", "locale":"zh-CN", "appVersion":crate::pages::settings::PRODUCT_VERSION
    });
    let req = HttpRequest::get(format!("{API}/app/feedback"))
        .with_timeout(Duration::from_secs(12))
        .with_max_body_bytes(65536);
    let response = http
        .post(&req, payload.to_string().as_bytes(), "application/json")
        .map_err(|err| match err {
            HttpError::Status { status: 429, .. } => "发送过于频繁，请稍后再试",
            _ => "未确认送达，请检查网络后重试",
        })?;
    let data: serde_json::Value =
        serde_json::from_slice(&response.body).map_err(|_| "服务响应异常，未确认送达")?;
    if !(200..300).contains(&response.status)
        || data["success"] != true
        || data["data"]["id"].as_str().unwrap_or_default().is_empty()
    {
        return Err("未确认送达，请稍后再试".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rp_business::http::{mock::MockTransport, HttpResponse};
    #[test]
    fn feedback_only_explicit_fields() {
        let mock = MockTransport::new(vec![Ok(HttpResponse {
            status: 201,
            body: br#"{"success":true,"data":{"id":"ok","notificationQueued":false}}"#.to_vec(),
        })]);
        send(&mock, " 测试消息 ", " abc ", "anonymous").unwrap();
        let posts = mock.posts();
        assert_eq!(posts[0].request.url, format!("{API}/app/feedback"));
        let j = posts[0].json();
        assert_eq!(j["message"], "测试消息");
        assert_eq!(j["contact"], "abc");
        assert_eq!(j.as_object().unwrap().len(), 7);
        assert!(j.get("logs").is_none());
    }
    #[test]
    fn feedback_rejects_bad_input_and_requires_receipt() {
        let mock = MockTransport::new(vec![
            Ok(HttpResponse {
                status: 200,
                body: br#"{"success":true}"#.to_vec(),
            }),
            Err(HttpError::Status {
                status: 429,
                url: String::new(),
            }),
        ]);
        assert!(send(&mock, "短", "", "id").is_err());
        assert!(send(&mock, &"字".repeat(2001), "", "id").is_err());
        assert!(send(&mock, "正常消息", &"a".repeat(181), "id").is_err());
        assert_eq!(mock.post_count(), 0);
        assert!(send(&mock, "正常消息", "", "id").is_err());
        assert!(send(&mock, "正常消息", "", "id")
            .unwrap_err()
            .contains("频繁"));
        assert_eq!(mock.post_count(), 2);
    }
    #[test]
    fn mirror_or_missing_digest_disables_download() {
        let mut info = UpdateInfo {
            version: "2.0.1".into(),
            url: format!("{CDN}RankPeek-Setup-2.0.1.exe"),
            mirrors: vec![],
            size: Some(50),
            sha512: None,
        };
        assert!(!can_download(&info));
        info.sha512 = Some(format!("{}==", "A".repeat(86)));
        assert_eq!(
            can_download(&info),
            !crate::storage_bootstrap::is_portable()
        );
        info.mirrors
            .push("https://dl.example.invalid/RankPeek-Setup-2.0.1.exe".into());
        assert!(!can_download(&info));
        info.mirrors.clear();
        info.mirrors.push("https://other.invalid/app.exe".into());
        assert!(!can_download(&info));
    }
}

#[cfg(test)]
#[test]
#[ignore = "read-only check of public Worker and release feed"]
fn public_read_only() {
    use rp_business::http::UreqTransport;
    use rp_business::legacy_frontend::announcements::{
        AnnouncementCenter, AnnouncementConfig, AnnouncementStateStore,
    };
    let mut config = AnnouncementConfig::default().with_base_url(API);
    config.query.version = crate::pages::settings::PRODUCT_VERSION.into();
    config.query.channel = CHANNEL.into();
    let center = AnnouncementCenter::new(
        UreqTransport::new(),
        config,
        AnnouncementStateStore::new(
            std::env::temp_dir().join(format!("rp-public-test-{}.json", std::process::id())),
        ),
        std::sync::Arc::new(rp_business::time::SystemClock),
    );
    let snapshot = center.refresh();
    println!(
        "active {}, errors {:?}",
        snapshot.active.len(),
        snapshot.errors
    );
    let checker = rp_business::update::UpdateChecker::new(UreqTransport::new(), update_config());
    let result = checker.check(crate::pages::settings::PRODUCT_VERSION);
    println!(
        "remote {:?}, tried {}, errors {:?}",
        result.remote_version, result.sources_tried, result.errors
    );
    assert!(snapshot.errors.is_empty());
    assert!(result.remote_version.is_some());
}
