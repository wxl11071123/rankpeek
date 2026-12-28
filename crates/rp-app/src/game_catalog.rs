//! LCU 游戏素材目录（召唤师技能/装备/符文 → iconPath 映射）。
//!
//! LCU 仅对英雄头像/账号头像提供固定路径；技能/装备/符文需要先拉目录 JSON，
//! 按 id 取 iconPath 再走 AssetCache 读图。目录一次拉取后常驻内存，不重复请求。

use std::collections::HashMap;

use serde_json::Value;

/// 召唤师技能目录。
pub const SPELLS_JSON: &str = "/lol-game-data/assets/v1/summoner-spells.json";
/// 装备目录（676KB）。
pub const ITEMS_JSON: &str = "/lol-game-data/assets/v1/items.json";
/// 符文目录（102KB）。
pub const PERKS_JSON: &str = "/lol-game-data/assets/v1/perks.json";
/// 符文系目录（17KB）。
pub const PERKSTYLES_JSON: &str = "/lol-game-data/assets/v1/perkstyles.json";
/// 海斗强化目录（LCU cherry-augments.json，600 条；旧 augments.json 为 404）。
pub const AUGMENTS_JSON: &str = "/lol-game-data/assets/v1/cherry-augments.json";
const LEGACY_AUGMENT_RARITIES: &[(i64, u8)] = &include!("../assets/old-ui/augment-rarity.in");

const ALL_PATHS: [&str; 5] = [
    SPELLS_JSON,
    ITEMS_JSON,
    PERKS_JSON,
    PERKSTYLES_JSON,
    AUGMENTS_JSON,
];

/// 游戏素材目录（App 持有）。
#[derive(Debug, Default)]
pub struct GameCatalog {
    spells: HashMap<i64, String>,
    items: HashMap<i64, String>,
    perks: HashMap<i64, String>,
    perk_styles: HashMap<i64, String>,
    perk_names: HashMap<i64, String>,
    augments: HashMap<i64, String>,
    augment_rarity: HashMap<i64, u8>,
    last_request: Option<std::time::Instant>,
    loaded: usize,
}

impl GameCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否已全部加载成功。
    pub fn is_ready(&self) -> bool {
        self.loaded == ALL_PATHS.len()
    }

    /// 已加载目录数（诊断用）。
    pub fn loaded_count(&self) -> usize {
        self.loaded
    }

    /// 首次连接后请求四个目录 JSON（只请求一次）。
    pub fn request_once(&mut self, mut send: impl FnMut(String)) {
        if self.is_ready() {
            return;
        }
        let now = std::time::Instant::now();
        if self
            .last_request
            .map(|at| now.duration_since(at) < std::time::Duration::from_secs(5))
            .unwrap_or(false)
        {
            return;
        }
        self.last_request = Some(now);
        for path in ALL_PATHS {
            send(path.to_owned());
        }
    }

    /// 素材结果路由：JSON 目录解析；返回 true 表示该结果已被目录消费。
    pub fn on_result(&mut self, path: &str, bytes: Option<Vec<u8>>) -> bool {
        let Some(index) = ALL_PATHS.iter().position(|candidate| *candidate == path) else {
            return false;
        };
        let Some(bytes) = bytes else {
            // 失败：保留 last_request 走 5s 冷却，避免每帧重试造成 LCU 请求风暴。
            return true;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return true;
        };
        match index {
            0 => self.spells = parse_icon_map(&value),
            1 => self.items = parse_icon_map(&value),
            2 | 3 => {
                let entries = value.get("styles").unwrap_or(&value);
                for e in entries.as_array().into_iter().flatten() {
                    if let (Some(id), Some(name)) = (
                        e["id"].as_i64(),
                        e["name"].as_str().filter(|v| !v.is_empty()),
                    ) {
                        self.perk_names.insert(id, name.to_owned());
                    }
                }
                if index == 2 {
                    self.perks = parse_icon_map(entries)
                } else {
                    self.perk_styles = parse_icon_map(entries)
                }
            }
            4 => {
                self.augments = parse_augment_map(&value);
                self.augment_rarity = parse_augment_rarity_map(&value);
            }
            _ => {}
        }
        self.loaded = self.loaded.max(index + 1);
        true
    }

    /// 召唤师技能 iconPath。
    pub fn spell_path(&self, id: i64) -> Option<&str> {
        self.spells.get(&id).map(String::as_str)
    }

    /// 装备 iconPath（id<=0 视为空槽，返回 None）。
    pub fn item_path(&self, id: i64) -> Option<&str> {
        if id <= 0 {
            return None;
        }
        self.items.get(&id).map(String::as_str)
    }

    /// 符文 iconPath。
    pub fn perk_path(&self, id: i64) -> Option<&str> {
        if id <= 0 {
            return None;
        }
        self.perks
            .get(&id)
            .map(String::as_str)
            .or_else(|| self.perk_style_path(id))
    }
    pub fn perk_name(&self, id: i64) -> String {
        self.perk_names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| match id {
                8000 => "精密".into(),
                8100 => "主宰".into(),
                8200 => "巫术".into(),
                8300 => "启迪".into(),
                8400 => "坚决".into(),
                _ => format!("符文 #{id}"),
            })
    }

    /// 海斗强化 iconPath。
    pub fn augment_path(&self, id: i64) -> Option<&str> {
        if id <= 0 {
            return None;
        }
        self.augments.get(&id).map(String::as_str)
    }

    /// 强化稀有度 tone（1=silver/2=gold/3=prismatic/4=bronze；0/None=未知）。
    pub fn augment_rarity_tone(&self, id: i64) -> Option<u8> {
        if id <= 0 {
            return None;
        }
        self.augment_rarity.get(&id).copied().or_else(|| {
            LEGACY_AUGMENT_RARITIES
                .binary_search_by_key(&id, |entry| entry.0)
                .ok()
                .map(|index| LEGACY_AUGMENT_RARITIES[index].1)
        })
    }

    /// 符文系 iconPath。
    pub fn perk_style_path(&self, id: i64) -> Option<&str> {
        if id <= 0 {
            return None;
        }
        self.perk_styles.get(&id).map(String::as_str)
    }
}

