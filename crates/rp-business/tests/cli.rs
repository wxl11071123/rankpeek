//! CLI 集成测试：验证本地测试包入口（`rp-biz`）的 init/verify/status/check 行为。
//!
//! 全部离线：check 用 `--offline`，不会发任何网络请求。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rp-biz"))
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn temp_root(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("rp-biz-cli-{tag}-{unique}"));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create dir");
    for entry in fs::read_dir(from).expect("read dir").flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy file");
        }
    }
}

fn run(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(binary())
        .args(args)
        .output()
        .expect("run rp-biz");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn cli_init_then_verify_legacy_copy() {
    let root = temp_root("init-verify");
    let root_text = root.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run(&["init", "--root", &root_text, "--json"]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(root.join("cache").is_dir());
    assert!(root.join("assets").is_dir());
    assert!(root.join("reports").is_dir());
    assert!(root.join("hextech").join("aramgg").is_dir());

    // 空包目录 verify 应为 2
    let (code, _stdout, _stderr) = run(&["verify", "--root", &root_text]);
    assert_eq!(code, 2);

    // 复制旧数据副本后再 verify 应为 0
    copy_dir(
        &fixture_dir().join("legacy"),
        &root.join("hextech").join("aramgg"),
    );
    let (code, stdout, stderr) = run(&["verify", "--root", &root_text, "--json"]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("verify json");
    assert_eq!(value["installed"], true);
    assert_eq!(value["bundle"]["version"], "16.21.6");
    assert_eq!(value["bundle"]["definitions"], 8);
    assert_eq!(value["bundle"]["matrices"], 2);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn cli_check_offline_degrades_to_cached_data() {
    let root = temp_root("offline");
    let root_text = root.to_string_lossy().into_owned();
    let (code, _, _) = run(&["init", "--root", &root_text]);
    assert_eq!(code, 0);
    copy_dir(
        &fixture_dir().join("legacy"),
        &root.join("hextech").join("aramgg"),
    );
    let (code, stdout, stderr) = run(&[
        "check",
        "--root",
        &root_text,
        "--offline",
        "--force",
        "--base-url",
        "https://bundle.invalid/aramgg",
    ]);
    assert_eq!(code, 1, "网络失败应返回 1：stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("stale=true"), "stdout={stdout}");
    assert!(stdout.contains("available=true"), "stdout={stdout}");

    let (code, stdout, stderr) = run(&["status", "--root", &root_text, "--json"]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("status json");
    assert_eq!(value["installed"], true);
    assert_eq!(value["failureCount"], 1);
    assert_eq!(value["stale"], true);
    assert_eq!(value["localVersion"], "16.21.6");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn cli_help_and_unknown_command() {
    let (code, stdout, _stderr) = run(&["--help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("rp-biz"));
    let (code, _stdout, stderr) = run(&["nonsense"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("未知命令"));
}

#[test]
fn cli_assets_index_and_verify() {
    let root = temp_root("assets");
    let root_text = root.to_string_lossy().into_owned();
    let (code, _, _) = run(&["init", "--root", &root_text]);
    assert_eq!(code, 0);
    let lcu = root.join("game-assets").join("lcu");
    fs::create_dir_all(lcu.join("champion")).expect("mkdir");
    fs::write(lcu.join("champion").join("1.png"), b"champion-1").expect("write icon");
    fs::create_dir_all(lcu.join("item")).expect("mkdir");
    fs::write(lcu.join("item").join("1001.png"), b"item-1001").expect("write item");
    let public = root.join("public");
    fs::create_dir_all(public.join("hextech-model")).expect("mkdir public");
    fs::write(public.join("hextech-model").join("W1.f32"), b"W1").expect("write model");
    let public_text = public.to_string_lossy().into_owned();

    let (code, stdout, stderr) = run(&[
        "assets-index",
        "--root",
        &root_text,
        "--public",
        &public_text,
        "--json",
    ]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let index: serde_json::Value = serde_json::from_str(&stdout).expect("index json");
    assert_eq!(index["totalEntries"], 3);
    assert_eq!(index["roots"].as_array().expect("roots").len(), 2);
    assert_eq!(index["counts"]["champion"], 1);
    assert_eq!(index["counts"]["item"], 1);
    assert_eq!(index["counts"]["hextech-model"], 1);
    assert_eq!(
        index["fingerprint"].as_str().expect("fingerprint").len(),
        64
    );
    assert!(root.join("assets").join("index.json").is_file());

    let (code, stdout, stderr) = run(&[
        "assets-verify",
        "--root",
        &root_text,
        "--public",
        &public_text,
        "--json",
    ]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let verify: serde_json::Value = serde_json::from_str(&stdout).expect("verify json");
    assert_eq!(verify["ok"], true);
    assert_eq!(verify["checked"], 3);

    // 改内容（同长度）→ 哈希不符
    fs::write(lcu.join("item").join("1001.png"), b"ITEM-1001").expect("modify");
    let (code, stdout, _stderr) = run(&[
        "assets-verify",
        "--root",
        &root_text,
        "--public",
        &public_text,
        "--json",
    ]);
    assert_eq!(code, 2);
    let verify: serde_json::Value = serde_json::from_str(&stdout).expect("verify json");
    assert_eq!(verify["ok"], false);
    assert_eq!(verify["hashMismatch"].as_array().expect("hash").len(), 1);

    // 索引外新增 → unexpected
    fs::write(lcu.join("champion").join("2.png"), b"new").expect("add");
    let (code, stdout, _stderr) = run(&[
        "assets-verify",
        "--root",
        &root_text,
        "--public",
        &public_text,
        "--json",
    ]);
    assert_eq!(code, 2);
    let verify: serde_json::Value = serde_json::from_str(&stdout).expect("verify json");
    assert_eq!(
        verify["unexpected"].as_array().expect("unexpected").len(),
        1
    );

    // 没有任何资产目录 → assets-index 报错退出 2
    let empty_root = temp_root("assets-empty");
    let empty_text = empty_root.to_string_lossy().into_owned();
    let (code, _, stderr) = run(&["assets-index", "--root", &empty_text]);
    assert_eq!(code, 2);
    assert!(stderr.contains("没有可索引的资产目录"), "stderr={stderr}");
    fs::remove_dir_all(&root).ok();
    fs::remove_dir_all(&empty_root).ok();
}

#[test]
fn cli_update_check_offline_reports_errors() {
    let root = temp_root("update");
    let root_text = root.to_string_lossy().into_owned();
    let (code, _, _) = run(&["init", "--root", &root_text]);
    assert_eq!(code, 0);
    let (code, stdout, stderr) = run(&[
        "update-check",
        "--root",
        &root_text,
        "--offline",
        "--manifest-url",
        "https://update.invalid/latest.yml",
        "--current-version",
        "1.6.0",
        "--json",
    ]);
    assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("update json");
    assert_eq!(value["configured"], true);
    assert_eq!(value["sourcesTried"], 1);
    assert!(value["update"].is_null());
    assert_eq!(value["stale"], false);
    assert_eq!(value["errors"].as_array().expect("errors").len(), 1);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn cli_reports_save_list_show_delete() {
    let root = temp_root("reports");
    let root_text = root.to_string_lossy().into_owned();
    let (code, _, _) = run(&["init", "--root", &root_text]);
    assert_eq!(code, 0);
    let fixture = fixture_dir().join("reports").join("sample-postgame.json");
    let fixture_text = fixture.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run(&[
        "reports-save",
        "--root",
        &root_text,
        "--file",
        &fixture_text,
    ]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("已保存报告"));

    let (code, stdout, stderr) = run(&["reports-list", "--root", &root_text, "--json"]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let list: serde_json::Value = serde_json::from_str(&stdout).expect("list json");
    assert_eq!(list["total"], 1);
    let id = list["items"][0]["id"].as_str().expect("id").to_string();
    assert_eq!(list["items"][0]["kind"], "postgame");

    let (code, stdout, stderr) =
        run(&["reports-show", "--root", &root_text, "--id", &id, "--json"]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let record: serde_json::Value = serde_json::from_str(&stdout).expect("record json");
    assert!(record["content"]
        .as_str()
        .expect("content")
        .contains("局后复盘"));

    let (code, _, _) = run(&["reports-delete", "--root", &root_text, "--id", &id]);
    assert_eq!(code, 0);
    let (code, _, _) = run(&["reports-delete", "--root", &root_text, "--id", &id]);
    assert_eq!(code, 1);
    let (code, stdout, _) = run(&["reports-list", "--root", &root_text, "--json"]);
    assert_eq!(code, 0);
    let list: serde_json::Value = serde_json::from_str(&stdout).expect("list json");
    assert_eq!(list["total"], 0);

    // 过滤类型无匹配时也是 0
    let (code, stdout, _) = run(&[
        "reports-list",
        "--root",
        &root_text,
        "--kind",
        "pregame",
        "--json",
    ]);
    assert_eq!(code, 0);
    let list: serde_json::Value = serde_json::from_str(&stdout).expect("list json");
    assert_eq!(list["total"], 0);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn cli_modelpack_verify() {
    use sha2::{Digest, Sha256};
    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
    let root = temp_root("modelpack");
    let pack = root.join("pack");
    fs::create_dir_all(&pack).expect("mkdir pack");
    let files = [
        ("model-item.pack", b"model-item-bytes".as_slice()),
        ("tables.bin", b"tables-bytes".as_slice()),
    ];
    let mut entries = Vec::new();
    for (path, bytes) in files {
        fs::write(pack.join(path), bytes).expect("write file");
        entries.push(serde_json::json!({
            "path": path,
            "bytes": bytes.len(),
            "sha256": sha256_hex(bytes),
        }));
    }
    fs::write(pack.join("manifest.json"), b"{}").expect("write metadata");
    let manifest = serde_json::json!({
        "model_version": "1.5.0-16.22-20261108",
        "app_min_version": ">=1.5.0",
        "format_version": 1,
        "files": entries,
    });
    let manifest_path = root.join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("serialize"),
    )
    .expect("write manifest");

    let (code, stdout, stderr) = run(&[
        "modelpack-verify",
        "--manifest",
        &manifest_path.to_string_lossy(),
        "--pack-dir",
        &pack.to_string_lossy(),
        "--json",
    ]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("report json");
    assert_eq!(report["ok"], true);
    assert_eq!(report["manifestKind"], "bundled");
    assert_eq!(report["verification"]["checked"], 2);

    // 同长度篡改 → 哈希不符 → 退出码 2
    fs::write(pack.join("tables.bin"), b"TABLES-BYTES").expect("tamper");
    let (code, stdout, _stderr) = run(&[
        "modelpack-verify",
        "--manifest",
        &manifest_path.to_string_lossy(),
        "--pack-dir",
        &pack.to_string_lossy(),
        "--json",
    ]);
    assert_eq!(code, 2);
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("report json");
    assert_eq!(report["ok"], false);
    assert_eq!(
        report["verification"]["hashMismatch"]
            .as_array()
            .expect("hash mismatch")
            .len(),
        1
    );
    fs::remove_dir_all(&root).ok();
}
