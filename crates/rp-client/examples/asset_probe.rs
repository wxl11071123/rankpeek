//! LCU 游戏资源路径探测（英雄头像/召唤师技能/装备/符文/头像）。
//!
//! 运行（先加载构建环境，且本机 LCU 客户端在运行）：
//!   . .\scripts\env.ps1
//!   cargo run -p rp-client --example asset_probe
//!
//! 说明：
//! - 全部通过 LcuWatcher::fetch_game_asset（内存 token + 3s 超时 + 自签证书忽略）读取；
//! - 英雄头像有固定直连路径；装备/召唤师技能/符文要先用 LCU 的 JSON 目录（items.json /
//!   summoner-spells.json / perks.json / perkstyles.json）把 id 映射成 iconPath；
//! - 输出是 path/字节数/格式魔数；失败（None）会统计，expected-fail 用于验证失败语义。

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use rp_client::LcuWatcher;

fn classify(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpeg"
    } else if bytes
        .first()
        .is_some_and(|byte| *byte == b'{' || *byte == b'[')
    {
        "json"
    } else {
        "bin"
    }
}

fn probe(watcher: &LcuWatcher, label: &str, path: &str, ok: &mut usize, fail: &mut usize) -> bool {
    match watcher.fetch_game_asset(path) {
        Some(bytes) => {
            println!(
                "[{label}] {path} -> {} bytes {}",
                bytes.len(),
                classify(&bytes)
            );
            *ok += 1;
            true
        }
        None => {
            println!("[{label}] {path} -> None（失败）");
            *fail += 1;
            false
        }
    }
}

fn expect_none(watcher: &LcuWatcher, label: &str, path: &str) -> bool {
    match watcher.fetch_game_asset(path) {
        None => {
            println!("[{label}] {path} -> None（预期失败，OK）");
            true
        }
        Some(bytes) => {
            println!("[{label}] {path} -> 意外成功 {} bytes", bytes.len());
            false
        }
    }
}

fn fetch_json(watcher: &LcuWatcher, path: &str) -> Option<serde_json::Value> {
    let bytes = watcher.fetch_game_asset(path)?;
    println!("[catalog] {path} -> {} bytes json", bytes.len());
    serde_json::from_slice(&bytes).ok()
}

fn icon_path_by_id(catalog: &serde_json::Value, id: i64) -> Option<String> {
    catalog
        .as_array()?
        .iter()
        .find(|entry| entry.get("id").and_then(serde_json::Value::as_i64) == Some(id))?
        .get("iconPath")?
        .as_str()
        .map(str::to_owned)
}