/// cherry-augments.json：id + augmentSmallIconPath/iconPath（可能是 ASSETS/ 相对路径）。
fn parse_augment_map(value: &Value) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    let Some(entries) = value.as_array() else {
        return map;
    };
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let icon = entry
            .get("augmentSmallIconPath")
            .or_else(|| entry.get("iconPath"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|icon| !icon.is_empty());
        let Some(icon) = icon else {
            continue;
        };
        let icon = icon.replace('\\', "/");
        let path = if icon.starts_with('/') {
            icon
        } else if icon
            .get(..7)
            .map(|head| head.eq_ignore_ascii_case("assets/"))
            .unwrap_or(false)
        {
            format!("/lol-game-data/{icon}")
        } else {
            format!("/lol-game-data/assets/{icon}")
        };
        map.insert(id, path);
    }
    map
}

fn parse_augment_rarity_map(value: &Value) -> HashMap<i64, u8> {
    let mut map = HashMap::new();
    let Some(entries) = value.as_array() else {
        return map;
    };
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let Some(rarity) = entry.get("rarity").and_then(Value::as_str) else {
            continue;
        };
        let tone = match rarity.trim().to_ascii_lowercase().trim_start_matches('k') {
            "silver" => 1,
            "gold" | "golden" => 2,
            "prismatic" => 3,
            "bronze" => 4,
            _ => 0,
        };
        if tone > 0 {
            map.insert(id, tone);
        }
    }
    map
}

fn parse_icon_map(value: &Value) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    let Some(entries) = value.as_array() else {
        return map;
    };
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let Some(icon) = entry.get("iconPath").and_then(Value::as_str) else {
            continue;
        };
        if icon.starts_with('/') {
            map.insert(id, icon.to_owned());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_augment_rarity_fallback_table_is_sorted_and_toned() {
        // binary_search_by_key 依赖升序；tone 只允许 1..=4（silver/gold/prismatic/bronze）。
        assert!(LEGACY_AUGMENT_RARITIES
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0));
        assert!(LEGACY_AUGMENT_RARITIES
            .iter()
            .all(|entry| (1..=4).contains(&entry.1)));
        assert!(LEGACY_AUGMENT_RARITIES.len() > 500);
    }

    #[test]
    fn cherry_augments_are_normalized_to_lcu_asset_paths() {
        let value: serde_json::Value = serde_json::from_str(
            r#"[{"id":101,"name":"测试","augmentSmallIconPath":"ASSETS/UX/Cherry/Augments/Icons/a.png"},
                {"id":202,"iconPath":"/lol-game-data/assets/ASSETS/UX/Kiwi/Augments/Icons/b.png"},
                {"id":303,"iconPath":"icons/c.png"}]"#,
        )
        .expect("json");
        let map = parse_augment_map(&value);
        assert_eq!(
            map.get(&101).map(String::as_str),
            Some("/lol-game-data/ASSETS/UX/Cherry/Augments/Icons/a.png")
        );
        assert_eq!(
            map.get(&202).map(String::as_str),
            Some("/lol-game-data/assets/ASSETS/UX/Kiwi/Augments/Icons/b.png")
        );
        assert_eq!(
            map.get(&303).map(String::as_str),
            Some("/lol-game-data/assets/icons/c.png")
        );
    }
}
