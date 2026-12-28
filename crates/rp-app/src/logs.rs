//! 用户数据目录日志：界面诊断信息写文件，不显示在界面上。
//!
//! 路径：<新用户数据目录>/logs/rankpeek-ui.log（旧数据目录只读）。

use std::io::Write;

/// 追加一行日志（时间戳为 UTC ISO8601；失败静默）。
pub fn log(message: impl AsRef<str>) {
    let root = if crate::storage_bootstrap::is_portable() {
        // A secondary process can activate the first window before it owns a session.
        // Never fall back to an inherited or installed profile in that process.
        let Some(root) = crate::portable_session::ui_root() else {
            return;
        };
        root.join("logs")
    } else {
        crate::settings_store::ui_data_root().join("logs")
    };
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    let path = root.join("rankpeek-ui.log");
    if path.metadata().is_ok_and(|m| m.len() >= 2 * 1024 * 1024) {
        let _ = std::fs::rename(&path, root.join("rankpeek-ui.previous.log"));
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let timestamp = rp_business::time::format_iso8601_utc(rp_core::now_unix_ms() as i64);
    let _ = writeln!(file, "{timestamp} {}", message.as_ref());
}

#[cfg(test)]
mod tests {
    #[test]
    fn portable_logs_require_own_session() {
        // Run in a child so environment overrides and session state stay process-local.
        const CHILD: &str = "RP_TEST_PORTABLE_LOG_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let profile = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "logs::tests::portable_logs_require_own_session"])
                .env(CHILD, "1")
                .env("RANKPEEK_PORTABLE", "1")
                .env("LOCALAPPDATA", profile.path())
                .env(
                    "RANKPEEK_UI_DATA_ROOT",
                    profile.path().join("RankPeek-Rust"),
                )
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(!profile.path().join("RankPeek-Rust").exists());
            return;
        }

        let profile = crate::settings_store::ui_data_root();
        super::log("duplicate launch");
        assert!(!profile.exists(), "logged before owning a portable session");

        let base = tempfile::tempdir().unwrap();
        let session = crate::portable_session::session(base.path()).unwrap();
        crate::portable_session::configure(&session);
        super::log("session ready");
        let file = session.path().join("RankPeek-Rust/logs/rankpeek-ui.log");
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("session ready"));
        drop(session);
        assert!(!file.exists());
    }
}
