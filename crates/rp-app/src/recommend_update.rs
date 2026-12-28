//! V2 recommendation snapshots. A running match always uses the same pack.
use crate::cloud::{CDN, MIRROR};
use rp_business::http::{HttpRequest, HttpTransport, UreqTransport};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct FileInfo {
    size: u64,
    sha512: String,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    revision: String,
    catalog: FileInfo,
    data: FileInfo,
}

fn root() -> PathBuf {
    let base = if crate::storage_bootstrap::is_portable() {
        crate::portable_session::base()
    } else {
        crate::settings_store::ui_data_root()
    };
    base.join("recommend-v2")
}

// Read old version-specific snapshots without modifying them. Prefer the
// explicit shared pointer when a patch is the same.
fn select_compatible(base: &Path) -> Option<PathBuf> {
    let bundled = patch_number(&rp_recommend::bundled().catalog.patch)?;
    let mut roots = vec![base.to_owned()];
    if let Ok(entries) = fs::read_dir(base) {
        let mut old: Vec<_> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let nums: Vec<u32> = name
                    .split('.')
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .ok()?;
                (nums.len() == 3 && nums[0] == 2).then(|| (nums, e.path()))
            })
            .collect();
        old.sort_by(|a, b| b.0.cmp(&a.0));
        roots.extend(old.into_iter().map(|(_, p)| p));
    }
    let mut valid: Vec<_> = roots
        .iter()
        .filter_map(|root| {
            let dir = selected_dir(root)?;
            let cat: rp_recommend::Catalog =
                serde_json::from_slice(&fs::read(dir.join("catalog.json")).ok()?).ok()?;
            let patch = patch_number(&cat.patch)?;
            (patch >= bundled).then_some((patch, dir))
        })
        .collect();
    valid.sort_by(|a, b| b.0.cmp(&a.0));
    valid
        .into_iter()
        .map(|(_, d)| d)
        .find(|dir| rp_recommend::validate(dir).is_ok())
}

