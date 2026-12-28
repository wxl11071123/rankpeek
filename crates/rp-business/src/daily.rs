//! Anonymous active installations. No player identity, permanent ID, performance
//! samples or hardware attributes are sent. The server deduplicates by UTC day.
use sha2::{Digest, Sha256};
use std::{fs, path::Path, time::Duration};

fn key(seed: &str, day: &str) -> String {
    format!("{:x}", Sha256::digest(format!("{seed}|{day}").as_bytes()))
}

fn daily_token(root: &Path, day: &str) -> std::io::Result<String> {
    fs::create_dir_all(root)?;
    let path = root.join("daily-active");
    if let Ok(saved) = fs::read_to_string(&path) {
        if let Some((date, k)) = saved.split_once(' ') {
            if date == day && k.len() == 64 && k.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Ok(k.to_owned());
            }
        }
    }
    // Rotate the local random material every day as well. Only the daily token persists.
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| std::io::Error::other("random unavailable"))?;
    let seed = u128::from_le_bytes(bytes);
    let token = key(&format!("{seed:032x}"), day);
    let tmp = root.join(format!(".active-{seed:032x}.tmp"));
    fs::write(&tmp, format!("{day} {token}"))?;
    fs::rename(tmp, path)?;
    Ok(token)
}

pub fn start(root: &Path, version: &'static str) {
    if std::env::var_os("RANKPEEK_OFFLINE").is_some()
        || std::env::var("RANKPEEK_DAILY_ACTIVE").as_deref() == Ok("0")
    {
        return;
    }
    // Public builds have no telemetry endpoint unless supplied at compile time.
    let Some(endpoint) = option_env!("RANKPEEK_DAILY_URL") else {
        return;
    };
    let root = root.to_owned();
    let _ = std::thread::Builder::new()
        .name("daily-active".into())
        .spawn(move || {
            let day = crate::time::format_utc_date(rp_core::now_unix_ms() as i64);
            let Ok(token) = daily_token(&root, &day) else {
                return;
            };
            let Ok(tls) = ureq::native_tls::TlsConnector::new() else {
                return;
            };
            let agent = ureq::AgentBuilder::new()
                .tls_connector(std::sync::Arc::new(tls))
                .redirects(0)
                .timeout(Duration::from_secs(6))
                .build();
            let _ = agent
                .get(endpoint)
                .query("d", &day)
                .query("k", &token)
                .query("v", version)
                .call();
        });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotates_at_utc_midnight_and_deduplicates_restarts() {
        let dir = std::env::temp_dir().join(format!("rp-active-{}", std::process::id()));
        let a = daily_token(&dir, "2026-12-25").unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(a, daily_token(&dir, "2026-12-25").unwrap());
        assert_ne!(a, daily_token(&dir, "2026-12-26").unwrap());
        let _ = fs::remove_dir_all(dir);
    }
}
