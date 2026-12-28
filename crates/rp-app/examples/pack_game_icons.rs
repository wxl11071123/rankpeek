//! Refresh the offline icons from the running local client. No profile or skin data.
//! cargo run --locked --offline -p rp-app --example pack_game_icons -- <staging-dir>
use rp_client::LcuSidecar;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::{fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(std::env::args_os().nth(1).expect("output directory"));
    let client = LcuSidecar::connect().expect("start the local League client first");
    let mut icons = BTreeMap::new();
    for (kind, file, field) in [
        ("champion", "champion-summary", "squarePortraitPath"),
        ("item", "items", "iconPath"),
        ("spell", "summoner-spells", "iconPath"),
        ("perk", "perks", "iconPath"),
        ("perk", "perkstyles", "iconPath"),
        ("augment", "cherry-augments", "augmentSmallIconPath"),
    ] {
        let path = format!("/lol-game-data/assets/v1/{file}.json");
        let data: Value = serde_json::from_slice(&client.asset_bytes(&path).expect(file)).unwrap();
        for entry in data.get("styles").unwrap_or(&data).as_array().expect(file) {
            let Some(id) = entry["id"]
                .as_u64()
                .filter(|&n| n > 0 && n < u32::MAX as u64)
            else {
                continue;
            };
            // Skip alternate mode placeholders outside the regular champion roster.
            if kind == "champion" && id >= 60000 {
                continue;
            }
            let path = entry[field]
                .as_str()
                .or_else(|| entry["iconPath"].as_str())
                .expect(file);
            assert!(path.starts_with("/lol-game-data/assets/") && !path.contains(".."));
            icons.insert((kind, id), path.to_owned());
        }
    }

    let mut blob = Vec::new();
    let mut index = String::from("[\n");
    let mut paths = HashMap::new();
    let mut unique = HashMap::<Vec<u8>, (usize, usize)>::new();
    let mut counts = BTreeMap::new();
    let mut missing = Vec::new();
    for ((kind, id), path) in icons {
        let &(start, end) = if let Some(range) = paths.get(&path) {
            range
        } else {
            let Some(bytes) = client
                .asset_bytes(&path)
                .ok()
                .filter(|b| b.len() <= 2 * 1024 * 1024 && image::load_from_memory(b).is_ok())
            else {
                missing.push((kind, id));
                continue;
            };
            let start = blob.len();
            let range = *unique.entry(bytes.clone()).or_insert_with(|| {
                blob.extend_from_slice(&bytes);
                (start, blob.len())
            });
            paths.entry(path).or_insert(range)
        };
        index.push_str(&format!("    (\"{kind}\", {id}, {start}, {end}),\n"));
        *counts.entry(kind).or_insert(0) += 1;
    }
    index.push_str("]\n");
    println!(
        "{counts:?}, {} unique images, {} bytes",
        unique.len(),
        blob.len()
    );
    println!(
        "Missing {}: {:?}",
        missing.len(),
        &missing[..missing.len().min(30)]
    );
    assert!(
        missing.is_empty(),
        "Incomplete icon set. Verify the client and retry."
    );
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("game-icons.bin"), blob).unwrap();
    fs::write(out.join("game-icons.in"), index).unwrap();
}
