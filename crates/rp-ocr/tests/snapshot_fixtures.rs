//! 快照清单 JSON 数据模型测试（小文件已提交进 git）。

use std::path::{Path, PathBuf};

use rp_ocr::snapshot::{
    BandAffinityManifest, ComboSnapshotHeader, RecommendationDescriptor, TemplateManifest,
};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("snapshot")
}

/// 安装版 recommendation-pack.json（v2 分片快照清单）。
#[test]
fn parses_recommendation_descriptor() {
    let bytes = std::fs::read(fixtures_dir().join("recommendation-pack.json")).expect("read");
    let descriptor = RecommendationDescriptor::parse(&bytes).expect("parse");
    assert_eq!(descriptor.format, "rankpeek-recommendation-v2");
    assert!(descriptor.version > 0);
    assert!(descriptor.is_supported());
    assert_eq!(descriptor.patch, "16.23");
}

/// 安装版 band-affinity.json（RPA3 乐队证据快照清单）。
#[test]
fn parses_band_affinity_manifest() {
    let bytes = std::fs::read(fixtures_dir().join("band-affinity.json")).expect("read");
    let manifest = BandAffinityManifest::parse(&bytes).expect("parse");
    assert_eq!(manifest.version, 1);
    assert_eq!(manifest.patch, "16.23");
    assert_eq!(manifest.sha256.len(), 64);
    assert_eq!(manifest.bytes, 1_966_836);
    assert_eq!(manifest.candidates, 1323);
    assert_eq!(manifest.pairs, 434_149);
    // 乐队自动发放的 3170-3173 稀有度是 3（棱彩）。
    assert_eq!(manifest.rarity_of(3170), Some(3));
    assert_eq!(manifest.rarity_of(1), None);
}

/// 安装版强化名模板库 manifest。
#[test]
fn parses_template_manifest() {
    let bytes = std::fs::read(fixtures_dir().join("templates-manifest.json")).expect("read");
    let manifest = TemplateManifest::parse(&bytes).expect("parse");
    assert_eq!(manifest.width, 250);
    assert_eq!(manifest.height, 25);
    assert_eq!(manifest.size, 21);
    assert_eq!(manifest.spacing, 0);
    assert_eq!(manifest.names.len(), manifest.count as usize);
    assert_eq!(manifest.count, 250);
    assert_eq!(manifest.expected_bytes(), 1_562_500);
    assert_eq!(manifest.names[0], "泰坦的坚决");
}

/// combo.bin 头部解析（已解压口径）：构造一个最小合法头。
#[test]
fn parses_combo_header() {
    let header = serde_json::json!({
        "games": 123,
        "generatedAt": 456,
        "champs": [1, 2],
        "augs": [1001],
        "items": [1001],
        "sections": [{"name": "augWr", "dtype": "<u2", "shape": [1], "offset": 0, "bytes": 2}],
        "versions": {"16.23.1": 123}
    });
    let mut json = serde_json::to_vec(&header).expect("json");
    // 生成脚本会给 JSON 头补空格，使 body = 12 + header_len 对齐到 4 字节。
    while !(12 + json.len()).is_multiple_of(4) {
        json.push(b' ');
    }
    let mut payload = Vec::new();
    payload.extend_from_slice(b"RPHT0001");
    payload.extend_from_slice(&(json.len() as u32).to_le_bytes());
    payload.extend_from_slice(&json);
    let parsed = ComboSnapshotHeader::parse_uncompressed(&payload).expect("parse");
    assert_eq!(parsed.games, 123);
    assert_eq!(parsed.champs, vec![1, 2]);
    assert_eq!(parsed.versions.get("16.23.1"), Some(&123));
    // 魔数不对必须拒绝。
    let mut bad = payload.clone();
    bad[0] = b'X';
    assert!(ComboSnapshotHeader::parse_uncompressed(&bad).is_err());
}
