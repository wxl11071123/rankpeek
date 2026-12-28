//! 英雄 id → 名称/称号映射（旧版前端随包资产，离线使用）。
//!
//! 数据来自 `crates/rp-app/assets/champion-names.json`（旧版 `championSearchAliases` 的
//! 173 条 id→名称/称号，AGPL-3.0-or-later，署名见 `assets/ATTRIBUTION.md`）。
//! 海斗榜单与战绩页共用；新英雄需要更新该资产。

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

const CHAMPION_NAMES_JSON: &str = include_str!("../assets/champion-names.json");

/// 英雄名称/称号。
#[derive(Debug, Clone, Deserialize)]
pub struct ChampionName {
    /// 称号（如"疾风剑豪"）。
    pub title: String,
    /// 常用名（如"亚索"）。
    pub name: String,
}

#[derive(Debug, Deserialize)]
struct ChampionNamesFile {
    champions: HashMap<String, ChampionName>,
}

fn table() -> &'static HashMap<u64, ChampionName> {
    static TABLE: OnceLock<HashMap<u64, ChampionName>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut names = HashMap::new();
        if let Ok(file) = serde_json::from_str::<ChampionNamesFile>(CHAMPION_NAMES_JSON) {
            for (id, champion) in file.champions {
                if let Ok(id) = id.parse::<u64>() {
                    names.insert(id, champion);
                }
            }
        }
        names
    })
}

/// 英雄常用名。
pub fn name(champion_id: u64) -> Option<&'static str> {
    table()
        .get(&champion_id)
        .map(|champion| champion.name.as_str())
}

/// 英雄称号。
pub fn title(champion_id: u64) -> Option<&'static str> {
    table()
        .get(&champion_id)
        .map(|champion| champion.title.as_str())
}

/// 显示名；缺失时回退 `英雄 #id`。
pub fn display_name(champion_id: u64) -> String {
    name(champion_id)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("英雄 #{champion_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_and_unknown_champions() {
        assert_eq!(name(157), Some("亚索"));
        assert_eq!(title(157), Some("疾风剑豪"));
        assert_eq!(display_name(1), "安妮");
        assert_eq!(display_name(999_999), "英雄 #999999");
        assert_eq!(name(517), Some("塞拉斯"));
    }
}