fn main() {
    let (tx, rx) = channel();
    let watcher = LcuWatcher::start(tx);
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut connected = false;
    while Instant::now() < deadline {
        if let Ok(snapshot) = rx.recv_timeout(Duration::from_millis(200)) {
            if snapshot.state.is_connected() {
                connected = true;
                break;
            }
        }
    }
    if !connected {
        eprintln!("LCU 未连接（客户端没开/读不到凭据），无法探测资源");
        std::process::exit(2);
    }

    let mut ok = 0usize;
    let mut fail = 0usize;
    let mut expected_fail = true;

    println!("=== 英雄头像（固定路径）===");
    for champion_id in [103, 412, 64, 888, 904] {
        let path = format!("/lol-game-data/assets/v1/champion-icons/{champion_id}.png");
        probe(&watcher, "champion", &path, &mut ok, &mut fail);
    }

    println!("=== 召唤师技能（catalog iconPath）===");
    if let Some(catalog) = fetch_json(&watcher, "/lol-game-data/assets/v1/summoner-spells.json") {
        for spell_id in [4_i64, 14, 21] {
            match icon_path_by_id(&catalog, spell_id) {
                Some(path) => {
                    probe(&watcher, "spell", &path, &mut ok, &mut fail);
                }
                None => {
                    println!("[spell] id={spell_id} 在 summoner-spells.json 中未找到");
                    fail += 1;
                }
            }
        }
    } else {
        fail += 1;
        println!("[catalog] summoner-spells.json 读取失败");
    }

    println!("=== 装备（catalog iconPath；0/空装备应跳过）===");
    if let Some(catalog) = fetch_json(&watcher, "/lol-game-data/assets/v1/items.json") {
        for item_id in [1001_i64, 3153] {
            match icon_path_by_id(&catalog, item_id) {
                Some(path) => {
                    probe(&watcher, "item", &path, &mut ok, &mut fail);
                }
                None => {
                    println!("[item] id={item_id} 在 items.json 中未找到");
                    fail += 1;
                }
            }
        }
        if icon_path_by_id(&catalog, 0).is_none() {
            println!("[item] id=0 不在 items.json 中（空装备：UI 应跳过，不要请求）");
        }
    } else {
        fail += 1;
        println!("[catalog] items.json 读取失败");
    }

    println!("=== 符文（catalog iconPath + 符文系图标）===");
    if let Some(catalog) = fetch_json(&watcher, "/lol-game-data/assets/v1/perks.json") {
        for perk_id in [8005_i64, 8112, 8214] {
            match icon_path_by_id(&catalog, perk_id) {
                Some(path) => {
                    probe(&watcher, "perk", &path, &mut ok, &mut fail);
                }
                None => {
                    println!("[perk] id={perk_id} 在 perks.json 中未找到");
                    fail += 1;
                }
            }
        }
    } else {
        fail += 1;
        println!("[catalog] perks.json 读取失败");
    }
    if let Some(styles) = fetch_json(&watcher, "/lol-game-data/assets/v1/perkstyles.json") {
        let style_icons: Vec<String> = styles
            .get("styles")
            .and_then(serde_json::Value::as_array)
            .map(|styles| {
                styles
                    .iter()
                    .filter_map(|style| style.get("iconPath").and_then(serde_json::Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        for (index, path) in style_icons.iter().enumerate() {
            let label = format!("perk-style[{index}]");
            probe(&watcher, &label, path, &mut ok, &mut fail);
        }
        if style_icons.is_empty() {
            println!("[perk-style] perkstyles.json 中没有 iconPath");
            fail += 1;
        }
    } else {
        fail += 1;
        println!("[catalog] perkstyles.json 读取失败");
    }

    println!("=== 海斗强化（augment）===");
    if let Some(catalog) = fetch_json(&watcher, "/lol-game-data/assets/v1/cherry-augments.json") {
        let entries = catalog.as_array().cloned().unwrap_or_default();
        println!("[augment] cherry-augments.json entries={}", entries.len());
        for augment_id in [1205_i64, 2042, 2063, 1194, 1037, 2143] {
            let Some(entry) = entries.iter().find(|entry| {
                entry.get("id").and_then(serde_json::Value::as_i64) == Some(augment_id)
            }) else {
                println!("[augment] id={augment_id} 不在 cherry-augments.json");
                fail += 1;
                continue;
            };
            let field = |key: &str| {
                entry
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
            };
            let small_path = field("augmentSmallIconPath");
            let large_path = field("augmentLargeIconPath");
            println!(
                "[augment] id={augment_id} name={} rarity={} small={small_path}",
                field("nameTRA"),
                field("rarity")
            );
            if small_path.is_empty() {
                println!("[augment] id={augment_id} 没有 augmentSmallIconPath");
                fail += 1;
            } else {
                probe(&watcher, "augment-small", small_path, &mut ok, &mut fail);
            }
            if augment_id == 1205 && !large_path.is_empty() {
                probe(&watcher, "augment-large", large_path, &mut ok, &mut fail);
            }
        }
    } else {
        fail += 1;
        println!("[catalog] cherry-augments.json 读取失败");
    }

    println!("=== 账号头像（jpg）===");
    let profile_icon_id = watcher
        .latest()
        .summoner
        .as_ref()
        .map(|summoner| summoner.profile_icon_id)
        .unwrap_or(0);
    if profile_icon_id > 0 {
        probe(
            &watcher,
            "profile",
            &format!("/lol-game-data/assets/v1/profile-icons/{profile_icon_id}.jpg"),
            &mut ok,
            &mut fail,
        );
    }

    println!("=== 失败语义验证（错误路径/空装备应返回 None）===");
    expected_fail &= expect_none(
        &watcher,
        "expected-fail",
        "/lol-game-data/assets/v1/items/1001.png",
    );
    expected_fail &= expect_none(
        &watcher,
        "expected-fail",
        "/lol-game-data/assets/v1/items/0.png",
    );
    expected_fail &= expect_none(
        &watcher,
        "expected-fail",
        "/lol-game-data/assets/v1/augments.json",
    );
    expected_fail &= expect_none(
        &watcher,
        "expected-fail",
        "/lol-game-data/assets/v1/augments/1205.png",
    );

    println!(
        "=== summary: ok={ok} fail={fail} expected_fail={} ===",
        if expected_fail { "ok" } else { "NG" }
    );
    if fail > 0 || !expected_fail {
        std::process::exit(1);
    }
}