fn valid_revision(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

// Set before creating threads. Overlay children inherit the same pinned snapshot.
pub fn select_at_startup() {
    if std::env::var_os("RANKPEEK_RECOMMEND_DIR").is_some()
        || std::env::var_os("RANKPEEK_PACK_PINNED").is_some()
    {
        return;
    }
    std::env::set_var("RANKPEEK_PACK_PINNED", "1");
    if let Some(dir) = select_compatible(&root()) {
        std::env::set_var("RANKPEEK_RECOMMEND_DIR", dir);
    }
}

fn selected_dir(root: &Path) -> Option<PathBuf> {
    let key = fs::read_to_string(root.join("active")).ok()?;
    if !valid_revision(&key) {
        return None;
    }
    let dir = root.join(&key);
    let bytes = fs::read(dir.join("catalog.json")).ok()?;
    if rp_recommend::catalog_id(&bytes) != key {
        return None;
    }
    Some(dir)
}

fn patch_number(value: &str) -> Option<(u32, u32)> {
    let (major, minor) = value.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn stage(
    root: &Path,
    m: &Manifest,
    fetch: impl Fn(&[String], &Path, u64, &str) -> Result<(), String>,
) -> Result<String, String> {
    if m.schema != 1
        || !valid_revision(&m.revision)
        || m.catalog.size > 512 * 1024
        || m.data.size > 128 * 1024 * 1024
    {
        return Err("海斗数据清单无效".into());
    }
    let dir = root.join(&m.revision);
    fs::create_dir_all(&dir).map_err(|_| "无法创建海斗数据目录")?;
    for (name, meta) in [("catalog.json", &m.catalog), ("lean.rph", &m.data)] {
        let urls = [CDN, MIRROR].map(|base| format!("{base}packs/{}/{name}", m.revision));
        fetch(&urls, &dir.join(name), meta.size, &meta.sha512)?;
        if name == "catalog.json" {
            let raw = fs::read(dir.join(name)).map_err(|_| "无法读取目录文件")?;
            if rp_recommend::catalog_id(&raw) != m.revision {
                return Err("海斗数据版本不匹配".into());
            }
            let cat: rp_recommend::Catalog =
                serde_json::from_slice(&raw).map_err(|_| "海斗数据目录无效")?;
            if patch_number(&cat.patch).ok_or("海斗版本号无效")?
                < patch_number(&rp_recommend::catalog().patch).ok_or("本地版本号无效")?
            {
                return Err("已保留较新的本地数据".into());
            }
        }
    }
    let pack = rp_recommend::validate(&dir)?;
    let tmp = root.join("active.tmp");
    fs::write(&tmp, &m.revision)
        .and_then(|_| fs::rename(tmp, root.join("active")))
        .map_err(|_| "海斗数据启用失败")?;
    Ok(format!("海斗 {} 已校验，重启生效", pack.catalog.patch))
}

pub fn refresh() -> Result<String, String> {
    let http = UreqTransport::new();
    let manifest: Manifest = [CDN, MIRROR]
        .into_iter()
        .find_map(|base| {
            let response = http
                .get(&HttpRequest::get(format!("{base}recommend.json")).with_max_body_bytes(16384))
                .ok()?;
            serde_json::from_slice(&response.body).ok()
        })
        .ok_or("无法检查海斗数据，保留当前版本")?;
    if manifest.revision == rp_recommend::bundled_catalog_id() && selected_dir(&root()).is_none() {
        return Ok("海斗数据已是最新".into());
    }
    stage(&root(), &manifest, rp_business::transfer::download)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "run after scripts/stage-v2.py to verify the real local release tree"]
    fn local_v2_release_round_trip() {
        use rp_business::http::{mock::MockTransport, HttpResponse};
        use rp_business::update::UpdateChecker;
        let feed = std::env::var_os("RANKPEEK_TEST_FEED")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/v2-local/v2")
            });
        let response = HttpResponse {
            status: 200,
            body: fs::read(feed.join("latest.yml")).unwrap(),
        };
        let mock = MockTransport::new(vec![Ok(response.clone()), Ok(response)]);
        let checker = UpdateChecker::new(mock, crate::cloud::update_config());
        let current = checker.check(env!("CARGO_PKG_VERSION"));
        assert_eq!(
            current.remote_version.as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert!(current.update.is_none());
        let next = checker
            .check(concat!(env!("CARGO_PKG_VERSION"), "-beta.1"))
            .update
            .unwrap();
        assert!(crate::cloud::can_download(&next));
        assert_eq!(next.mirrors.len(), 2);
        let installer = feed.join(next.url.strip_prefix(CDN).unwrap());
        assert!(rp_business::transfer::verified(
            &installer,
            next.size.unwrap(),
            next.sha512.as_deref().unwrap()
        ));
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(feed.join("recommend.json")).unwrap()).unwrap();
        let root = std::env::temp_dir().join(format!("rp-feed-{}", std::process::id()));
        stage(&root, &manifest, |urls, dest, n, hash| {
            let path = feed.join(urls[0].strip_prefix(CDN).unwrap());
            assert!(rp_business::transfer::verified(&path, n, hash));
            fs::copy(path, dest).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(selected_dir(&root), Some(root.join(&manifest.revision)));
        let legacy = root.join("2.0.0");
        fs::create_dir_all(&legacy).unwrap();
        for name in ["active", manifest.revision.as_str()] {
            fs::rename(root.join(name), legacy.join(name)).unwrap();
        }
        assert_eq!(
            select_compatible(&root),
            Some(legacy.join(&manifest.revision))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn staging_is_atomic_and_rejects_bad_paths() {
        let root = std::env::temp_dir().join(format!("rp-pack-test-{}", std::process::id()));
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rp-recommend/assets");
        let info = || FileInfo {
            size: 1,
            sha512: String::new(),
        };
        let mut m = Manifest {
            schema: 1,
            revision: rp_recommend::bundled_catalog_id(),
            catalog: info(),
            data: info(),
        };
        stage(&root, &m, |_, dest, _, _| {
            fs::copy(assets.join(dest.file_name().unwrap()), dest).unwrap();
            Ok(())
        })
        .unwrap();
        let initial = selected_dir(&root).unwrap();
        m.revision = "f".repeat(64);
        assert!(stage(&root, &m, |_, _, _, _| Err("interrupted".into())).is_err());
        assert_eq!(selected_dir(&root).unwrap(), initial);
        m.revision = "../outside".into();
        assert!(stage(&root, &m, |_, _, _, _| panic!()).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
