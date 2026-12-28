//! 段位中文名/图标文件映射（旧前端常量表移植）。
//!
//! 旧前端有两套中文名，用途不同：
//! - renderer/utils/constants.ts 的 TIER_CN_MAP：全称（坚韧黑铁 / 英勇黄铜 / … / 最强王者），
//!   getTierCn(tier) 小写 key、缺省 unranked、未知回退「无」；
//! - renderer/utils/rankDisplay.ts 的 TIER_LABELS：首页短名（黑铁 / 青铜 / 白银 / 黄金 / 铂金 /
//!   翡翠 / 钻石 / 超凡大师 / 傲世宗师 / 最强王者），配合 formatRankTier 生成
//!   「翡翠 Ⅳ 35LP」这类展示文本。
//!
//! 段位图标：旧组件（SummonerOverviewPanel.vue / PlayerCard.vue）按 tier 小写取
//! assets/imgs/tier/<tier>.png，未知回退 unranked.png；本模块只导出文件名映射，
//! 实际图片由 rp-app 资产打包复用。

/// 旧 constants.ts 的 TIER_CN_MAP（全称，小写 key）。
pub const TIER_CN_MAP: [(&str, &str); 11] = [
    ("unranked", "无"),
    ("iron", "坚韧黑铁"),
    ("bronze", "英勇黄铜"),
    ("silver", "不屈白银"),
    ("gold", "荣耀黄金"),
    ("platinum", "华贵铂金"),
    ("emerald", "流光翡翠"),
    ("diamond", "璀璨钻石"),
    ("master", "超凡大师"),
    ("grandmaster", "傲世宗师"),
    ("challenger", "最强王者"),
];

/// 旧 rankDisplay.ts 的 TIER_LABELS（短名，大写 key；无 unranked 项）。
pub const TIER_SHORT_MAP: [(&str, &str); 10] = [
    ("IRON", "黑铁"),
    ("BRONZE", "青铜"),
    ("SILVER", "白银"),
    ("GOLD", "黄金"),
    ("PLATINUM", "铂金"),
    ("EMERALD", "翡翠"),
    ("DIAMOND", "钻石"),
    ("MASTER", "超凡大师"),
    ("GRANDMASTER", "傲世宗师"),
    ("CHALLENGER", "最强王者"),
];

/// 段位图标文件名（assets/imgs/tier/<file>）。
pub const TIER_ICON_FILES: [(&str, &str); 11] = [
    ("unranked", "unranked.png"),
    ("iron", "iron.png"),
    ("bronze", "bronze.png"),
    ("silver", "silver.png"),
    ("gold", "gold.png"),
    ("platinum", "platinum.png"),
    ("emerald", "emerald.png"),
    ("diamond", "diamond.png"),
    ("master", "master.png"),
    ("grandmaster", "grandmaster.png"),
    ("challenger", "challenger.png"),
];

/// 旧 DIVISION_LABELS（罗马数字/中文数字 → Ⅰ..Ⅳ）。
pub const DIVISION_LABELS: [(&str, &str); 10] = [
    ("I", "Ⅰ"),
    ("II", "Ⅱ"),
    ("III", "Ⅲ"),
    ("IV", "Ⅳ"),
    ("Ⅰ", "Ⅰ"),
    ("Ⅱ", "Ⅱ"),
    ("Ⅲ", "Ⅲ"),
    ("Ⅳ", "Ⅳ"),
    ("一", "Ⅰ"),
    ("二", "Ⅱ"),
];

/// 旧 APEX_TIERS：大师及以上没有小段位。
pub const APEX_TIERS: [&str; 3] = ["MASTER", "GRANDMASTER", "CHALLENGER"];

/// 未定级值集合（旧 UNRANKED_TIER_VALUES）。
pub const UNRANKED_TIER_VALUES: [&str; 5] = ["", "UNRANKED", "NONE", "NULL", "UNDEFINED"];

/// 旧 getTierCn：返回段位中文全称；未知回退「无」。
pub fn get_tier_cn(tier: Option<&str>) -> &'static str {
    let key = tier.map(str::trim).unwrap_or_default().to_ascii_lowercase();
    let key = if key.is_empty() {
        "unranked"
    } else {
        key.as_str()
    };
    TIER_CN_MAP
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
        .unwrap_or("无")
}

/// 旧 TIER_LABELS 查询：大写后取短名；未定级/未知返回 None。
pub fn get_tier_short(tier: Option<&str>) -> Option<&'static str> {
    let key = tier?.trim().to_ascii_uppercase();
    TIER_SHORT_MAP
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
}

/// 旧组件 getTierIcon：tier 小写 → 图标文件名；未知回退 unranked.png。
pub fn tier_icon_file(tier: Option<&str>) -> &'static str {
    let key = tier.map(str::trim).unwrap_or_default().to_ascii_lowercase();
    let key = if key.is_empty() {
        "unranked"
    } else {
        key.as_str()
    };
    TIER_ICON_FILES
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, file)| *file)
        .unwrap_or("unranked.png")
}

/// 旧 formatRankDivisionLabel。
pub fn format_rank_division_label(division: Option<&str>) -> String {
    let raw = division.unwrap_or_default().trim();
    let key = raw.to_ascii_uppercase();
    if key.is_empty() || key == "NA" {
        return String::new();
    }
    if let Some((_, label)) = DIVISION_LABELS
        .iter()
        .find(|(candidate, _)| *candidate == key)
    {
        return (*label).to_string();
    }
    if let Some((_, label)) = DIVISION_LABELS
        .iter()
        .find(|(candidate, _)| *candidate == raw)
    {
        return (*label).to_string();
    }
    raw.to_string()
}

