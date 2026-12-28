//! Bounded, resumable download for trusted v2 assets. Never run partial files.
use base64::Engine;
use sha2::{Digest, Sha512};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::Duration,
};

pub fn verified(path: &Path, size: u64, digest: &str) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    if file.metadata().map(|m| m.len()).ok() != Some(size) {
        return false;
    }
    let mut hash = Sha512::new();
    io::copy(&mut file, &mut hash).ok() == Some(size)
        && base64::engine::general_purpose::STANDARD.encode(hash.finalize()) == digest
}

fn append_response(status: u16, range: Option<&str>, offset: u64, size: u64) -> Option<bool> {
    match status {
        200 => Some(false),
        206 if offset > 0
            && offset < size
            && range == Some(format!("bytes {offset}-{}/{size}", size - 1).as_str()) =>
        {
            Some(true)
        }
        _ => None,
    }
}

pub fn download(urls: &[String], path: &Path, size: u64, digest: &str) -> Result<(), String> {
    if size == 0
        || size > super::update::DEFAULT_MAX_INSTALLER_BYTES as u64
        || base64::engine::general_purpose::STANDARD
            .decode(digest)
            .map(|s| s.len())
            .ok()
            != Some(64)
    {
        return Err("文件大小或校验码无效".into());
    }
    if verified(path, size, digest) {
        return Ok(());
    }
    let part = path.with_extension(format!(
        "{}.part",
        path.extension().unwrap_or_default().to_string_lossy()
    ));
    let tls = ureq::native_tls::TlsConnector::new().map_err(|_| "无法建立安全连接")?;
    let agent = ureq::AgentBuilder::new()
        .tls_connector(std::sync::Arc::new(tls))
        .redirects(0)
        .build();
    for url in urls {
        let mut offset = part.metadata().map(|m| m.len()).unwrap_or(0);
        if offset >= size {
            offset = 0;
        }
        let mut req = agent
            .get(url)
            .set("Accept-Encoding", "identity")
            .timeout(Duration::from_secs(180));
        if offset > 0 {
            req = req.set("Range", &format!("bytes={offset}-"));
        }
        let Ok(response) = req.call() else { continue };
        let Some(append) = append_response(
            response.status(),
            response.header("Content-Range"),
            offset,
            size,
        ) else {
            continue;
        };
        let remaining = if append { size - offset } else { size };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(&part)
            .map_err(|_| "无法写入下载目录")?;
        let copied = io::copy(&mut response.into_reader().take(remaining + 1), &mut file);
        drop(file);
        if copied.ok() != Some(remaining) {
            continue;
        }
        if !verified(&part, size, digest) {
            let _ = fs::remove_file(&part);
            continue;
        }
        return fs::rename(&part, path).map_err(|_| "无法保存已校验文件".into());
    }
    Err("下载中断或校验失败，请重试".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_requires_exact_range_or_full_restart() {
        assert_eq!(append_response(200, None, 5, 10), Some(false));
        assert_eq!(
            append_response(206, Some("bytes 5-9/10"), 5, 10),
            Some(true)
        );
        assert_eq!(append_response(206, Some("bytes 0-9/10"), 5, 10), None);
        assert_eq!(append_response(206, Some("bytes 5-9/11"), 5, 10), None);
        assert_eq!(append_response(302, None, 5, 10), None);
    }
    #[test]
    fn truncated_stream_resumes_and_corrupt_content_is_rejected() {
        use std::io::Write;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/test", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for (index, response) in [
                "200 OK\r\nContent-Length: 6\r\n\r\nabc",
                "206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\n\r\ndef",
                "200 OK\r\nContent-Length: 6\r\n\r\nabcdef",
            ]
            .iter()
            .enumerate()
            {
                let (mut stream, _) = server.accept().unwrap();
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    headers.push(byte[0]);
                }
                assert_eq!(
                    String::from_utf8_lossy(&headers)
                        .to_lowercase()
                        .contains("range: bytes=3-"),
                    index == 1
                );
                write!(stream, "HTTP/1.1 {response}").unwrap();
            }
        });
        let path = std::env::temp_dir().join(format!("rp-resume-{}.bin", std::process::id()));
        let hash =
            |data: &[u8]| base64::engine::general_purpose::STANDARD.encode(Sha512::digest(data));
        download(&[url.clone(), url.clone()], &path, 6, &hash(b"abcdef")).unwrap();
        assert!(download(&[url], &path, 6, &hash(b"xyzxyz")).is_err());
        assert!(verified(&path, 6, &hash(b"abcdef")));
        fs::remove_file(path).unwrap();
        worker.join().unwrap();
    }
}
