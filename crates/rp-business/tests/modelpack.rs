//! 模型包 manifest / pack 目录只读校验的离线集成测试（不下载、不解析模型文件）。
//!
//! 1. 分发 manifest：严格解析 → 校验 pack 目录（缺失/大小/哈希/额外文件）；
//! 2. 内置 pack manifest：版本要求 + active.json 一致性 + SHA256SUMS 交叉核对；
//! 3. 可选真机只读校验：设置 `RANKPEEK_MODELPACK_DIR` 指向真实 pack 目录
//!    （如旧安装包 `resources/public/hextech-model-pack`）后校验其 manifest.json。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use rp_business::modelpack::{
    check_pack, compare_active, compare_semver_3, cross_check_sums, verify_pack_dir,
    ActivePackState, AnyPackManifest, BaselineSums, ModelPackFile, ModelPackManifest,
    PackVerifyOptions, VersionRelation, BASELINE_SUMS_FORMAT, MODEL_MANIFEST_FORMAT,
};

fn temp_root(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("rp-biz-modelpack-it-{tag}-{unique}"));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn model_file(path: &str, bytes: &[u8]) -> ModelPackFile {
    ModelPackFile {
        path: path.to_string(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
        kind: Some("equipment".to_string()),
    }
}

struct FixturePack {
    root: PathBuf,
    files: Vec<ModelPackFile>,
}

impl FixturePack {
    fn new(tag: &str) -> Self {
        let root = temp_root(tag).join("16.22-20261108.1");
        fs::create_dir_all(&root).expect("mkdir pack");
        let entries = [
            ("model-item.pack", b"model-item-bytes".as_slice()),
            ("tables.bin", b"tables-bytes".as_slice()),
            ("equipment-stage-mix.json", b"{\"a\":1}".as_slice()),
        ];
        let mut files = Vec::new();
        for (path, bytes) in entries {
            fs::write(root.join(path), bytes).expect("write pack file");
            files.push(model_file(path, bytes));
        }
        fs::write(root.join("manifest.json"), b"{}").expect("write manifest");
        fs::write(root.join("pack.meta.json"), b"{}").expect("write meta");
        Self { root, files }
    }

    fn distribution_manifest(&self) -> ModelPackManifest {
        ModelPackManifest {
            format: MODEL_MANIFEST_FORMAT.to_string(),
            version: 20261108,
            pack_id: "16.22-20261108.1".to_string(),
            published_at: Some("2026-11-08T21:00:00+08:00".to_string()),
            min_app_version: Some("1.6.1".to_string()),
            channel: Some("stable".to_string()),
            rollout_percent: Some(100.0),
            base_url: "https://dl.example.invalid/model/16.22-20261108.1/".to_string(),
            files: self.files.clone(),
            ocr: Vec::new(),
        }
    }

    fn bundled_manifest(&self) -> serde_json::Value {
        serde_json::json!({
            "model_version": "1.5.0-16.22-20261108",
            "app_min_version": ">=1.5.0",
            "format_version": 1,
            "kind": 1,
            "files": self.files,
        })
    }

    fn sums(&self) -> BaselineSums {
        let mut files = self.files.clone();
        files.push(model_file("manifest.json", b"{}"));
        files.push(model_file("pack.meta.json", b"{}"));
        BaselineSums {
            format: BASELINE_SUMS_FORMAT.to_string(),
            pack_version: Some("1.5.0-16.22-20261108".to_string()),
            files,
        }
    }
}

impl Drop for FixturePack {
    fn drop(&mut self) {
        if let Some(parent) = self.root.parent() {
            fs::remove_dir_all(parent).ok();
        }
    }
}

#[test]
fn distribution_manifest_verifies_pack_dir() {
    let fixture = FixturePack::new("distribution");
    let manifest = fixture.distribution_manifest();
    let raw = serde_json::to_string(&manifest).expect("serialize manifest");
    let parsed = AnyPackManifest::parse(&raw).expect("parse manifest");
    assert_eq!(parsed.version_label(), "20261108");
    assert_eq!(parsed.files().len(), 3);

    let report = check_pack(
        &parsed,
        &fixture.root,
        None,
        None,
        Some("1.6.1"),
        Some("install-1"),
        &PackVerifyOptions::default(),
    )
    .expect("check");
    assert!(report.ok, "report={report:?}");
    assert_eq!(report.manifest_kind, "distribution");
    assert_eq!(report.pack_id.as_deref(), Some("16.22-20261108.1"));
    assert_eq!(report.app_version_ok, Some(true));
    assert_eq!(report.rollout_included, Some(true));
    assert_eq!(report.verification.checked, 3);

    // App 版本过低 → 不通过
    let report = check_pack(
        &parsed,
        &fixture.root,
        None,
        None,
        Some("1.5.0"),
        None,
        &PackVerifyOptions::default(),
    )
    .expect("check app version");
    assert!(!report.ok);
    assert_eq!(report.app_version_ok, Some(false));

    // 同长度篡改 → 哈希不符
    fs::write(fixture.root.join("tables.bin"), b"TABLES-BYTES").expect("tamper");
    let report = verify_pack_dir(&fixture.files, &fixture.root, &PackVerifyOptions::default())
        .expect("verify");
    assert!(!report.ok);
    assert_eq!(report.hash_mismatch, vec!["tables.bin"]);
    fs::write(fixture.root.join("tables.bin"), b"tables-bytes").expect("restore");

    // 缺失
    fs::remove_file(fixture.root.join("model-item.pack")).expect("remove");
    let report = verify_pack_dir(&fixture.files, &fixture.root, &PackVerifyOptions::default())
        .expect("verify");
    assert!(!report.ok);
    assert_eq!(report.missing, vec!["model-item.pack"]);
    fs::write(fixture.root.join("model-item.pack"), b"model-item-bytes").expect("restore");
}

#[test]
fn bundled_manifest_active_and_sums() {
    let fixture = FixturePack::new("bundled");
    let raw = serde_json::to_string(&fixture.bundled_manifest()).expect("serialize bundled");
    let manifest = AnyPackManifest::parse(&raw).expect("parse bundled");
    let report = check_pack(
        &manifest,
        &fixture.root,
        None,
        Some(&fixture.sums()),
        Some("1.5.0"),
        None,
        &PackVerifyOptions::default(),
    )
    .expect("check bundled");
    assert!(report.ok, "report={report:?}");
    assert_eq!(report.manifest_kind, "bundled");
    assert_eq!(report.version, "1.5.0-16.22-20261108");
    assert_eq!(report.required_app_version.as_deref(), Some("1.5.0"));
    assert_eq!(report.app_version_ok, Some(true));
    let sums = report.sums.expect("sums");
    assert!(sums.ok);
    assert_eq!(sums.checked, 3);
    assert_eq!(sums.extra_in_sums.len(), 2);

    // active.json：同版本一致 / 更旧 / 更新
    let distribution = fixture.distribution_manifest();
    let active = ActivePackState {
        version: distribution.version,
        pack_id: distribution.pack_id.clone(),
        files: distribution.files.clone(),
        activated_at: Some("2026-11-09T06:32:40Z".to_string()),
    };
    let comparison = compare_active(&distribution, &active);
    assert_eq!(comparison.relation, VersionRelation::UpToDate);
    assert!(comparison.pack_id_matches && comparison.files_match);
    let older = ActivePackState {
        version: distribution.version - 1,
        ..active.clone()
    };
    assert_eq!(
        compare_active(&distribution, &older).relation,
        VersionRelation::Newer
    );
    let newer = ActivePackState {
        version: distribution.version + 1,
        ..active
    };
    assert_eq!(
        compare_active(&distribution, &newer).relation,
        VersionRelation::Older
    );

    // SHA256SUMS 篡改 → 交叉核对失败
    let mut tampered = fixture.sums();
    tampered.files[0].sha256 = "0".repeat(64);
    let check = cross_check_sums(&fixture.files, &tampered);
    assert!(!check.ok);
    assert_eq!(check.mismatches, vec![fixture.files[0].path.clone()]);
}

#[test]
fn semver_three_segment_comparison() {
    assert_eq!(
        compare_semver_3("1.6.1", "1.6.1"),
        std::cmp::Ordering::Equal
    );
    assert_eq!(
        compare_semver_3("1.6.2", "1.6.1"),
        std::cmp::Ordering::Greater
    );
    assert_eq!(compare_semver_3("1.5.0", "1.6.0"), std::cmp::Ordering::Less);
    assert_eq!(
        compare_semver_3("1.6.1-beta", "1.6.1"),
        std::cmp::Ordering::Less
    );
}

/// 可选真机只读校验：`RANKPEEK_MODELPACK_DIR` 指向真实 pack 目录（含 manifest.json）。
#[test]
fn real_modelpack_is_verified_when_env_set() {
    let Ok(dir) = std::env::var("RANKPEEK_MODELPACK_DIR") else {
        eprintln!("skip: RANKPEEK_MODELPACK_DIR 未设置");
        return;
    };
    let dir = PathBuf::from(dir);
    let manifest_path = dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path).expect("read real manifest");
    let manifest = AnyPackManifest::parse(&raw).expect("parse real manifest");
    let options = PackVerifyOptions::default();
    let report = check_pack(&manifest, &dir, None, None, None, None, &options)
        .expect("check real modelpack");
    assert!(report.ok, "report={report:?}");
    assert!(report.verification.checked > 0);
    let sums_path = dir.join("SHA256SUMS.json");
    let sums_check = if sums_path.is_file() {
        let sums = BaselineSums::parse(&fs::read_to_string(&sums_path).expect("read sums"))
            .expect("parse sums");
        Some(cross_check_sums(manifest.files(), &sums))
    } else {
        None
    };
    if let Some(sums_check) = &sums_check {
        assert!(sums_check.ok, "sums={sums_check:?}");
    }
    eprintln!(
        "real modelpack: kind={} version={} files={} sumsChecked={:?}",
        report.manifest_kind,
        report.version,
        report.verification.checked,
        sums_check.map(|check| check.checked)
    );
}

#[test]
fn real_modelpack_dir_helper_is_usable() {
    // 保证 Path 相关辅助函数在无真实数据时也可调用（避免 dead code/误用）
    let base = temp_root("helper");
    let path = rp_business::modelpack::pack_dir(&base, "pack-1");
    assert!(path.ends_with(Path::new("pack-1")));
    fs::remove_dir_all(&base).ok();
}