/// 旧 formatRankTier：生成「翡翠 Ⅳ 35LP」（大师及以上「超凡大师 320LP」）。
///
/// league_points 传 None 时按旧 readFiniteNumber 语义记 0。
pub fn format_rank_tier(
    tier: Option<&str>,
    division: Option<&str>,
    league_points: Option<f64>,
) -> String {
    let normalized = tier.map(str::trim).unwrap_or_default().to_ascii_uppercase();
    let tier_label = get_tier_short(tier)
        .map(str::to_string)
        .unwrap_or_else(|| tier.unwrap_or_default().to_string());
    let points = league_points
        .filter(|value| value.is_finite())
        .unwrap_or(0.0);
    let points_text = format!("{points}");
    if APEX_TIERS.contains(&normalized.as_str()) {
        return format!("{tier_label} {points_text}LP");
    }
    let division_label = format_rank_division_label(division);
    if division_label.is_empty() {
        format!("{tier_label} {points_text}LP")
    } else {
        format!("{tier_label} {division_label} {points_text}LP")
    }
}

/// 段位展示（旧 RankDisplay 子集）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierDisplay {
    /// 段位展示文本（如「翡翠 Ⅳ 35LP」）。
    pub tier_text: String,
    /// 图标文件名（如 emerald.png）。
    pub icon_file: String,
    /// 中文短名（未定级为 None）。
    pub tier_label: Option<String>,
}

impl TierDisplay {
    /// 旧 buildRankDisplay 的 ranked 分支：队列信息 → 展示文本 + 图标。
    pub fn from_rank(
        tier: Option<&str>,
        division: Option<&str>,
        league_points: Option<f64>,
    ) -> Self {
        Self {
            tier_text: format_rank_tier(tier, division, league_points),
            icon_file: tier_icon_file(tier).to_string(),
            tier_label: get_tier_short(tier).map(str::to_string),
        }
    }

    /// 未定级展示（旧 unranked：text.unranked = 未定级，图标 unranked）。
    pub fn unranked() -> Self {
        Self {
            tier_text: "未定级".to_string(),
            icon_file: "unranked.png".to_string(),
            tier_label: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_names_match_legacy_constants() {
        assert_eq!(get_tier_cn(Some("EMERALD")), "流光翡翠");
        assert_eq!(get_tier_cn(Some("platinum")), "华贵铂金");
        assert_eq!(get_tier_cn(Some(" challenger ")), "最强王者");
        assert_eq!(get_tier_cn(None), "无");
        assert_eq!(get_tier_cn(Some("")), "无");
        assert_eq!(get_tier_cn(Some("unknown")), "无");
        assert_eq!(TIER_CN_MAP.len(), 11);
    }

    #[test]
    fn short_names_match_rank_display_labels() {
        assert_eq!(get_tier_short(Some("PLATINUM")), Some("铂金"));
        assert_eq!(get_tier_short(Some("emerald")), Some("翡翠"));
        assert_eq!(get_tier_short(Some("MASTER")), Some("超凡大师"));
        assert_eq!(get_tier_short(Some("GRANDMASTER")), Some("傲世宗师"));
        assert_eq!(get_tier_short(Some("CHALLENGER")), Some("最强王者"));
        assert_eq!(get_tier_short(Some("UNRANKED")), None);
        assert_eq!(get_tier_short(None), None);
        assert_eq!(TIER_SHORT_MAP.len(), 10);
    }

    #[test]
    fn icon_files_match_legacy_imports() {
        assert_eq!(tier_icon_file(Some("EMERALD")), "emerald.png");
        assert_eq!(tier_icon_file(Some("iron")), "iron.png");
        assert_eq!(tier_icon_file(Some("unranked")), "unranked.png");
        assert_eq!(tier_icon_file(Some("nonsense")), "unranked.png");
        assert_eq!(tier_icon_file(None), "unranked.png");
    }

    #[test]
    fn division_labels_and_rank_text() {
        assert_eq!(format_rank_division_label(Some("IV")), "Ⅳ");
        // 旧 DIVISION_LABELS 只收录了 一/二，三/四保持原串（旧版行为，不擅自补）
        assert_eq!(format_rank_division_label(Some("三")), "三");
        assert_eq!(format_rank_division_label(Some("NA")), "");
        assert_eq!(
            format_rank_tier(Some("EMERALD"), Some("IV"), Some(35.0)),
            "翡翠 Ⅳ 35LP"
        );
        assert_eq!(
            format_rank_tier(Some("MASTER"), None, Some(320.0)),
            "超凡大师 320LP"
        );
        assert_eq!(format_rank_tier(Some("GOLD"), None, None), "黄金 0LP");
        assert_eq!(
            format_rank_tier(Some("weird"), Some("II"), Some(10.0)),
            "weird Ⅱ 10LP"
        );
    }

    #[test]
    fn tier_display_helpers() {
        let display = TierDisplay::from_rank(Some("PLATINUM"), Some("II"), Some(50.0));
        assert_eq!(display.tier_text, "铂金 Ⅱ 50LP");
        assert_eq!(display.icon_file, "platinum.png");
        assert_eq!(display.tier_label.as_deref(), Some("铂金"));
        let unranked = TierDisplay::unranked();
        assert_eq!(unranked.tier_text, "未定级");
        assert_eq!(unranked.icon_file, "unranked.png");
    }
}
