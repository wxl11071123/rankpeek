//! OP.GG 独立窗口（旧版 980×720 一比一，2026-12-01 美术返工）。
//!
//! 数据：真实链路直连 lol-api-champion.op.gg（对照旧版 1.6.1 RealOpggSourceClient/Controller）：
//! 版本发现 → 列表/详情 → 归一化 → 30 分钟带时间戳缓存 → 网络失败回退带时间戳旧缓存/错误+重试。
//! 工具栏右侧以极小号字明示 实时/缓存/缓存(网络失败)/离线夹具、实际版本与拉取时间。
//! 旧 16.23 离线夹具只在显式 RANKPEEK_OPGG_OFFLINE=1（或单测 cfg(test)）时使用并标注“离线夹具·非实时”，
//! 绝不当实时数据展示。
//!
//! 布局口径来自旧版截图 .research/reference/old-1.6.1/20-opgg-window.png（980×720）逐像素测量：
//! titlebar 38（直接复用主窗 titlebar::show）、顶空隙 8、工具栏 44、工具栏/表格间隔 10、
//! 表格头 37、行高 48、底部 9；侧边距 8；列宽 44 / 34% / 四等分 / 112；全部左对齐口径，
//! 其中数值列（梯队/胜率/登场率/禁用率）按人工验收意见右对齐。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2, ViewportBuilder,
    ViewportCommand, ViewportId,
};
use rp_client::opgg::{
    offline_detail, offline_list, parse_detail_response, parse_list_response, OpggBuildOption,
    OpggChampionDetail, OpggChampionList, OpggClient, OpggError, OpggFetched, OpggStats,
    OFFLINE_SOURCE_LABEL,
};
use rp_core::client::ClientSnapshot;

use crate::asset_cache::AssetCache;
use crate::asset_local::Kind as AssetKind;
use crate::champions;
use crate::theme::{self, Palette};

/// 旧版详情内容宽：content 宽 -32 padding -8 右侧滚动条/gutter = -40。
/// v12 实测：-42 时 section 背景最后像素 943，目标旧版 945，故回补 2px。
fn detail_content_width(content: Rect) -> f32 {
    content.width() - 40.0
}

/// 旧版 section 右缘 = content.left + 16(左padding) + width = content.right - 26。
fn detail_section_right(content: Rect) -> f32 {
    content.left() + 16.0 + detail_content_width(content)
}

/// 详情区块内容起点（section 顶边 + border1 + padding13 + header28 + margin10 = +52）。
fn detail_section_body_top(section: Rect) -> f32 {
    section.top() + 1.0 + DETAIL_SECTION_PAD + DETAIL_SECTION_HEADER_H + DETAIL_SECTION_HEADER_GAP
}

/// 符文区不是 expandable 区块，header 高度为 h3 行高 18（无 28px 展开按钮），
/// 旧版外框→内卡相对 42 = border1+padding13+header18+margin10。
fn detail_rune_body_top(section: Rect) -> f32 {
    section.top() + 1.0 + DETAIL_SECTION_PAD + 18.0 + DETAIL_SECTION_HEADER_GAP
}

/// 详情区块外框高度：上下 padding + header + gap + border + body。
fn detail_section_frame_height(body_height: f32) -> f32 {
    DETAIL_SECTION_PAD * 2.0
        + DETAIL_SECTION_HEADER_H
        + DETAIL_SECTION_HEADER_GAP
        + DETAIL_SECTION_BORDER
        + body_height
}

/// 旧版 buildOpggChampionQuery.resolveMode：根据队列 id 映射模式（其它/无对局归 ranked）。
fn mode_from_queue_id(queue_id: Option<i32>) -> Mode {
    match queue_id {
        Some(420) | Some(440) => Mode::Ranked,
        Some(450) => Mode::Aram,
        Some(1700) | Some(1710) => Mode::Arena,
        Some(900) | Some(1010) | Some(1900) => Mode::Urf,
        Some(1300) => Mode::NexusBlitz,
        _ => Mode::Ranked,
    }
}

/// 旧版 OP.GG 窗口初始尺寸。
pub const WINDOW_SIZE: [f32; 2] = [980.0, 720.0];
const TITLEBAR_H: f32 = 38.0;
const TOP_GAP: f32 = 8.0;
const TOOLBAR_H: f32 = 44.0;
const TOOLBAR_TABLE_GAP: f32 = 10.0;
const BOTTOM_GAP: f32 = 9.0;
/// 详情区块：旧版 CSS .opgg-section padding13 / 头部 28（展开按钮 min-height）/ margin-bottom10 / border1。
const DETAIL_SECTION_PAD: f32 = 13.0;
const DETAIL_SECTION_HEADER_H: f32 = 28.0;
const DETAIL_SECTION_HEADER_GAP: f32 = 10.0;
const DETAIL_SECTION_BORDER: f32 = 2.0;
/// 旧版详情滚动条（main.css ::-webkit-scrollbar width8/track#1d1d1f/thumb#333336）。
const DETAIL_SCROLLBAR_W: f32 = 8.0;
const DETAIL_SCROLLBAR_TRACK: Color32 = Color32::from_rgb(29, 29, 31);
const DETAIL_SCROLLBAR_THUMB: Color32 = Color32::from_rgb(51, 51, 54);
const SIDE_MARGIN: f32 = 8.0;
const TABLE_HEADER_H: f32 = 37.0;
const ROW_H: f32 = 48.0;
const CELL_PAD: f32 = 12.0;
const FIRST_COL_W: f32 = 44.0;
const NAME_COL_RATIO: f32 = 0.3368;
const LAST_COL_W: f32 = 120.0;

const WINDOW_BG: Color32 = Color32::BLACK;
const PANEL_BG: Color32 = Color32::from_rgb(29, 29, 31);
const HEADER_BG: Color32 = Color32::from_rgb(39, 39, 41);
const BORDER: Color32 = Color32::from_rgb(52, 52, 54);
const TEXT: Color32 = Color32::from_rgb(245, 245, 247);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(212, 212, 212);
const TEXT_TERTIARY: Color32 = Color32::from_rgb(160, 160, 162);
const HEADER_TEXT: Color32 = Color32::from_rgb(212, 212, 212);
const HOVER: Color32 = Color32::from_rgb(45, 45, 48);
const ACCENT_BLUE: Color32 = Color32::from_rgb(41, 151, 255);
const WIN_BLUE: Color32 = Color32::from_rgb(161, 211, 247);
const TIER_BLUE: Color32 = Color32::from_rgb(0, 183, 255);
const TIER_GREEN: Color32 = Color32::from_rgb(0, 209, 143);
const TIER_RED: Color32 = Color32::from_rgb(240, 106, 106);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Ranked,
    Aram,
    Arena,
    Urf,
    NexusBlitz,
}

impl Mode {
    const ALL: [Self; 5] = [
        Self::Ranked,
        Self::Aram,
        Self::Arena,
        Self::Urf,
        Self::NexusBlitz,
    ];

    fn code(self) -> &'static str {
        match self {
            Self::Ranked => "ranked",
            Self::Aram => "aram",
            Self::Arena => "arena",
            Self::Urf => "urf",
            Self::NexusBlitz => "nexus_blitz",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        let lowered = code.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|item| item.code() == lowered)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ranked => "排位",
            Self::Aram => "大乱斗",
            Self::Arena => "斗魂竞技场",
            Self::Urf => "无限火力",
            Self::NexusBlitz => "极限闪击",
        }
    }

    fn default_tier(self) -> Tier {
        match self {
            Self::Ranked => Tier::EmeraldPlus,
            _ => Tier::All,
        }
    }

    fn default_position(self) -> Position {
        match self {
            Self::Ranked => Position::Mid,
            _ => Position::None,
        }
    }
}

/// 旧版段位档位（逐项取自 OpggWindowView.vue tierOptions）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tier {
    All,
    Ibsg,
    GoldPlus,
    PlatinumPlus,
    EmeraldPlus,
    DiamondPlus,
    Master,
    MasterPlus,
    Grandmaster,
    Challenger,
}

impl Tier {
    const ALL: [Self; 10] = [
        Self::All,
        Self::Ibsg,
        Self::GoldPlus,
        Self::PlatinumPlus,
        Self::EmeraldPlus,
        Self::DiamondPlus,
        Self::Master,
        Self::MasterPlus,
        Self::Grandmaster,
        Self::Challenger,
    ];

    fn code(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Ibsg => "ibsg",
            Self::GoldPlus => "gold_plus",
            Self::PlatinumPlus => "platinum_plus",
            Self::EmeraldPlus => "emerald_plus",
            Self::DiamondPlus => "diamond_plus",
            Self::Master => "master",
            Self::MasterPlus => "master_plus",
            Self::Grandmaster => "grandmaster",
            Self::Challenger => "challenger",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部段位",
            Self::Ibsg => "铁铜银+",
            Self::GoldPlus => "黄金+",
            Self::PlatinumPlus => "铂金+",
            Self::EmeraldPlus => "翡翠+",
            Self::DiamondPlus => "钻石+",
            Self::Master => "大师",
            Self::MasterPlus => "大师+",
            Self::Grandmaster => "宗师",
            Self::Challenger => "王者",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        let lowered = code.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|item| item.code() == lowered)
    }

    fn options(mode: Mode) -> &'static [Self] {
        match mode {
            Mode::Ranked => &Self::ALL,
            _ => &[Self::All],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Position {
    None,
    Top,
    Jungle,
    Mid,
    Adc,
    Support,
}

impl Position {
    const ALL: [Self; 6] = [
        Self::None,
        Self::Top,
        Self::Jungle,
        Self::Mid,
        Self::Adc,
        Self::Support,
    ];

    fn code(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Top => "top",
            Self::Jungle => "jungle",
            Self::Mid => "mid",
            Self::Adc => "adc",
            Self::Support => "support",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::None => "全部分路",
            Self::Top => "上路",
            Self::Jungle => "打野",
            Self::Mid => "中路",
            Self::Adc => "下路",
            Self::Support => "辅助",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        let lowered = code.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|item| item.code() == lowered)
    }

    fn options(mode: Mode) -> &'static [Self] {
        match mode {
            Mode::Ranked => &Self::ALL,
            _ => &[Self::None],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SelectKind {
    Champion,
    Mode,
    Tier,
    Position,
}

#[derive(Clone)]
struct SelectedChampion {
    champion_id: i32,
    rank: i32,
    tier: i32,
    stats: Option<OpggStats>,
    counters: Vec<i32>,
}

#[derive(Clone)]
struct RowData {
    champion_id: i32,
    rank: i32,
    tier: i32,
    stats: OpggStats,
    counters: Vec<i32>,
}

/// 证据专用：从环境变量指定文件读取同条件快照（不编入客户端，默认产品数据不变）。
fn evidence_list() -> Option<OpggChampionList> {
    let path = std::env::var("RANKPEEK_OPGG_EVIDENCE_LIST").ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    parse_list_response(&text).ok()
}

fn evidence_detail(champion_id: i32) -> Option<OpggChampionDetail> {
    let path = std::env::var("RANKPEEK_OPGG_EVIDENCE_DETAIL").ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    let detail = parse_detail_response(&text).ok()?;
    (detail.champion_id == champion_id).then_some(detail)
}

/// 旧版前端随包 metadata.json 的符文子集（id → 名称/短说明；AGPL-3.0-or-later）。
const RUNE_META_JSON: &str = r#"{"8005":{"name":"强攻","description":"","shortDesc":"连续3次命中一名敌方英雄将造成额外伤害，并增加你的伤害，直到你离开与英雄的战斗状态。","longDesc":"用3次连续的普攻击中一名敌方英雄时，将造成40 - 160的额外<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'><font color='#48C4B7'>自适应伤害</font></lol-uikit-tooltipped-keyword>(基于等级)并使你造成的伤害增幅8%，持续到你离开与英雄的战斗状态为止。"},"8008":{"name":"致命节奏","description":"","shortDesc":"攻击一个敌方英雄会为你提供攻击速度，至多至6层。在满层时，攻击还会附带<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'><font color='#48C4B7'>额外自适应伤害</font></lol-uikit-tooltipped-keyword>。","longDesc":"攻击一个敌方英雄会为你提供持续6秒的[6%近战 || 4%远程]攻击速度，至多至6层。在满层时，攻击还会附带[9 - 30近战 || 6 - 24远程] <lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'>额外自适应伤害，每1%额外攻击速度都会使其提升1%</lol-uikit-tooltipped-keyword>。"},"8009":{"name":"气定神闲","description":"","shortDesc":"在对一名敌方英雄造成伤害时回复少量法力值或能量值。参与击杀后会回复法力值或能量值。","longDesc":"对一个敌方英雄造成伤害时会回复6-50(远程为80%)法力值或6能量值。<br><br>参与击杀后会回复你15%的最大法力值或最大能量值。<br><br>伤害回复的冷却时间：8秒"},"8010":{"name":"征服者","description":"","shortDesc":"在攻击敌方英雄时提供适应之力。在达到12层后，将你的一部分伤害转化为等额的治疗效果。","longDesc":"普通攻击或伤害型技能在命中一名敌方英雄时会提供2层【征服者】效果，持续5秒，每层效果提供1.8-4<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'><font color='#48C4B7'>适应之力</font></lol-uikit-tooltipped-keyword>。至多可叠加12次。远程英雄的每次普攻只会提供1层效果。<br><br>在叠满层数后，你对英雄造成的8%伤害会转化为对自身的治疗效果(远程英雄的转化率为5%)。"},"8014":{"name":"致命一击","description":"","shortDesc":"对低生命值的敌方英雄造成更多伤害。","longDesc":"对生命值低于40%的英雄多造成8%伤害。"},"8017":{"name":"砍倒","description":"","shortDesc":"对高生命值的敌方英雄造成更多伤害。","longDesc":"对生命值多于60%的英雄多造成8%伤害。"},"8021":{"name":"迅捷步法","description":"","shortDesc":"攻击和移动会积攒能量层数。在100层时，你的下次攻击会治疗你并提升<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_MS'>移动速度</lol-uikit-tooltipped-keyword>。","longDesc":"攻击和移动会积攒能量层数。在100层时，你的下次攻击会充盈能量。<br><br>充盈能量的攻击会为你治疗10 - 130 (+0.1额外攻击力，+0.05法术强度)生命值并为你提供持续1秒的<speed>20%移动速度加成</speed>。<br><br>对远程英雄来说，治疗效果只有60%效能并且移动速度只有75%效能。对抗小兵时的所有治疗效果只有15%效能。"},"8105":{"name":"无情猎手","description":"","shortDesc":"<b>独特的</b><lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>会提供永久的<b>非战斗状态<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_MS'>移动速度加成</lol-uikit-tooltipped-keyword></b>。","longDesc":"提供额外的非战斗状态<speed>移动速度</speed>，数额相当于8x<i>赏金猎人</i>层数。你首次参与击杀每位独特的敌方英雄时，都会赚取一层<i>赏金猎人</i>效果。"},"8106":{"name":"终极猎人","description":"","shortDesc":"<b>独特的</b><lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>会永久为你的终极技能提供冷却缩减。","longDesc":"你的终极技能获得技能急速，数额相当于<attention>6</attention>+<attention>5</attention>x<i>赏金猎人</i>层数。你首次参与击杀每位独特的敌方英雄时，都会赚取一层<i>赏金猎人</i>效果。"},"8112":{"name":"电刑","description":"","shortDesc":"在3秒内用3个<b>独立的</b>攻击或技能命中一位英雄时，会造成额外的<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'>自适应伤害</lol-uikit-tooltipped-keyword>。","longDesc":"在3秒内用3个<b>独立的</b>攻击或技能命中一位英雄时，会造成额外的<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'><font color='#48C4B7'>自适应伤害</font></lol-uikit-tooltipped-keyword>。<br><br>伤害值：70 - 240 (+0.1额外攻击力，+0.05法术强度)。<br>冷却时间：20秒<br><br><i>“我们曾称呼他们为“雷霆领主”，是因为他们的闪电招来了灾祸。”</i>"},"8126":{"name":"恶意中伤","description":"","shortDesc":"对<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_ImpairAct'>移动或行动受损的</lol-uikit-tooltipped-keyword>敌方英雄造成额外真实伤害。","longDesc":"对<b>移动或行动受损</b>的敌人造成10~45额外真实伤害(基于等级)。<br><br>冷却时间：4秒<br><rules>会在移动受损之后触发伤害。</rules>"},"8128":{"name":"黑暗收割","description":"","shortDesc":"伤害一名低生命值的英雄时会造成<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'>自适应伤害</lol-uikit-tooltipped-keyword>并从该猎物身上收割灵魂。","longDesc":"伤害一名生命值低于50%的英雄时会造成<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'>自适应伤害</lol-uikit-tooltipped-keyword>并收割该英雄的灵魂，并将黑暗收割的伤害永久提升11。<br><br>黑暗收割伤害：30 (+11伤害x灵魂数) (+0.1额外攻击力) (+0.05法术强度)<br>冷却时间：35秒(参与击杀时重置到1.0秒)"},"8135":{"name":"寻宝猎人","description":"","shortDesc":"<b>独特的</b><lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>会基于层数提供额外的金币。 ","longDesc":"在你下次获得一层<i>赏金猎人</i>效果时提供额外的<gold>50金币</gold>。每层<i>赏金猎人</i>效果都会使提供的金币数额提升<gold>20金币</gold>，至多为<gold>130金币</gold>。<br><br>你首次参与击杀每位独特的敌方英雄时，都会赚取一层<i>赏金猎人</i>效果。"},"8137":{"name":"第六感","description":"","shortDesc":"在一段较长的冷却时间后，自动感知一个附近未被追踪且未被看见的守卫，并将其报给全队。<br><br>11级：还会使该守卫显形10秒。","longDesc":"自动感知一个附近未被追踪且未被看见的守卫，并将其报给全队。<br><br>11级：还会使这个守卫显形10秒。<br>这个效果有250秒冷却时间。"},"8139":{"name":"血之滋味","description":"","shortDesc":"在你伤害一名敌方英雄时治疗自身。","longDesc":"在你伤害一名敌方英雄时为你提供治疗效果。<br>治疗效果：16-40 (+0.1额外攻击力，+0.05法术强度)生命值(基于等级)<br><br>冷却时间：20秒"},"8140":{"name":"可怖纪念品","description":"","shortDesc":"在<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>英雄时获得1个纪念品，至多至18个。<br><br>获得基于已收集纪念品数量的6饰品急速。","longDesc":"在<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>英雄时获得1个纪念品，至多至18个。<br><br>获得基于已收集纪念品数量的6饰品急速。在那些不存在视野饰品的游戏模式中，会转而获得3召唤师技能急速。"},"8141":{"name":"深入守卫","description":"","shortDesc":"你在敌方野区布置的守卫处于<keywordMajor>深入</keywordMajor>状态，获得生命值和持续时长。<br><br>9级：布置在河道中的守卫也会处于<keywordMajor>深入</keywordMajor>状态。","longDesc":"你在敌方野区布置的守卫处于<keywordMajor>深入</keywordMajor>状态。<keywordMajor>深入</keywordMajor>守卫获得+1额外生命值并+[30 - 45]秒额外持续时长 (对饰品侦察守卫则+[45 - 150]秒)。<br><br>9级：布置在河道中的守卫也会处于<keywordMajor>深入</keywordMajor>状态。"},"8143":{"name":"猛然冲击","description":"","shortDesc":"在使用一次突进、跃击、闪烁、传送效果或离开潜行状态后，用普攻和技能对敌方英雄造成伤害时会造成额外真实伤害。","longDesc":"在使用一次突进、跃击、闪烁、传送效果或离开潜行状态后的4秒内，用普攻和技能对敌方英雄造成伤害时会基于等级造成额外的<trueDamage>20 - 80真实伤害</trueDamage>。<br><br>冷却时间：10秒"},"8210":{"name":"超然","description":"","shortDesc":"在到达以下等级时提供加成：<br>5级：+5<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_CDR'>技能急速</lol-uikit-tooltipped-keyword><br>8级：+5<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_CDR'>技能急速</lol-uikit-tooltipped-keyword><br>11级：在参与击杀敌方英雄后，使基础技能的剩余冷却时间缩短20%。","longDesc":"在到达以下等级时提供加成：<br>5级：+5<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_CDR'>技能急速</lol-uikit-tooltipped-keyword><br>8级：+5<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_CDR'>技能急速</lol-uikit-tooltipped-keyword><br>11级：在参与击杀敌方英雄后，基础技能的剩余冷却时间缩短20%。"},"8214":{"name":"召唤：艾黎","description":"","shortDesc":"你的攻击和技能会向目标派出艾黎，来对敌方英雄造成伤害或为友方英雄套上护盾。","longDesc":"用攻击或技能对敌方英雄造成伤害时，会向其派出艾黎，来造成10 - 50(基于等级)(+<scaleAP>0.05法术强度</scaleAP>) (+<scaleAD>0.1额外攻击力</scaleAD>)伤害。<br><br>在用技能强化或保护友方英雄时，会向其派出艾黎，为其提供护盾，护盾生命值为30 - 100(基于等级)(+<scaleAP>0.05法术强度</scaleAP>)(+<scaleAD>0.1额外攻击力</scaleAD>)。<br><br>艾黎在回到你的位置前无法被再次派出。"},"8224":{"name":"公理秘术","description":"","shortDesc":"你的终极技能的伤害、治疗和护盾获得提升。参与击杀一名敌方英雄后，会使你的终极技能的当前冷却时间缩短。","longDesc":"你的终极技能的伤害、治疗和护盾提升12%。<br>(群体伤害的提升幅度会降低至8%)<br><br>参与击杀一名敌方英雄后，会使你的终极技能的当前冷却时间缩短7%。"},"8226":{"name":"法力流系带","description":"","shortDesc":"用一个技能命中一名敌方英雄时，可永久使你的最大法力值提升25，提升法力的上限为250法力。<br><br>在达到250额外法力值后，每5秒回复你1%的已损失法力值。\t","longDesc":"用一个技能命中一名敌方英雄时，可永久使你的最大法力值提升25，提升法力的上限为250法力。<br><br>在达到250额外法力值后，每5秒回复你1%的已损失法力值。<br><br>冷却时间：15秒"},"8229":{"name":"奥术彗星","description":"","shortDesc":"用一个技能对一名英雄造成伤害时，会在其位置处召唤一颗彗星。","longDesc":"用一个技能对一名英雄造成伤害时，会在其位置处召唤一颗彗星，若【奥术彗星】尚未冷却，则改为减少它的剩余冷却时间。<br><br><lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'><font color='#48C4B7'>自适应伤害</font></lol-uikit-tooltipped-keyword>：30 - 130基于等级(<scaleAP>+0.05法术强度</scaleAP>和<scaleAD>+0.1额外攻击力</scaleAD>)<br>冷却时间：20 - 8秒<br><rules><br>冷却缩减：<br>单体目标技能：20%。<br>群体目标技能：10%。<br>持续伤害技能：5%。<br></rules>"},"8230":{"name":"相位猛冲","description":"","shortDesc":"用3次<b>独立</b>的攻击或技能命中一名敌方英雄时，会提供爆发性的<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_MS'>移动速度</lol-uikit-tooltipped-keyword>和减速抵抗。 ","longDesc":"在4秒内用3次攻击或<b>独立</b>的技能命中一名敌方英雄时，会提供<speed>25 - 50%移动速度</speed>（基于等级）和<status>50%减速抵抗</status>，持续3秒。移动速度加成对远程英雄的效能为75%。<br>冷却时间：30秒 - 10秒"},"8232":{"name":"水上行走","description":"","shortDesc":"在河道时提供<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_MS'>移动速度</lol-uikit-tooltipped-keyword>和法术强度或攻击力，<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'>自动适应</lol-uikit-tooltipped-keyword>。","longDesc":"在河道时，获得<speed>10移动速度</speed>并获得<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'><font color='#48C4B7'>13 - 30适应之力</font></lol-uikit-tooltipped-keyword>(基于等级)。<br><br><i>愿你如奔腾的河流一样迅捷，如受惊的峡谷迅捷蟹一样机敏。</i>"},"8233":{"name":"绝对专注","description":"","shortDesc":"在高于70%生命值时，获得额外的<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_AdaptiveDmg'>自适应伤害</lol-uikit-tooltipped-keyword>。","longDesc":"在高于70%生命值时，获得一个<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'><font color='#48C4B7'>自动适应的</font></lol-uikit-tooltipped-keyword>加成，18攻击力或30法术强度(基于等级)<br><br>在1级时提供1.8攻击力或3法术强度。"},"8234":{"name":"迅捷","description":"","shortDesc":"你身上的所有<speed>移动速度</speed>加成的效能提升7%并提供<speed>1%移动速度</speed>。","longDesc":"你身上的所有移动加成的效能提升7%并提供<speed>1%移动速度</speed>。"},"8236":{"name":"风暴聚集","description":"","shortDesc":"随着游戏的进程而获得数额不断提升的攻击力或法术强度，<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'>自动适应</lol-uikit-tooltipped-keyword>。","longDesc":"每10分钟获得法术强度或攻击力，<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'><font color='#48C4B7'>自动适应</font></lol-uikit-tooltipped-keyword>。<br><br><i>10分钟</i>: + 8法术强度 或 5攻击力<br><i>20分钟</i>: + 24法术强度 或 14攻击力<br><i>30分钟</i>: + 48法术强度 或 29攻击力<br><i>40分钟</i>: + 80法术强度 或 48攻击力<br><i>50分钟</i>: + 120法术强度 或 72攻击力<br><i>60分钟</i>: + 168法术强度 或 101攻击力<br>以此类推……"},"8237":{"name":"焦灼","description":"","shortDesc":"你每10秒内命中的第一个技能会灼烧英雄。","longDesc":"你的下一个伤害型技能在命中时会使敌方英雄燃烧，在1秒后造成20 - 40额外魔法伤害（基于等级）。<br><br>冷却时间：10秒"},"8242":{"name":"坚定","description":"","shortDesc":"在被控制时获得护甲与魔抗。","longDesc":"在被控制时和之后的2秒里获得10护甲和魔法抗性。"},"8275":{"name":"灵光披风","description":"","shortDesc":"在你施放一个召唤师技能后，为你提供一个短暂的<speed>移动速度</speed>提升，并允许你无视单位的碰撞体积。","longDesc":"在你施放一个召唤师技能后，为你提供一个<speed>移动速度</speed>提升，持续2秒，并允许你无视单位的碰撞体积。<br><br>提升：<speed>15% - 45%移动速度</speed>，基于召唤师技能的冷却时间(该召唤师技能的冷却时间越长，则提供的<speed>移动速度</speed>加成越多)。 "},"8299":{"name":"坚毅不倒","description":"","shortDesc":"当你的生命值较低时，你的攻击对英雄多造成伤害。","longDesc":"当你的生命值低于60%时，对英雄多造成5% -11%伤害。最大伤害会在30%生命值时提供。"},"8304":{"name":"神奇之鞋","description":"","shortDesc":"你在12分钟时获得免费的鞋子，但你在之前不能购买鞋子。每次<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>协助击杀</lol-uikit-tooltipped-keyword>都会让你的鞋子的到来时间提前45秒。","longDesc":"你在12分钟时获得免费的有点神奇之鞋，但你在之前不能购买鞋子。你每参与一次击杀，就会使获得鞋子的时间点提前45秒。<br><br>有点神奇之鞋可为你提供额外的<speed>10移动速度</speed>。"},"8306":{"name":"海克斯科技闪现罗网","description":"","shortDesc":"当【闪现】尚未冷却完毕时，它会被替换为<i>海克斯闪现</i>。<br><br><i>海克斯闪现</i>：引导，然后闪烁到一个新位置。","longDesc":"当【闪现】尚未冷却完毕时，它会被替换为<i>海克斯闪现</i>。<br><br><i>海克斯闪现</i>：引导2秒后闪烁到一个新位置。<br><br>冷却时间：20秒。在你进入与英雄战斗的状态时，会有一个为期10秒的冷却时间。<br>"},"8313":{"name":"三重补药","description":"","shortDesc":"在达到3级时，获得一瓶【贪财合剂】。<br>在达到6级时，获得一瓶【原力合剂】。<br>在达到9级时，获得一瓶【技能合剂】。 ","longDesc":"在达到3级时，获得一瓶【贪财合剂】。<br>在达到6级时，获得一瓶【原力合剂】。<br>在达到9级时，获得一瓶【技能合剂】。 "},"8316":{"name":"多面手","description":"","shortDesc":"每从装备中获得一种不同属性，就会获得一层【多面手】。每层为你提供<speed>1技能急速</speed>。<br><br>在5层和10层时获得额外的<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'>适应之力</lol-uikit-tooltipped-keyword>。","longDesc":"每从装备中获得一种不同属性，就会获得一层【多面手】。每层为你提供<speed>1技能急速</speed>。<br><br>在5层和10层时相应获得额外的10和25<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'>适应之力</lol-uikit-tooltipped-keyword>。"},"8321":{"name":"返现","description":"","shortDesc":"在你购买传说级装备时返还一些金币。","longDesc":"在你购买传说级装备时返还8%金币。"},"8345":{"name":"饼干配送","description":"","shortDesc":"每过2分钟获得一个免费的【饼干】，直到6分钟为止。享用或出售一个饼干可永久提升你的最大生命值并回复生命值。","longDesc":"饼干配送：每过2分钟获得一个永续意志夹心饼干，直到6分钟。<br><br>饼干可回复20+你的2%最大生命值，基于已损失生命值获得提升，至多可提升100%。消耗或出售一块饼干，都会为你永久提供30最大生命值。 "},"8347":{"name":"星界洞悉","description":"","shortDesc":"+<attention>18</attention>召唤师技能急速<br>+<attention>10</attention>装备急速","longDesc":"+<attention>18</attention>召唤师技能急速<br>+<attention>10</attention>装备急速"},"8351":{"name":"冰川增幅","description":"","shortDesc":"定身一名敌方英雄时会引发3道冰川射线来减速附近的敌人们并降低他们对你的队友们的伤害。","longDesc":"定身一名敌方英雄时会引发3道冰川射线朝着你和其他附近的英雄散发，来生成持续3(+定身效果时长)秒的霜冻地带，使敌人们减速20%(+90%每100%治疗和护盾强度)(+6%每100法术强度) (+7%每100额外攻击力)，并使敌人们对你队友（不包括你自己）造成的伤害降低15%。<br><br>冷却时间：25秒"},"8352":{"name":"时间扭曲补药","description":"","shortDesc":"药水会即刻提供一部分回复额度。","longDesc":"在享用一瓶药水时，会即时提供其40%的生命回复额度。"},"8360":{"name":"启封的秘籍","description":"","shortDesc":"在非战斗状态下置换召唤师技能。置换到独特的召唤师技能时将提升你未来进行置换的速率。","longDesc":"将你的一个已装备的召唤师技能置换成一个新的、单次使用的召唤师技能。你所置换的每个独特的召唤师技能都会使你的置换冷却时间永久降低25秒（初始置换冷却时间为@f3@秒）。<br><br>你的首次置换将在6分钟时变为可用状态。<br><rules><br>召唤师技能仅可在非战斗状态下置换。<br>在使用一个已置换的召唤师技能后，你必须置换3次以上才能再次选择第一个召唤师技能。<br>【惩戒】伤害会在置换2次召唤师技能后提升。</rules>"},"8369":{"name":"先攻","description":"","shortDesc":"在你率先发起与英雄的战斗时，造成7%额外伤害，持续3秒，并基于该额外伤害提供金币。","longDesc":"在进入与英雄战斗的0.25秒内，对一名敌方英雄进行的攻击或技能将提供10金币和<b>先攻</b>效果，持续3秒，来使你对英雄们造成<truedamage>7%</truedamage>额外<truedamage>伤害</truedamage>，并提供<gold>50% (远程英雄为35%)</gold>该额外伤害值的<gold>金币</gold>。<br><br>冷却时间：<scaleLevel>25 - 15</scaleLevel>秒"},"8401":{"name":"护盾猛击","description":"","shortDesc":"当你获得一个护盾时，你的下次对英雄发起的普攻造成额外<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'><font color='#48C4B7'>自适应</font></lol-uikit-tooltipped-keyword>伤害。","longDesc":"在你获得一个新的护盾时，你的下一次对英雄发起的普攻造成<scaleLevel>5 - 30</scaleLevel><scaleHealth>(+2.5%额外生命值)</scaleHealth><scaleMana>(+15.0%新护盾值)</scaleMana>额外<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Adaptive'><font color='#48C4B7'>自适应</font></lol-uikit-tooltipped-keyword>伤害。<br><br>在护盾消散后，你最多有2秒的时间来使用这个效果。"},"8410":{"name":"行近速率","description":"","shortDesc":"朝着附近<lol-uikit-tooltipped-keyword key=\"LinkTooltip_Description_ImpairMov\">移动受损</lol-uikit-tooltipped-keyword>的敌方英雄移动时，获得<lol-uikit-tooltipped-keyword key=\"LinkTooltip_Description_MS\">移动速度</lol-uikit-tooltipped-keyword>加成，如果移动受损是你施加的，这个加成还会提升。","longDesc":"朝着附近移动受损的敌方英雄移动时，将获得<speed>7.5%移动速度</speed>加成。朝着任一被你施加了移动受损的敌方英雄移动时，这个加成将提升至<speed>15%移动速度</speed>。<br><br>来自友军控制效果的激活距离：1000"},"8429":{"name":"调节","description":"","shortDesc":"在12分钟后获得+8护甲和+8魔抗，并使你的护甲和魔抗提升3%。","longDesc":"在12分钟后获得+8护甲和+8魔抗，并使你的护甲和魔抗提升3%。"},"8437":{"name":"不灭之握","description":"","shortDesc":"在战斗中每过4秒，你对一个英雄发起的下一次普攻将会造成额外魔法伤害、治疗你、并永久提升你的生命值。","longDesc":"在战斗中每过4秒，你对一个英雄发起的下一次普攻将会：<li>造成相当于你3.5%最大生命值的额外魔法伤害<li>治疗你1.3%的最大生命值<li>你的生命值永久提升5<br><rules><i>远程英雄：</i>伤害、治疗效果和提升的永久生命值的效能为40%。</rules>"},"8439":{"name":"余震","description":"","shortDesc":"在你<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Immobilize'>定身</lol-uikit-tooltipped-keyword>一个敌方英雄后提供防御属性，稍后会在你的周围造成爆发性的魔法伤害。","longDesc":"在定身住一名敌方英雄后，使你的护甲和魔法抗性提升，数额为35+你80%的额外双抗，持续2.5秒。随后会爆炸，对附近的敌人造成魔法伤害。<br><br>伤害值：25 - 120 (+你8%的额外生命值)<br>冷却时间：20秒<br><br>来自余震的双抗加成封顶值：80-150(基于等级)<br>"},"8444":{"name":"复苏之风","description":"","shortDesc":"在受到来自一名敌方英雄的伤害后，会持续治疗一些已损失生命值。","longDesc":"在你受到来自一名敌方英雄伤害之后，你会在10秒里持续回复生命值，总额相当于你4%已损失生命值。"},"8446":{"name":"爆破","description":"","shortDesc":"当位于防御塔附近时，持续充能一次针对防御塔的强力攻击。","longDesc":"当位于防御塔600码内时，在3秒里持续充能一次针对防御塔的强力攻击。充能攻击造成100(+你35%最大生命值)额外伤害。<br><br>冷却时间：45秒"},"8451":{"name":"过度生长","description":"","shortDesc":"在附近有小兵或野怪死亡时获得永久最大生命值。","longDesc":"你附近每有8个野怪或小兵死亡，就会使你永久获得3最大生命值。<br><br>在你吸收了120个野怪或小兵时，提供一个额外的3.5%最大生命值。"},"8453":{"name":"复苏","description":"","shortDesc":"获得5%治疗和护盾强度。<br><br>你对低于40%生命值的目标施放或获得的治疗效果和护盾效果会增强10%。","longDesc":"获得5%治疗和护盾强度。<br><br>你对低于40%生命值的目标施放或获得的治疗效果和护盾效果会增强10%。"},"8463":{"name":"生命源泉","description":"","shortDesc":"<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_ImpairMov'>干扰</lol-uikit-tooltipped-keyword>一个敌方英雄的移动可治疗附近的友方英雄们。 ","longDesc":"干扰敌方英雄的移动可为你和附近生命值最低的友方英雄回复<healing>@BaseHeal@生命值</healing>。<br><br>远程英雄的使用效能为70%。<br><br>冷却时间：20秒"},"8465":{"name":"守护者","description":"","shortDesc":"守护你选作技能目标的友军和那些距离你非常近的友军们。如果你和一个被守护的友军即将承受伤害，那么你们两个都会获得一层护盾。","longDesc":"<i>守护</i>距离你350码内的友军，以及被你选为技能目标的友军2.5秒。当<i>守护</i>持续时，如果你或该友军在<i>守护</i>持续期间承受的伤害超过一定数额，那么你们两个都会获得一层持续1.5秒的护盾。<br><br>冷却时间：<scaleLevel>90 ~40</scaleLevel>秒<br>护盾值：<scaleLevel>45~180</scaleLevel>+你<scaleAP>25%</scaleAP>法术强度+你<scalehealth>5%</scalehealth>额外生命值。<br>触发阈值：<scaleLevel>50~165</scaleLevel>折后伤害。"},"8473":{"name":"骸骨镀层","description":"","shortDesc":"在承受来自一名敌方英雄的伤害后，你所受的下3次来自英雄的技能或攻击将少造成30-60伤害(基于等级)。<br><br>持续时长：1.5秒<br>冷却时间：55秒","longDesc":"在承受来自一名敌方英雄的伤害后，你所受的下3次来自英雄的技能或攻击将少造成30-60伤害(基于等级)。<br><br>持续时长：1.5秒<br>冷却时间：55秒"},"8992":{"name":"冥火之触","description":"","shortDesc":"用一个技能对一名英雄造成伤害时，会持续灼烧该英雄。","longDesc":"用一个技能对一名英雄造成伤害时，会灼烧其造成每秒1 - 10 基于等级 (+<scaleAP>0.03法术强度</scaleAP>) (+<scaleAD>0.08额外攻击力</scaleAD>)自适应伤害。在灼烧3秒之后，如果该目标仍在着火状态，则这个灼烧的伤害提升100%。<br><rules><br>持续时长：<br>单体目标技能：4秒<br>群体目标技能：2秒<br>持续伤害技能：1秒<br></rules>"},"9101":{"name":"吸收生命力","description":"","shortDesc":"击杀目标后治疗你。","longDesc":"击杀目标后回复你@HealAmount@生命值。"},"9103":{"name":"传说：血统","description":"","shortDesc":"<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>敌方英雄会永久提升<b>生命偷取</b>。直到达到上限。一旦达到上限，就会提升你的最大生命值。相对其它传说符文来说，前期更弱但后期更强。","longDesc":"每层<i>传说</i>效果提供<scaleAD>0.45%生命偷取</scaleAD>(<statGood>最大层数：15</statGood>)。在满层<i>传说</i>后，提供<scaleHealth>85最大生命值</scaleHealth>。<br><br>赚取<i>传说</i>层数进度的方式为：参与击杀英雄，参与击杀史诗级野怪、击杀大型野怪，击杀小兵。"},"9104":{"name":"传说：欢欣","description":"","shortDesc":"<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>敌人将提供永久的<b>攻击速度</b>。","longDesc":"获得3%攻击速度，此外每层<i>传奇</i>效果额外提供1.5%攻击速度(<statGood>最大层数：10</statGood>)。<br><br>赚取<i>传奇</i>层数进度的方式为：参与击杀英雄，参与击杀史诗级野怪，击杀大型野怪，击杀小兵。"},"9105":{"name":"传说：急速","description":"","shortDesc":"<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>敌人将提供永久的基础技能<b>急速</b>。 ","longDesc":"每层<i>传说</i>效果提供1.5基础技能急速(<statGood>最大层数：10</statGood>)。<br><br>赚取<i>传说</i>层数进度的方式为：参与击杀英雄，参与击杀史诗级野怪，击杀大型野怪，击杀小兵。"},"9111":{"name":"凯旋","description":"","shortDesc":"<lol-uikit-tooltipped-keyword key='LinkTooltip_Description_Takedown'>参与击杀</lol-uikit-tooltipped-keyword>会回复你5%的已损失生命值并提供额外20金币。","longDesc":"参与击杀会回复你5%已损失生命值，你2.5%最大生命值，并提供额外的20金币。<br><br><hr><br><i>“最危险的游戏带来最伟大的荣光。”<br>—诺克萨斯清算人</i>"},"9923":{"name":"丛刃","description":"","shortDesc":"在攻击敌方英雄时，提供大幅攻击速度给最先的3次攻击。","longDesc":"在攻击敌方英雄时，提供160%(远程英雄为80%)攻击速度给最先的3次攻击。<br><br>每次攻击的间隔不能超过3秒，否则这个效果就会结束。<br><br>冷却时间：10秒。<br><br><rules>被重置的攻击会使攻击次数上限提升1。<br>允许你暂时溢出你的攻击速度上限。</rules>"}}"#;

#[derive(Debug, Clone)]
struct RuneMeta {
    name: String,
    description: String,
}

fn rune_meta_table() -> &'static HashMap<i64, RuneMeta> {
    static TABLE: OnceLock<HashMap<i64, RuneMeta>> = OnceLock::new();
    TABLE.get_or_init(|| {
        #[derive(serde::Deserialize)]
        struct Entry {
            name: String,
            #[serde(default)]
            description: String,
            #[serde(default, rename = "shortDesc")]
            short_desc: String,
            #[serde(default, rename = "longDesc")]
            long_desc: String,
        }
        let Ok(raw) = serde_json::from_str::<HashMap<String, Entry>>(RUNE_META_JSON) else {
            return HashMap::new();
        };
        raw.into_iter()
            .filter_map(|(id, entry)| {
                let id = id.parse::<i64>().ok()?;
                Some((
                    id,
                    RuneMeta {
                        name: entry.name,
                        description: pick_tooltip_text(TooltipTextSource {
                            description: &entry.description,
                            desc: "",
                            long_desc: &entry.long_desc,
                            short_desc: &entry.short_desc,
                        }),
                    },
                ))
            })
            .collect()
    })
}

#[derive(Clone, Copy)]
struct TooltipTextSource<'a> {
    description: &'a str,
    desc: &'a str,
    long_desc: &'a str,
    short_desc: &'a str,
}

/// 旧版真实 tooltip 完整度口径：longDesc / description 非空时优先展示完整文本
/// （旧版实测 恶意中伤、绝对专注、血之滋味、电刑 均显示 longDesc 数值/冷却/说明），
/// 缺失时再降级到 shortDesc，保证按资产元数据自动选择、无硬编码。
fn pick_tooltip_text(source: TooltipTextSource<'_>) -> String {
    for value in [
        source.long_desc,
        source.description,
        source.desc,
        source.short_desc,
    ] {
        if !value.trim().is_empty() {
            return value.to_owned();
        }
    }
    String::new()
}

fn rune_meta(id: i64) -> Option<&'static RuneMeta> {
    rune_meta_table().get(&id)
}

/// 将 LCU 富文本说明转为 tooltip 可读纯文本（去标签/实体）。
fn clean_rune_text(raw: &str) -> String {
    // 旧版 normalizeRiotTooltipText：实体→换行标签→模板占位→去标签→空白归一。
    let mut text = raw.replace("\r\n", "\n").replace('\r', "\n");
    text = decode_html_entities(&text);
    for needle in ["<br>", "<br/>", "<br />"] {
        text = replace_ci(&text, needle, "\n");
    }
    for needle in [
        "</p>",
        "</div>",
        "</li>",
        "</ul>",
        "</ol>",
        "</tr>",
        "</table>",
        "</maintext>",
        "</stats>",
        "</rules>",
    ] {
        text = replace_ci(&text, needle, "\n");
    }
    // {{template}} / @value@ / %i:value%
    while let (Some(start), Some(close)) = (text.find("{{"), text.find("}}")) {
        if close < start {
            break;
        }
        text.replace_range(start..close + 2, "");
    }
    while let Some(first) = text.find('@') {
        if let Some(second) = text[first + 1..].find('@') {
            text.replace_range(first..first + second + 2, "");
        } else {
            break;
        }
    }
    while let Some(first) = text.find("%i:") {
        if let Some(end) = text[first + 3..].find('%') {
            text.replace_range(first..first + end + 4, "");
        } else {
            break;
        }
    }
    // 去剩余标签，保留文本。
    let mut stripped = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => stripped.push(ch),
            _ => {}
        }
    }
    // 空白/换行归一（旧版：空格压缩、行首尾去空格、2+ 换行压成 1、trim）。
    let mut lines: Vec<String> = Vec::new();
    for line in stripped.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn decode_html_entities(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        let mut entity = String::new();
        while let Some(next) = chars.peek().copied() {
            if next == ';' || entity.len() > 12 {
                if next == ';' {
                    chars.next();
                }
                break;
            }
            entity.push(next);
            chars.next();
        }
        let decoded = match entity.as_str() {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "nbsp" => Some(' '),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(decoded) = decoded {
            out.push(decoded);
        }
    }
    out
}

fn replace_ci(haystack: &str, needle: &str, replacement: &str) -> String {
    let mut text = haystack.to_owned();
    loop {
        let lower = text.to_lowercase();
        let Some(position) = lower.find(needle) else {
            break;
        };
        text.replace_range(position..position + needle.len(), replacement);
    }
    text
}

/// 生成真实灰度 ColorImage（启动加载时一次；选中/悬停用彩色原图）。
fn grayscale_color_image(image: &ColorImage) -> ColorImage {
    let mut rgba = Vec::with_capacity(image.pixels.len() * 4);
    for pixel in &image.pixels {
        let [r, g, b, a] = pixel.to_array();
        let luma = ((u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000) as u8;
        rgba.extend_from_slice(&[luma, luma, luma, a]);
    }
    ColorImage::from_rgba_unmultiplied(image.size, &rgba)
}

/// OP.GG 详情页图标路径映射（LCU JSON：spells/items/perks/styles）。
#[derive(Default, Clone)]
struct IconMaps {
    spells: HashMap<i64, String>,
    items: HashMap<i64, String>,
    perks: HashMap<i64, String>,
    perk_gray: HashMap<i64, ColorImage>,
}

fn load_icon_maps() -> IconMaps {
    let mut maps = IconMaps::default();
    let sidecar = rp_client::LcuSidecar::connect();
    let parse_gray = |maps: &mut IconMaps| {
        for &id in rune_meta_table().keys() {
            let image =
                crate::asset_local::lookup_with(AssetKind::Perk, id, crate::assets::decode_avatar)
                    .or_else(|| {
                        let bytes = sidecar.as_ref()?.asset_bytes(maps.perks.get(&id)?).ok()?;
                        crate::assets::decode_avatar(&bytes)
                    });
            if let Some(image) = image {
                maps.perk_gray.insert(id, grayscale_color_image(&image));
            }
        }
    };
    let Some(sidecar) = sidecar.as_ref() else {
        parse_gray(&mut maps);
        return maps;
    };
    let parse = |path: &str, map: &mut HashMap<i64, String>| {
        let Ok(text) = sidecar.asset_json(path) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return;
        };
        let Some(entries) = value.as_array() else {
            return;
        };
        for entry in entries {
            let Some(id) = entry.get("id").and_then(serde_json::Value::as_i64) else {
                continue;
            };
            let Some(icon) = entry.get("iconPath").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if icon.starts_with('/') {
                map.insert(id, icon.to_owned());
            }
        }
    };
    parse(
        "/lol-game-data/assets/v1/summoner-spells.json",
        &mut maps.spells,
    );
    parse("/lol-game-data/assets/v1/items.json", &mut maps.items);
    parse("/lol-game-data/assets/v1/perks.json", &mut maps.perks);
    // 真实灰度变体：按符文元数据 id 预取一次，UI 线程启动时上传并缓存纹理。
    parse_gray(&mut maps);
    // perkstyles.json 在部分版本是 {"styles":[...]}，兼容对象形态。
    if let Ok(text) = sidecar.asset_json("/lol-game-data/assets/v1/perkstyles.json") {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(entries) = value
                .as_array()
                .or_else(|| value.get("styles").and_then(|v| v.as_array()))
            {
                for entry in entries {
                    let Some(id) = entry.get("id").and_then(serde_json::Value::as_i64) else {
                        continue;
                    };
                    let Some(icon) = entry.get("iconPath").and_then(serde_json::Value::as_str)
                    else {
                        continue;
                    };
                    if icon.starts_with('/') {
                        maps.perks.insert(id, icon.to_owned());
                    }
                }
            }
        }
    }
    maps
}

/// 数据来源：真实上游（默认）或显式离线夹具（仅 RANKPEEK_OPGG_OFFLINE=1 / 单测，标非实时）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DataSource {
    Live,
    Offline,
}

/// 当前面板数据的来源元信息：UI 据此明示 实时/缓存/离线、实际版本与拉取时间。
#[derive(Clone, Debug)]
struct DataMeta {
    version: String,
    fetched_local: String,
    fetched_at_ms: i64,
    from_cache: bool,
    stale: bool,
    stale_reason: Option<OpggError>,
}

impl DataMeta {
    fn from_fetched<T>(fetched: &OpggFetched<T>) -> Self {
        Self {
            version: fetched.version.clone(),
            fetched_local: fetched.fetched_local.clone(),
            fetched_at_ms: fetched.fetched_at_ms,
            from_cache: fetched.from_cache,
            stale: fetched.stale,
            stale_reason: fetched.stale_error,
        }
    }

    fn offline() -> Self {
        Self {
            version: "16.23".to_owned(),
            fetched_local: String::new(),
            fetched_at_ms: 0,
            from_cache: true,
            stale: false,
            stale_reason: None,
        }
    }

    /// 两行紧凑标注（分析/测试/证据日志用）：(来源+版本, 拉取时间或快照说明)。
    fn notice_lines(&self) -> (String, String) {
        if self.fetched_local.is_empty() {
            (
                "离线夹具 · 非实时".to_owned(),
                format!("OP.GG {} 快照", self.version),
            )
        } else {
            let kind = if self.stale {
                "缓存(网络失败)"
            } else if self.from_cache {
                "缓存"
            } else {
                "实时"
            };
            (
                format!("{kind} · OP.GG {}", self.version),
                format!("拉取 {}", self.fetched_local),
            )
        }
    }

    fn notice(&self) -> String {
        let (line1, line2) = self.notice_lines();
        format!("{line1} · {line2}")
    }
}

fn env_text(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 隔离缓存根解析：RANKPEEK_OPGG_CACHE_DIR > RANKPEEK_UI_DATA_ROOT/opgg-cache >
/// LOCALAPPDATA/RankPeek/opgg-cache（产品默认，不触碰用户桌面/游戏/安装目录）。
fn opgg_cache_dir() -> Option<PathBuf> {
    if let Some(dir) = env_text("RANKPEEK_OPGG_CACHE_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Some(root) = env_text("RANKPEEK_UI_DATA_ROOT") {
        return Some(PathBuf::from(root).join("opgg-cache"));
    }
    env_text("LOCALAPPDATA")
        .or_else(|| env_text("APPDATA"))
        .map(|base| PathBuf::from(base).join("RankPeek").join("opgg-cache"))
}

fn initial_data_source() -> DataSource {
    if cfg!(test) {
        DataSource::Offline
    } else if env_text("RANKPEEK_OPGG_OFFLINE").as_deref() == Some("1") {
        DataSource::Offline
    } else {
        DataSource::Live
    }
}

/// 取证脚本（仅环境变量，正常产品为空）：
/// RANKPEEK_OPGG_SCRIPT="800:select:103,1600:mode:arena,2600:select:86"
/// 每步 "延迟毫秒:动作"；动作 select:<id> / mode:<code> / tier:<code> / position:<code> / back / refresh / follow。
fn parse_script_env() -> Vec<(u64, String)> {
    let Some(raw) = env_text("RANKPEEK_OPGG_SCRIPT") else {
        return Vec::new();
    };
    raw.split(',')
        .filter_map(|part| {
            let mut pieces = part.trim().splitn(2, ':');
            let delay = pieces.next()?.trim().parse::<u64>().ok()?;
            let action = pieces.next()?.trim().to_owned();
            (!action.is_empty()).then_some((delay, action))
        })
        .collect()
}

fn reopen_delay_ms() -> Option<u64> {
    env_text("RANKPEEK_OPGG_REOPEN_MS").and_then(|value| value.parse::<u64>().ok())
}

type ListResponse = (
    u64,
    Mode,
    Tier,
    Result<OpggFetched<OpggChampionList>, OpggError>,
);
type DetailResponse = (
    u64,
    i32,
    Mode,
    Tier,
    Position,
    Result<OpggFetched<OpggChampionDetail>, OpggError>,
);

/// OP.GG 窗口状态（App 持有；默认关闭，首次打开时按数据源拉取真实榜单/离线夹具）。
pub struct OpggWindowState {
    open: bool,
    focus_requested: bool,
    source: DataSource,
    client: OpggClient,
    mode: Mode,
    tier: Tier,
    position: Position,
    search: String,
    champion_filter: i32,
    open_select: Option<SelectKind>,
    list: Option<OpggChampionList>,
    list_meta: Option<DataMeta>,
    list_loading: bool,
    list_error: Option<String>,
    selected: Option<SelectedChampion>,
    detail: Option<OpggChampionDetail>,
    detail_meta: Option<DataMeta>,
    detail_loading: bool,
    detail_error: Option<String>,
    status: String,
    follow_current: bool,
    list_generation: u64,
    icons: Option<IconMaps>,
    icon_rx: Option<mpsc::Receiver<IconMaps>>,
    rune_gray_tex: HashMap<i64, TextureHandle>,
    detail_expanded: Vec<String>,
    rune_index: usize,
    detail_scroll_reset: bool,
    auto_open_attempted: bool,
    opened_at: Option<Instant>,
    initial_query_applied: bool,
    list_seq: u64,
    detail_seq: u64,
    list_rx: Option<mpsc::Receiver<ListResponse>>,
    detail_rx: Option<mpsc::Receiver<DetailResponse>>,
    script: Vec<(u64, String)>,
    script_index: usize,
    script_started: Option<Instant>,
    reopen_after_ms: Option<u64>,
    reopen_done: bool,
    reopen_count: u32,
    last_evidence_dump: String,
}

impl Default for OpggWindowState {
    fn default() -> Self {
        Self {
            open: false,
            focus_requested: false,
            source: initial_data_source(),
            client: OpggClient::new(opgg_cache_dir()),
            mode: Mode::Ranked,
            tier: Tier::EmeraldPlus,
            position: Position::Mid,
            search: String::new(),
            champion_filter: 0,
            open_select: None,
            list: None,
            list_meta: None,
            list_loading: false,
            list_error: None,
            selected: None,
            detail: None,
            detail_meta: None,
            detail_loading: false,
            detail_error: None,
            status: String::new(),
            follow_current: true,
            list_generation: 0,
            icons: None,
            icon_rx: None,
            rune_gray_tex: HashMap::new(),
            detail_expanded: Vec::new(),
            rune_index: 0,
            detail_scroll_reset: true,
            auto_open_attempted: false,
            opened_at: None,
            initial_query_applied: false,
            list_seq: 0,
            detail_seq: 0,
            list_rx: None,
            detail_rx: None,
            script: parse_script_env(),
            script_index: 0,
            script_started: None,
            reopen_after_ms: reopen_delay_ms(),
            reopen_done: false,
            reopen_count: 0,
            last_evidence_dump: String::new(),
        }
    }
}

impl OpggWindowState {
    /// 打开窗口（重复调用幂等：复用同一视图/数据、不重新拉取；仅在窗口关闭后首次打开时初始化）。
    pub fn open(&mut self) {
        let was_open = self.open;
        self.open = true;
        self.focus_requested = false;
        if !was_open || self.opened_at.is_none() {
            self.opened_at = Some(Instant::now());
        }
        if !self.initial_query_applied {
            self.initial_query_applied = true;
            // 证据/自动化辅助：宿主前台锁导致键盘注入不可靠时，用测试环境变量预置搜索词，
            // 其余路径与手动输入完全一致（不改变用户可见行为）。
            if let Ok(search) = std::env::var("RANKPEEK_OPGG_SEARCH") {
                if !search.is_empty() {
                    self.search = search;
                }
            }
            if self.script_started.is_none() {
                self.script_started = Some(Instant::now());
            }
            self.apply_initial_env();
        } else if self.list.is_none() && self.selected.is_none() && self.list_rx.is_none() {
            self.start_list_request(false);
        }
        if self.icons.is_none() && self.icon_rx.is_none() {
            let (tx, rx) = mpsc::channel();
            self.icon_rx = Some(rx);
            let _ = std::thread::Builder::new()
                .name("rp-opgg-icons".to_owned())
                .spawn(move || {
                    let _ = tx.send(load_icon_maps());
                });
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 取证辅助：首开时按环境变量指定模式/段位/位置/英雄与是否强制刷新（正常产品全为空）。
    fn apply_initial_env(&mut self) {
        let force = env_text("RANKPEEK_OPGG_FORCE_REFRESH").as_deref() == Some("1");
        if let Some(mode) = env_text("RANKPEEK_OPGG_MODE").and_then(|code| Mode::from_code(&code)) {
            self.mode = mode;
            self.tier = mode.default_tier();
            self.position = mode.default_position();
            self.follow_current = false;
        }
        if self.mode == Mode::Ranked {
            if let Some(tier) =
                env_text("RANKPEEK_OPGG_TIER").and_then(|code| Tier::from_code(&code))
            {
                self.tier = tier;
            }
            if let Some(position) =
                env_text("RANKPEEK_OPGG_POSITION").and_then(|code| Position::from_code(&code))
            {
                self.position = position;
            }
        }
        let select = env_text("RANKPEEK_OPGG_SELECT")
            .and_then(|value| value.parse::<i32>().ok())
            .filter(|id| *id > 0);
        if let Some(champion_id) = select {
            self.follow_current = false;
            self.champion_filter = champion_id;
            self.select_impl(champion_id, 0, 0, None, Vec::new(), force, true);
        } else {
            self.start_list_request(force);
        }
    }

    /// 离线夹具列表（仅离线模式/单测；同步，UI 标注“离线夹具·非实时”）。
    fn load_list(&mut self) {
        self.list = evidence_list().or_else(|| offline_list(self.mode.code(), self.tier.code()));
        self.list_meta = Some(DataMeta::offline());
        self.list_loading = false;
        self.list_error = None;
        self.status = if self.list.is_some() {
            String::new()
        } else {
            format!(
                "{} / {} 离线夹具未覆盖（非实时）",
                self.mode.label(),
                self.tier.label()
            )
        };
    }

    fn start_list_request(&mut self, force: bool) {
        self.list_error = None;
        match self.source {
            DataSource::Offline => self.load_list(),
            DataSource::Live => {
                self.list_seq = self.list_seq.wrapping_add(1);
                let seq = self.list_seq;
                self.list_loading = true;
                self.status.clear();
                self.detail_error = None;
                let (tx, rx) = mpsc::channel();
                self.list_rx = Some(rx);
                let client = self.client.clone();
                let (mode, tier) = (self.mode, self.tier);
                let _ = std::thread::Builder::new()
                    .name("rp-opgg-list".to_owned())
                    .spawn(move || {
                        let result = client.fetch_list(mode.code(), tier.code(), force);
                        let _ = tx.send((seq, mode, tier, result));
                    });
            }
        }
    }

    /// 旧版 refreshActiveOpggPanel：详情页按当前英雄+筛选重载，列表页按当前筛选重载，均不清筛选。
    fn refresh_current_panel(&mut self) {
        if let Some(selected) = self.selected.clone() {
            self.select_impl(
                selected.champion_id,
                selected.rank,
                selected.tier,
                selected.stats,
                selected.counters,
                true,
                false,
            );
        } else {
            self.start_list_request(true);
        }
    }

    /// 错误态“重试”：详情无数据时重取详情，列表无数据时重取列表（均为强制刷新）。
    fn retry_current_panel(&mut self) {
        self.refresh_current_panel();
    }

    /// 手动切换筛选（旧版 handleModeFilterChange / handleRankFilterChange）：
    /// 关闭跟随；清空旧面板并作废旧请求（防串页）；详情页保留英雄并重载详情，列表页重载列表。
    fn apply_filter_change(&mut self) {
        let selected = self.selected.clone();
        self.list = None;
        self.list_meta = None;
        self.list_error = None;
        self.list_loading = false;
        self.list_seq = self.list_seq.wrapping_add(1);
        self.list_rx = None;
        self.selected = None;
        self.detail = None;
        self.detail_meta = None;
        self.detail_error = None;
        self.detail_loading = false;
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self.detail_rx = None;
        if let Some(selected) = selected {
            self.champion_filter = selected.champion_id;
            self.select_impl(
                selected.champion_id,
                selected.rank,
                selected.tier,
                selected.stats,
                selected.counters,
                false,
                true,
            );
        } else {
            self.champion_filter = 0;
            self.start_list_request(false);
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        self.follow_current = false;
        self.mode = mode;
        self.tier = mode.default_tier();
        self.position = mode.default_position();
        self.apply_filter_change();
    }

    fn set_tier(&mut self, tier: Tier) {
        self.follow_current = false;
        self.tier = tier;
        self.apply_filter_change();
    }

    fn set_position(&mut self, position: Position) {
        self.follow_current = false;
        self.position = position;
        self.apply_filter_change();
    }

    /// 旧版 showListPanel：返回列表、清英雄筛选、列表从顶部重新渲染（旧版 v-if 销毁滚动容器）。
    fn back_to_list(&mut self) {
        self.detail_scroll_reset = true;
        self.selected = None;
        self.detail = None;
        self.detail_meta = None;
        self.detail_error = None;
        self.detail_loading = false;
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self.detail_rx = None;
        self.champion_filter = 0;
        self.status.clear();
        self.list_generation = self.list_generation.wrapping_add(1);
        if self.list.is_none() {
            if self.source == DataSource::Offline || self.list_error.is_none() {
                self.start_list_request(false);
            } else {
                self.status = self.list_error.clone().unwrap_or_default();
            }
        }
    }

    fn select(
        &mut self,
        champion_id: i32,
        rank: i32,
        tier: i32,
        stats: Option<OpggStats>,
        counters: Vec<i32>,
    ) {
        self.select_impl(champion_id, rank, tier, stats, counters, false, true);
    }

    fn select_impl(
        &mut self,
        champion_id: i32,
        rank: i32,
        tier: i32,
        stats: Option<OpggStats>,
        counters: Vec<i32>,
        force: bool,
        clear: bool,
    ) {
        self.detail_expanded.clear();
        self.rune_index = 0;
        self.detail_scroll_reset = true;
        self.selected = Some(SelectedChampion {
            champion_id,
            rank,
            tier,
            stats,
            counters,
        });
        self.detail_error = None;
        if clear {
            self.detail = None;
            self.detail_meta = None;
        }
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self.detail_rx = None;
        match self.source {
            DataSource::Offline => {
                self.detail = evidence_detail(champion_id).or_else(|| offline_detail(champion_id));
                self.detail_meta = self.detail.as_ref().map(|_| DataMeta::offline());
                self.detail_loading = false;
                self.status = if self.detail.is_some() {
                    String::new()
                } else {
                    format!("该英雄暂无离线详情夹具（非实时）· {OFFLINE_SOURCE_LABEL}")
                };
                if clear {
                    self.detail_scroll_reset = true;
                }
            }
            DataSource::Live => {
                self.detail_loading = true;
                if clear {
                    self.status.clear();
                }
                let seq = self.detail_seq;
                let (mode, tier_c, position) = (self.mode, self.tier, self.position);
                let (tx, rx) = mpsc::channel();
                self.detail_rx = Some(rx);
                let client = self.client.clone();
                let _ = std::thread::Builder::new()
                    .name("rp-opgg-detail".to_owned())
                    .spawn(move || {
                        let result = client.fetch_detail(
                            champion_id,
                            mode.code(),
                            tier_c.code(),
                            position.code(),
                            force,
                        );
                        let _ = tx.send((seq, champion_id, mode, tier_c, position, result));
                    });
            }
        }
    }

    fn follow_current(&mut self, snapshot: &ClientSnapshot) {
        self.follow_current = true;
        // 旧版 buildOpggChampionQuery：无对局时 mode 归 ranked 并用默认段位/分路，不弹错误；
        // 有对局时按队列映射模式。
        self.mode = mode_from_queue_id(snapshot.queue_id);
        self.tier = self.mode.default_tier();
        self.position = self.mode.default_position();
        self.search.clear();
        // 切到当前对局：清空旧面板并作废旧请求，避免闪现旧榜单/旧详情。
        self.list = None;
        self.list_meta = None;
        self.list_error = None;
        self.list_loading = false;
        self.list_seq = self.list_seq.wrapping_add(1);
        self.list_rx = None;
        self.selected = None;
        self.detail = None;
        self.detail_meta = None;
        self.detail_error = None;
        self.detail_loading = false;
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self.detail_rx = None;
        self.status.clear();
        let champion_id = snapshot
            .champ_select
            .as_ref()
            .map(|session| {
                session
                    .my_team
                    .iter()
                    .chain(session.their_team.iter())
                    .find(|player| player.cell_id == session.local_player_cell_id)
                    .map(|player| {
                        if player.champion_id > 0 {
                            player.champion_id
                        } else {
                            player.champion_pick_intent
                        }
                    })
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        if champion_id > 0 {
            self.champion_filter = champion_id;
            self.select_impl(champion_id, 0, 0, None, Vec::new(), false, true);
        } else {
            self.champion_filter = 0;
            self.start_list_request(false);
        }
    }

    fn champion_options(&self) -> Vec<(i32, String)> {
        let Some(list) = self.list.as_ref() else {
            return Vec::new();
        };
        let mut options: Vec<(i32, String)> = list
            .items
            .iter()
            .map(|item| {
                (
                    item.champion_id,
                    champions::display_name(item.champion_id as u64),
                )
            })
            .collect();
        options.sort_by(|left, right| left.1.cmp(&right.1));
        options
    }

    // ---------------------------- 异步结果应用/防串页 ----------------------------

    fn poll_workers(&mut self) {
        if let Some(rx) = self.list_rx.take() {
            match rx.try_recv() {
                Ok((seq, mode, tier, result)) => {
                    if seq == self.list_seq && mode == self.mode && tier == self.tier {
                        self.apply_list_response(seq, mode, tier, result);
                    }
                    // 响应不属于当前筛选：直接丢弃，绝不回填（防串页）。
                }
                Err(mpsc::TryRecvError::Empty) => self.list_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.list_loading {
                        self.list_loading = false;
                        self.list = None;
                        self.list_meta = None;
                        let error = OpggError::Network;
                        self.list_error = Some(error.to_string());
                        self.status = error.to_string();
                    }
                }
            }
        }
        if let Some(rx) = self.detail_rx.take() {
            match rx.try_recv() {
                Ok((seq, champion_id, mode, tier, position, result)) => {
                    let current = self
                        .selected
                        .as_ref()
                        .is_some_and(|selected| selected.champion_id == champion_id)
                        && self.mode == mode
                        && self.tier == tier
                        && self.position == position;
                    if seq == self.detail_seq && current {
                        self.apply_detail_response(seq, champion_id, mode, tier, position, result);
                    }
                    // 切英雄/切筛选后到达的旧详情：丢弃（防串页）。
                }
                Err(mpsc::TryRecvError::Empty) => self.detail_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.detail_loading {
                        self.detail_loading = false;
                        self.detail = None;
                        self.detail_meta = None;
                        let error = OpggError::Network;
                        self.detail_error = Some(error.to_string());
                        self.status = error.to_string();
                    }
                }
            }
        }
    }

    fn apply_list_response(
        &mut self,
        _seq: u64,
        _mode: Mode,
        _tier: Tier,
        result: Result<OpggFetched<OpggChampionList>, OpggError>,
    ) {
        self.list_loading = false;
        self.list_rx = None;
        match result {
            Ok(fetched) => {
                let stale_error = if fetched.stale {
                    fetched.stale_error
                } else {
                    None
                };
                let meta = DataMeta::from_fetched(&fetched);
                self.list_error = stale_error.map(|error| error.to_string());
                self.list = Some(fetched.data);
                self.list_meta = Some(meta);
                self.status.clear();
            }
            Err(error) => {
                self.list = None;
                self.list_meta = None;
                self.list_error = Some(error.to_string());
                self.status = error.to_string();
            }
        }
    }

    fn apply_detail_response(
        &mut self,
        _seq: u64,
        _champion_id: i32,
        _mode: Mode,
        _tier: Tier,
        _position: Position,
        result: Result<OpggFetched<OpggChampionDetail>, OpggError>,
    ) {
        self.detail_loading = false;
        self.detail_rx = None;
        match result {
            Ok(fetched) => {
                let stale_error = if fetched.stale {
                    fetched.stale_error
                } else {
                    None
                };
                let meta = DataMeta::from_fetched(&fetched);
                self.detail_error = stale_error.map(|error| error.to_string());
                self.detail = Some(fetched.data);
                self.detail_meta = Some(meta);
                self.status.clear();
            }
            Err(error) => {
                self.detail = None;
                self.detail_meta = None;
                self.detail_error = Some(error.to_string());
                self.status = error.to_string();
            }
        }
    }

    fn current_loading(&self) -> bool {
        if self.selected.is_some() {
            self.detail_loading
        } else {
            self.list_loading
        }
    }

    fn list_retryable(&self) -> bool {
        self.selected.is_none()
            && self.list.is_none()
            && !self.list_loading
            && self.list_error.is_some()
    }

    fn detail_retryable(&self) -> bool {
        self.selected.is_some()
            && self.detail.is_none()
            && !self.detail_loading
            && self.detail_error.is_some()
    }

    /// 工具栏两行状态：来源/版本 + 拉取时间（或离线/读取中/失败），以及是否用警示色。
    fn current_notice_lines(&self) -> (String, String, bool) {
        if self.selected.is_some() {
            if self.detail_loading {
                return match self.detail_meta.as_ref() {
                    Some(meta) => {
                        let (line1, line2) = meta.notice_lines();
                        (format!("读取中… · {line1}"), line2, false)
                    }
                    None => ("读取中…".to_owned(), String::new(), false),
                };
            }
            if let Some(meta) = self.detail_meta.as_ref() {
                let (line1, line2) = meta.notice_lines();
                let warn = meta.stale || self.detail_error.is_some();
                return (line1, line2, warn);
            }
            if self.detail_error.is_some() {
                return ("请求失败 · 可重试".to_owned(), String::new(), true);
            }
            return (
                "离线夹具 · 非实时".to_owned(),
                "OP.GG 16.23 快照".to_owned(),
                false,
            );
        }
        if self.list_loading {
            return match self.list_meta.as_ref() {
                Some(meta) if !meta.stale => {
                    let (line1, line2) = meta.notice_lines();
                    (format!("读取中… · {line1}"), line2, false)
                }
                _ => ("读取中…".to_owned(), String::new(), false),
            };
        }
        if let Some(meta) = self.list_meta.as_ref() {
            let (line1, line2) = meta.notice_lines();
            let warn = meta.stale || self.list_error.is_some();
            return (line1, line2, warn);
        }
        if self.list_error.is_some() {
            return ("请求失败 · 可重试".to_owned(), String::new(), true);
        }
        ("OP.GG".to_owned(), String::new(), false)
    }

    /// 合并标注（测试/证据 JSON 用）。
    fn current_notice(&self) -> String {
        let (line1, line2, _) = self.current_notice_lines();
        if line2.is_empty() {
            line1
        } else {
            format!("{line1} · {line2}")
        }
    }

    fn has_pending_activities(&self) -> bool {
        self.list_loading
            || self.detail_loading
            || self.list_rx.is_some()
            || self.detail_rx.is_some()
            || self.script_index < self.script.len()
            || (self.reopen_after_ms.is_some() && !self.reopen_done)
    }

    // ---------------------------- 取证辅助（仅环境变量启用） ----------------------------

    /// 驱动取证脚本与“重复打开”计时；正常产品（无 env）时为空操作。
    fn advance_test_hooks(&mut self, snapshot: &ClientSnapshot) {
        if let Some(started) = self.script_started {
            let elapsed = started.elapsed().as_millis() as u64;
            while self.script_index < self.script.len()
                && self.script[self.script_index].0 <= elapsed
            {
                let action = self.script[self.script_index].1.clone();
                self.script_index += 1;
                self.run_script_action(&action, snapshot);
            }
        }
        if let Some(delay) = self.reopen_after_ms {
            if !self.reopen_done {
                if let Some(opened) = self.opened_at {
                    if opened.elapsed().as_millis() as u64 >= delay {
                        self.reopen_done = true;
                        self.reopen_count = self.reopen_count.saturating_add(1);
                        // 模拟用户再次点击 OP.GG：重复 open 应复用同一视图/数据、不重新拉取。
                        self.open();
                    }
                }
            }
        }
    }

    fn run_script_action(&mut self, action: &str, snapshot: &ClientSnapshot) {
        let mut pieces = action.splitn(2, ':');
        let kind = pieces.next().unwrap_or("").trim();
        let value = pieces.next().unwrap_or("").trim();
        match kind {
            "select" => {
                if let Ok(champion_id) = value.parse::<i32>() {
                    if champion_id > 0 {
                        self.follow_current = false;
                        self.champion_filter = champion_id;
                        self.select_impl(champion_id, 0, 0, None, Vec::new(), false, true);
                    }
                }
            }
            "mode" => {
                if let Some(mode) = Mode::from_code(value) {
                    self.set_mode(mode);
                }
            }
            "tier" => {
                if let Some(tier) = Tier::from_code(value) {
                    self.set_tier(tier);
                }
            }
            "position" => {
                if let Some(position) = Position::from_code(value) {
                    self.set_position(position);
                }
            }
            "back" => self.back_to_list(),
            "refresh" => self.refresh_current_panel(),
            "follow" => self.follow_current(snapshot),
            "search" => {
                self.follow_current = false;
                self.search = value.to_owned();
                if self.selected.is_some() {
                    self.back_to_list();
                }
            }
            _ => {}
        }
    }

    #[cfg(test)]
    fn list_matches_current_for_test(&self) -> Option<bool> {
        self.list
            .as_ref()
            .map(|list| list.mode == self.mode.code() && list.tier == self.tier.code())
    }

    #[cfg(test)]
    fn detail_matches_current_for_test(&self) -> Option<bool> {
        let selected = self.selected.as_ref().map(|item| item.champion_id);
        self.detail.as_ref().map(|detail| {
            selected == Some(detail.champion_id)
                && detail.mode == self.mode.code()
                && (self.mode != Mode::Ranked
                    || (detail.tier == self.tier.code() && detail.position == self.position.code()))
        })
    }

    /// 取证状态 JSON（RANKPEEK_OPGG_EVIDENCE_DUMP 指定路径；状态变化时写入，证据脚本据此断言）。
    fn maybe_dump_evidence(&mut self) {
        let Some(path) = env_text("RANKPEEK_OPGG_EVIDENCE_DUMP") else {
            return;
        };
        let selected = self.selected.as_ref().map(|item| item.champion_id);
        let list_matches = self
            .list
            .as_ref()
            .map(|list| list.mode == self.mode.code() && list.tier == self.tier.code());
        let detail_matches = self.detail.as_ref().map(|detail| {
            selected == Some(detail.champion_id)
                && detail.mode == self.mode.code()
                && (self.mode != Mode::Ranked
                    || (detail.tier == self.tier.code() && detail.position == self.position.code()))
        });
        let (notice_line1, notice_line2, notice_warn) = self.current_notice_lines();
        let dump = EvidenceDump {
            source: if self.source == DataSource::Offline {
                "offline"
            } else {
                "live"
            },
            mode: self.mode.code(),
            tier: self.tier.code(),
            position: self.position.code(),
            tab: if self.selected.is_some() {
                "detail"
            } else {
                "list"
            },
            selected,
            list_present: self.list.is_some(),
            list_mode: self.list.as_ref().map(|list| list.mode.clone()),
            list_tier: self.list.as_ref().map(|list| list.tier.clone()),
            list_count: self.list.as_ref().map(|list| list.items.len()),
            list_matches_current: list_matches,
            list_loading: self.list_loading,
            list_error: self.list_error.clone(),
            list_retryable: self.list_retryable(),
            list_from_cache: self.list_meta.as_ref().map(|meta| meta.from_cache),
            list_stale: self.list_meta.as_ref().map(|meta| meta.stale),
            list_version: self.list_meta.as_ref().map(|meta| meta.version.clone()),
            list_fetched_local: self
                .list_meta
                .as_ref()
                .map(|meta| meta.fetched_local.clone()),
            detail_present: self.detail.is_some(),
            detail_champion: self.detail.as_ref().map(|detail| detail.champion_id),
            detail_mode: self.detail.as_ref().map(|detail| detail.mode.clone()),
            detail_tier: self.detail.as_ref().map(|detail| detail.tier.clone()),
            detail_position: self.detail.as_ref().map(|detail| detail.position.clone()),
            detail_matches_current: detail_matches,
            detail_loading: self.detail_loading,
            detail_error: self.detail_error.clone(),
            detail_retryable: self.detail_retryable(),
            detail_from_cache: self.detail_meta.as_ref().map(|meta| meta.from_cache),
            detail_stale: self.detail_meta.as_ref().map(|meta| meta.stale),
            detail_version: self.detail_meta.as_ref().map(|meta| meta.version.clone()),
            detail_fetched_local: self
                .detail_meta
                .as_ref()
                .map(|meta| meta.fetched_local.clone()),
            detail_skill_orders: self.detail.as_ref().map(|detail| detail.skill_orders.len()),
            detail_core_items: self.detail.as_ref().map(|detail| detail.core_items.len()),
            detail_last_items: self.detail.as_ref().map(|detail| detail.last_items.len()),
            detail_augments: self.detail.as_ref().map(|detail| detail.augments.len()),
            notice_line1,
            notice_line2,
            notice_warn,
            notice: self.current_notice(),
            list_seq: self.list_seq,
            detail_seq: self.detail_seq,
            reopen_count: self.reopen_count,
            script_step: self.script_index,
        };
        let text = serde_json::to_string_pretty(&dump).unwrap_or_default();
        if text != self.last_evidence_dump {
            self.last_evidence_dump = text.clone();
            if let Some(parent) = std::path::Path::new(&path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, text);
        }
    }
}

#[derive(serde::Serialize)]
struct EvidenceDump {
    source: &'static str,
    mode: &'static str,
    tier: &'static str,
    position: &'static str,
    tab: &'static str,
    selected: Option<i32>,
    list_present: bool,
    list_mode: Option<String>,
    list_tier: Option<String>,
    list_count: Option<usize>,
    list_matches_current: Option<bool>,
    list_loading: bool,
    list_error: Option<String>,
    list_retryable: bool,
    list_from_cache: Option<bool>,
    list_stale: Option<bool>,
    list_version: Option<String>,
    list_fetched_local: Option<String>,
    detail_present: bool,
    detail_champion: Option<i32>,
    detail_mode: Option<String>,
    detail_tier: Option<String>,
    detail_position: Option<String>,
    detail_matches_current: Option<bool>,
    detail_loading: bool,
    detail_error: Option<String>,
    detail_retryable: bool,
    detail_from_cache: Option<bool>,
    detail_stale: Option<bool>,
    detail_version: Option<String>,
    detail_fetched_local: Option<String>,
    detail_skill_orders: Option<usize>,
    detail_core_items: Option<usize>,
    detail_last_items: Option<usize>,
    detail_augments: Option<usize>,
    notice_line1: String,
    notice_line2: String,
    notice_warn: bool,
    notice: String,
    list_seq: u64,
    detail_seq: u64,
    reopen_count: u32,
    script_step: usize,
}

/// 每帧调用；窗口关闭后不再注册视口。
pub fn show(
    ctx: &egui::Context,
    state: &mut OpggWindowState,
    p: &Palette,
    snapshot: &ClientSnapshot,
    assets: &crate::assets::UiAssets,
    assets_cache: &mut AssetCache,
) {
    if !state.open {
        let want_open = std::env::var("RANKPEEK_OPEN_OPGG").ok().as_deref() == Some("1");
        if !want_open || state.auto_open_attempted {
            return;
        }
        state.auto_open_attempted = true;
        state.open();
    }
    // 取证脚本/重复打开钩子 + 后台拉取结果轮询（正常产品无 env/无待处理请求时为空操作）。
    state.advance_test_hooks(snapshot);
    state.poll_workers();
    let builder = ViewportBuilder::default()
        .with_title("OP.GG")
        .with_decorations(false)
        .with_resizable(true)
        .with_inner_size(WINDOW_SIZE)
        .with_min_inner_size([780.0, 540.0]);
    let close = ctx.show_viewport_immediate(
        ViewportId::from_hash_of("rp-opgg-window"),
        builder,
        |ui, _class| window_ui(ui, state, p, snapshot, assets, assets_cache),
    );
    if close {
        state.open = false;
    }
    state.maybe_dump_evidence();
    // 有待处理活动（后台拉取/取证脚本/重复打开计时）时安排重绘，保证无用户输入也能生效。
    if state.has_pending_activities() {
        ctx.request_repaint_after(Duration::from_millis(60));
    }
}

fn window_ui(
    ui: &mut Ui,
    state: &mut OpggWindowState,
    p: &Palette,
    snapshot: &ClientSnapshot,
    assets: &crate::assets::UiAssets,
    assets_cache: &mut AssetCache,
) -> bool {
    if ui.ctx().input(|input| input.viewport().close_requested()) {
        return true;
    }
    if !state.focus_requested {
        ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
        state.focus_requested = true;
    }
    if let Some(rx) = state.icon_rx.take() {
        match rx.try_recv() {
            Ok(maps) => {
                let grays = maps.perk_gray.clone();
                state.icons = Some(maps);
                for (id, image) in grays {
                    let texture = ui.ctx().load_texture(
                        format!("rp-rune-gray-{id}"),
                        image,
                        TextureOptions::LINEAR,
                    );
                    state.rune_gray_tex.insert(id, texture);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => state.icon_rx = Some(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
    }
    ui.set_min_size(ui.available_size());
    ui.painter().rect_filled(ui.max_rect(), 0.0, WINDOW_BG);
    // 旧版布局常量按“无隐式 item 间距”计算：清零后 38+8=46 工具栏、+44+10=100 表头顶边。
    ui.spacing_mut().item_spacing.y = 0.0;

    // 1) 标题栏：直接复用主窗 titlebar::show（38px、23px 胶囊、同字号/内距/控件）。
    let (bar_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), TITLEBAR_H), Sense::hover());
    ui.painter().rect_filled(bar_rect, 0.0, p.bg);
    let maximized = ui
        .ctx()
        .input(|input| input.viewport().maximized.unwrap_or(false));
    let mut titlebar_actions = Vec::new();
    ui.scope_builder(UiBuilder::new().max_rect(bar_rect), |ui| {
        crate::titlebar::show(ui, p, assets, snapshot, 0, maximized, &mut titlebar_actions);
    });
    for action in titlebar_actions {
        match action {
            crate::titlebar::Action::Minimize => {
                ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            crate::titlebar::Action::ToggleMaximize => {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            crate::titlebar::Action::Close => {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            crate::titlebar::Action::ShowAnnouncements => {}
        }
    }

    // 2) 内容区（黑色间隙 + 工具栏卡片 + 表格卡片）。
    ui.add_space(TOP_GAP);
    // 工具栏内部搜索框的 scope/put 会回退父游标；放到固定 rect 的子 Ui 里，父游标才能稳定前进 44。
    let (toolbar_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), TOOLBAR_H), Sense::hover());
    ui.scope_builder(UiBuilder::new().max_rect(toolbar_rect), |ui| {
        toolbar(ui, state, snapshot);
    });
    ui.add_space(TOOLBAR_TABLE_GAP);
    table_panel(ui, p, state, assets_cache);
    ui.add_space(BOTTOM_GAP);
    popup_select(ui, p, state);
    false
}

fn toolbar(ui: &mut Ui, state: &mut OpggWindowState, snapshot: &ClientSnapshot) {
    // 用 allocate_exact_size 保证游标前进 TOOLBAR_H（allocate_rect 在清零 item_spacing 后只前进 32px）。
    let (row_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), TOOLBAR_H), Sense::hover());
    let panel = Rect::from_min_size(
        row_rect.min + Vec2::new(SIDE_MARGIN, 0.0),
        Vec2::new(row_rect.width() - SIDE_MARGIN * 2.0, TOOLBAR_H),
    );
    ui.painter()
        .rect_filled(panel, CornerRadius::same(10), PANEL_BG);
    ui.painter().rect_stroke(
        panel,
        CornerRadius::same(10),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let center_y = panel.center().y;

    // 品牌
    ui.painter().text(
        egui::pos2(panel.left() + 7.0, center_y),
        Align2::LEFT_CENTER,
        "OP.GG",
        theme::bold(22.0),
        TEXT,
    );

    // 详情页：品牌右侧「返回榜单」按钮（旧版 x90..150 / h28），搜索与四个筛选整体右移 73。
    let detail_mode = state.selected.is_some();
    if detail_mode {
        let back_rect = Rect::from_min_size(
            egui::pos2(panel.left() + 82.0, center_y - 14.0),
            Vec2::new(61.0, 28.0),
        );
        if action_button(ui, back_rect, "返回榜单", false) {
            state.back_to_list();
        }
    }
    let shift = if detail_mode { 73.0 } else { 0.0 };
    // 搜索框（旧图 x=89..296 / h=28；详情页 x=162..366）
    let search_rect = Rect::from_min_size(
        egui::pos2(panel.left() + 81.0 + shift, center_y - 14.0),
        Vec2::new(207.0, 28.0),
    );
    ui.painter()
        .rect_filled(search_rect, CornerRadius::same(8), HEADER_BG);
    ui.painter().rect_stroke(
        search_rect,
        CornerRadius::same(8),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let text_rect = search_rect.shrink2(Vec2::new(10.0, 4.0));
    let search_before = state.search.clone();
    ui.scope_builder(UiBuilder::new().max_rect(text_rect), |ui| {
        ui.put(
            text_rect,
            egui::TextEdit::singleline(&mut state.search)
                .frame(egui::Frame::NONE)
                .hint_text("搜索英雄（支持外号、昵称）")
                .font(theme::font(12.0))
                .margin(Vec2::ZERO)
                .desired_width(text_rect.width()),
        );
    });
    // 旧版 handleSearchInput：输入即关闭跟随并回到列表（详情页输入时切回列表）。
    if state.search != search_before {
        state.follow_current = false;
        if state.selected.is_some() {
            state.back_to_list();
        }
    }
    // 四个筛选（旧图 x=303..364 / 371..454 / 461..540 / 547..612，高 28）
    let filters = [
        (
            SelectKind::Champion,
            panel.left() + 297.0 + shift,
            61.0,
            if state.champion_filter > 0 {
                champion_select_label(state.champion_filter)
            } else {
                "榜单".to_owned()
            },
        ),
        (
            SelectKind::Mode,
            panel.left() + 365.0 + shift,
            84.0,
            state.mode.label().to_owned(),
        ),
        (
            SelectKind::Tier,
            panel.left() + 455.0 + shift,
            80.0,
            state.tier.label().to_owned(),
        ),
        (
            SelectKind::Position,
            panel.left() + 541.0 + shift,
            66.0,
            state.position.label().to_owned(),
        ),
    ];
    for (kind, x, width, label) in filters {
        let rect = Rect::from_min_size(egui::pos2(x, center_y - 14.0), Vec2::new(width, 28.0));
        let enabled = match kind {
            SelectKind::Tier | SelectKind::Position => state.mode == Mode::Ranked,
            _ => true,
        };
        if select_control(ui, rect, &label, enabled) {
            if state.open_select == Some(kind) {
                state.open_select = None;
            } else {
                state.open_select = Some(kind);
                state.status.clear();
            }
            ui.ctx().request_repaint();
        }
    }

    // 数据来源/实际版本/拉取时间标注（验收要求：实时/缓存/离线/错误必须明示）。
    // 放在筛选与右侧按钮之间；详情页空间较窄，按可用宽度截断。
    let (notice1, notice2, notice_warn) = state.current_notice_lines();
    let notice_left = panel.left() + 607.0 + shift + 8.0;
    let notice_right = panel.right() - 141.0 - 8.0;
    let notice_w = (notice_right - notice_left).max(24.0);
    let notice_color = if notice_warn {
        Color32::from_rgb(230, 180, 110)
    } else {
        TEXT_TERTIARY
    };
    if notice2.is_empty() {
        ui.painter().text(
            egui::pos2(notice_right, center_y),
            Align2::RIGHT_CENTER,
            truncate(&notice1, notice_w, 9.0),
            theme::font(9.0),
            notice_color,
        );
    } else {
        ui.painter().text(
            egui::pos2(notice_right, center_y - 7.0),
            Align2::RIGHT_CENTER,
            truncate(&notice1, notice_w, 9.0),
            theme::font(9.0),
            notice_color,
        );
        ui.painter().text(
            egui::pos2(notice_right, center_y + 7.0),
            Align2::RIGHT_CENTER,
            truncate(&notice2, notice_w, 9.0),
            theme::font(9.0),
            notice_color,
        );
    }

    // 右侧按钮：跟随当前对局（左，蓝框蓝字） + 刷新（右，灰框白字）
    let follow_rect = Rect::from_min_size(
        egui::pos2(panel.right() - 141.0, center_y - 14.0),
        Vec2::new(87.0, 28.0),
    );
    if action_button(ui, follow_rect, "跟随当前对局", state.follow_current) {
        state.follow_current(snapshot);
    }
    let refresh_rect = Rect::from_min_size(
        egui::pos2(panel.right() - 47.0, center_y - 14.0),
        Vec2::new(39.0, 28.0),
    );
    if action_button(ui, refresh_rect, "刷新", false) && !state.current_loading() {
        state.refresh_current_panel();
    }
}

fn select_control(ui: &mut Ui, rect: Rect, label: &str, enabled: bool) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("rp-opgg-select", rect.left() as i32, rect.top() as i32)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && response.hovered();
    let fill = if hovered { HOVER } else { HEADER_BG };
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let color = if enabled { TEXT } else { TEXT_TERTIARY };
    ui.painter().text(
        egui::pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        truncate(label, rect.width() - 32.0, 12.0),
        theme::bold(12.0),
        color,
    );
    let chevron = rect.right_center() + Vec2::new(-10.0, 0.0);
    ui.painter()
        .text(chevron, Align2::RIGHT_CENTER, "⌄", theme::font(13.0), color);
    enabled && response.clicked()
}

fn action_button(ui: &mut Ui, rect: Rect, label: &str, accent: bool) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("rp-opgg-action", rect.left() as i32, rect.top() as i32)),
        Sense::click(),
    );
    let hovered = response.hovered();
    let fill = if hovered { HOVER } else { PANEL_BG };
    let stroke = if accent {
        Stroke::new(1.0, ACCENT_BLUE)
    } else {
        Stroke::new(1.0, BORDER)
    };
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(8),
        if accent { HEADER_BG } else { fill },
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        stroke,
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::bold(12.0),
        if accent { ACCENT_BLUE } else { TEXT },
    );
    response.clicked()
}

#[allow(deprecated)]
fn popup_select(ui: &mut Ui, p: &Palette, state: &mut OpggWindowState) {
    let Some(kind) = state.open_select else {
        return;
    };
    let panel = ui.max_rect();
    // 下拉锚点：工具栏内四个筛选的位置（与 toolbar 保持一致，窗口宽度用当前 content 宽度推算）。
    let center_y = TOP_GAP + TITLEBAR_H + TOOLBAR_H / 2.0;
    let detail_shift = if state.selected.is_some() { 73.0 } else { 0.0 };
    let (x, width) = match kind {
        SelectKind::Champion => (panel.left() + SIDE_MARGIN + 297.0 + detail_shift, 260.0),
        SelectKind::Mode => (panel.left() + SIDE_MARGIN + 365.0 + detail_shift, 130.0),
        SelectKind::Tier => (panel.left() + SIDE_MARGIN + 455.0 + detail_shift, 110.0),
        SelectKind::Position => (panel.left() + SIDE_MARGIN + 541.0 + detail_shift, 100.0),
    };
    let anchor = egui::pos2(x, center_y + 14.0 + 4.0);
    let mut chosen: Option<i32> = None;
    let mut close = false;
    let response = egui::Area::new(egui::Id::new(("rp-opgg-popup", kind)))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(HEADER_BG)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    ui.set_width(width);
                    match kind {
                        SelectKind::Champion => {
                            if option_row(ui, p, "榜单", state.champion_filter == 0) {
                                chosen = Some(0);
                            }
                            for (champion_id, name) in state.champion_options().into_iter().take(80)
                            {
                                if option_row(ui, p, &name, state.champion_filter == champion_id) {
                                    chosen = Some(champion_id);
                                }
                            }
                        }
                        SelectKind::Mode => {
                            for mode in Mode::ALL {
                                if option_row(ui, p, mode.label(), state.mode == mode) {
                                    state.set_mode(mode);
                                    close = true;
                                }
                            }
                        }
                        SelectKind::Tier => {
                            for tier in Tier::options(state.mode) {
                                if option_row(ui, p, tier.label(), state.tier == *tier) {
                                    state.set_tier(*tier);
                                    close = true;
                                }
                            }
                        }
                        SelectKind::Position => {
                            for position in Position::options(state.mode) {
                                if option_row(ui, p, position.label(), state.position == *position)
                                {
                                    state.set_position(*position);
                                    close = true;
                                }
                            }
                        }
                    }
                });
        });
    if let Some(champion_id) = chosen {
        state.follow_current = false;
        state.champion_filter = champion_id;
        close = true;
        if champion_id > 0 {
            if let Some(row) = build_rows(state)
                .into_iter()
                .find(|row| row.champion_id == champion_id)
            {
                state.select(
                    row.champion_id,
                    row.rank,
                    row.tier,
                    Some(row.stats),
                    row.counters,
                );
            } else {
                state.select(champion_id, 0, 0, None, Vec::new());
            }
        } else {
            state.selected = None;
            state.detail = None;
        }
    }
    let panel_left = ui.max_rect().left() + SIDE_MARGIN;
    let select_center_y = TOP_GAP + TITLEBAR_H + TOOLBAR_H / 2.0;
    let detail_shift = if state.selected.is_some() { 73.0 } else { 0.0 };
    let select_rects = [
        Rect::from_min_size(
            egui::pos2(panel_left + 297.0 + detail_shift, select_center_y - 14.0),
            Vec2::new(61.0, 28.0),
        ),
        Rect::from_min_size(
            egui::pos2(panel_left + 365.0 + detail_shift, select_center_y - 14.0),
            Vec2::new(84.0, 28.0),
        ),
        Rect::from_min_size(
            egui::pos2(panel_left + 455.0 + detail_shift, select_center_y - 14.0),
            Vec2::new(80.0, 28.0),
        ),
        Rect::from_min_size(
            egui::pos2(panel_left + 541.0 + detail_shift, select_center_y - 14.0),
            Vec2::new(66.0, 28.0),
        ),
    ];
    let clicked_outside = ui.ctx().input(|input| input.pointer.any_click())
        && !response.response.hovered()
        && ui
            .ctx()
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|pos| {
                !response.response.rect.contains(pos)
                    && !select_rects.iter().any(|rect| rect.contains(pos))
            });
    if close || clicked_outside {
        state.open_select = None;
        ui.ctx().request_repaint();
    }
}

fn option_row(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
    if response.hovered() || selected {
        ui.painter().rect_filled(rect, CornerRadius::same(6), HOVER);
    }
    ui.painter().text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font(12.0),
        if selected { ACCENT_BLUE } else { p.text },
    );
    response.clicked()
}

fn table_panel(
    ui: &mut Ui,
    p: &Palette,
    state: &mut OpggWindowState,
    assets_cache: &mut AssetCache,
) {
    let avail = ui.available_rect_before_wrap();
    if avail.height() < 120.0 {
        return;
    }
    let rect = Rect::from_min_size(
        avail.min,
        Vec2::new(avail.width(), avail.height() - BOTTOM_GAP),
    );
    ui.allocate_rect(rect, Sense::hover());
    let panel = Rect::from_min_size(
        rect.min + Vec2::new(SIDE_MARGIN, 0.0),
        Vec2::new(rect.width() - SIDE_MARGIN * 2.0, rect.height()),
    );
    ui.painter()
        .rect_filled(panel, CornerRadius::same(10), PANEL_BG);
    ui.painter().rect_stroke(
        panel,
        CornerRadius::same(10),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let inner = panel.shrink(1.0);
    let columns = TableColumns::new(inner);
    if state.selected.is_some() {
        detail_view(ui, p, state, panel, assets_cache);
        return;
    }
    let header = Rect::from_min_size(inner.min, Vec2::new(inner.width(), TABLE_HEADER_H));
    ui.painter().rect_filled(
        header,
        CornerRadius {
            nw: 9,
            ne: 9,
            sw: 0,
            se: 0,
        },
        HEADER_BG,
    );
    table_header(ui, p, &columns, header);
    let rows_rect = Rect::from_min_max(egui::pos2(inner.left(), header.bottom()), inner.max);
    let mut retry_clicked = false;
    ui.scope_builder(UiBuilder::new().max_rect(rows_rect), |ui| {
        ui.set_clip_rect(rows_rect);
        ScrollArea::vertical()
            .id_salt(("rp-opgg-list", state.list_generation))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // 旧版行距 = 行高 48px：清零 ScrollArea 内 item_spacing，避免 48+8=56。
                ui.spacing_mut().item_spacing.y = 0.0;
                let rows = build_rows(state);
                if rows.is_empty() {
                    let empty_text = if state.list_loading {
                        "正在读取 OP.GG 榜单…".to_owned()
                    } else if !state.status.is_empty() {
                        state.status.clone()
                    } else {
                        "暂无榜单数据".to_owned()
                    };
                    let retryable = state.list_retryable();
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), rows_rect.height()),
                        Layout::top_down(Align::Center),
                        |ui| {
                            ui.add_space(180.0);
                            ui.label(
                                RichText::new(empty_text)
                                    .font(theme::bold(13.0))
                                    .color(TEXT_SECONDARY),
                            );
                            if retryable {
                                ui.add_space(12.0);
                                let (btn_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(76.0, 28.0),
                                    egui::Sense::hover(),
                                );
                                if action_button(ui, btn_rect, "重试", false) {
                                    retry_clicked = true;
                                }
                            }
                        },
                    );
                    return;
                }
                let mut clicked = None;
                for (index, row) in rows.iter().take(80).enumerate() {
                    if table_row(ui, p, &columns, row, index, assets_cache) {
                        clicked = Some(row.clone());
                    }
                }
                if let Some(row) = clicked {
                    state.follow_current = false;
                    state.champion_filter = row.champion_id;
                    state.select(
                        row.champion_id,
                        row.rank,
                        row.tier,
                        Some(row.stats),
                        row.counters,
                    );
                }
            });
    });
    if retry_clicked {
        state.retry_current_panel();
    }
}

struct TableColumns {
    rank: Rect,
    name: Rect,
    tier: Rect,
    win: Rect,
    pick: Rect,
    ban: Rect,
    counters: Rect,
}

impl TableColumns {
    fn new(inner: Rect) -> Self {
        let width = inner.width();
        let first = FIRST_COL_W;
        let name = width * NAME_COL_RATIO;
        let stat = (width - first - name - LAST_COL_W) / 4.0;
        let x0 = inner.left();
        let rank = Rect::from_min_size(egui::pos2(x0, inner.top()), Vec2::new(first, 1.0));
        let name = Rect::from_min_size(egui::pos2(x0 + first, inner.top()), Vec2::new(name, 1.0));
        let tier = Rect::from_min_size(egui::pos2(name.right(), inner.top()), Vec2::new(stat, 1.0));
        let win = Rect::from_min_size(egui::pos2(tier.right(), inner.top()), Vec2::new(stat, 1.0));
        let pick = Rect::from_min_size(egui::pos2(win.right(), inner.top()), Vec2::new(stat, 1.0));
        let ban = Rect::from_min_size(egui::pos2(pick.right(), inner.top()), Vec2::new(stat, 1.0));
        let counters = Rect::from_min_size(
            egui::pos2(ban.right(), inner.top()),
            Vec2::new(LAST_COL_W, 1.0),
        );
        Self {
            rank,
            name,
            tier,
            win,
            pick,
            ban,
            counters,
        }
    }
}

fn table_header(ui: &mut Ui, p: &Palette, columns: &TableColumns, rect: Rect) {
    let center_y = rect.center().y;
    let label = |ui: &Ui, x: f32, align: Align2, text: &str| {
        ui.painter().text(
            egui::pos2(x, center_y),
            align,
            text,
            theme::bold(12.0),
            HEADER_TEXT,
        );
    };
    label(ui, columns.rank.center().x, Align2::CENTER_CENTER, "#");
    label(
        ui,
        columns.name.left() + CELL_PAD,
        Align2::LEFT_CENTER,
        "英雄",
    );
    let numeric_x = |column: &Rect| column.left() + CELL_PAD;
    label(ui, numeric_x(&columns.tier), Align2::LEFT_CENTER, "梯队");
    label(ui, numeric_x(&columns.win), Align2::LEFT_CENTER, "胜率");
    label(ui, numeric_x(&columns.pick), Align2::LEFT_CENTER, "登场率");
    label(ui, numeric_x(&columns.ban), Align2::LEFT_CENTER, "禁用率");
    label(
        ui,
        columns.counters.left() + CELL_PAD,
        Align2::LEFT_CENTER,
        "劣势对位",
    );
    let _ = p;
}

fn table_row(
    ui: &mut Ui,
    p: &Palette,
    columns: &TableColumns,
    row: &RowData,
    index: usize,
    assets_cache: &mut AssetCache,
) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
    if response.hovered() {
        // 旧版 .opgg-tier-row:hover：rgba(var(--accent-rgb), 0.08)
        ui.painter().rect_filled(
            rect,
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(41, 151, 255, 20),
        );
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, BORDER),
    );
    let center_y = rect.center().y;
    let _ = (p, index);
    ui.painter().text(
        egui::pos2(columns.rank.center().x, center_y),
        Align2::CENTER_CENTER,
        row.rank.to_string(),
        theme::bold(13.0),
        TEXT,
    );
    let icon_rect = Rect::from_center_size(
        egui::pos2(columns.name.left() + CELL_PAD + 15.0, center_y),
        Vec2::splat(30.0),
    );
    champion_icon(ui, assets_cache, row.champion_id, icon_rect, PANEL_BG);
    ui.painter().text(
        egui::pos2(icon_rect.right() + 10.0, center_y),
        Align2::LEFT_CENTER,
        champion_list_name(row.champion_id),
        theme::bold(13.0),
        TEXT,
    );
    ui.painter().text(
        egui::pos2(columns.tier.left() + CELL_PAD, center_y),
        Align2::LEFT_CENTER,
        format_tier(row.tier),
        theme::bold(13.0),
        tier_color(row.tier),
    );
    ui.painter().text(
        egui::pos2(columns.win.left() + CELL_PAD, center_y),
        Align2::LEFT_CENTER,
        format_percent_opt(row.stats.win_rate),
        theme::bold(13.0),
        WIN_BLUE,
    );
    ui.painter().text(
        egui::pos2(columns.pick.left() + CELL_PAD, center_y),
        Align2::LEFT_CENTER,
        format_percent_opt(row.stats.pick_rate),
        theme::bold(13.0),
        TEXT,
    );
    ui.painter().text(
        egui::pos2(columns.ban.left() + CELL_PAD, center_y),
        Align2::LEFT_CENTER,
        format_percent_opt(row.stats.ban_rate),
        theme::bold(13.0),
        TEXT,
    );
    let mut x = columns.counters.left() + CELL_PAD;
    for counter in row.counters.iter().take(3) {
        let rect = Rect::from_center_size(egui::pos2(x + 11.0, center_y), Vec2::splat(22.0));
        champion_icon(ui, assets_cache, *counter, rect, PANEL_BG);
        x += 26.0;
    }
    response.clicked()
}

fn champion_list_name(champion_id: i32) -> String {
    champions::title(champion_id as u64)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| champions::display_name(champion_id as u64))
}

fn champion_icon(
    ui: &mut Ui,
    assets_cache: &mut AssetCache,
    champion_id: i32,
    rect: Rect,
    fallback: Color32,
) {
    if let Some(texture) =
        assets_cache.get_by_id(ui.ctx(), AssetKind::Champion, i64::from(champion_id))
    {
        ui.painter().image(
            texture.id(),
            rect,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(4), fallback);
    }
}

fn tier_color(tier: i32) -> Color32 {
    match tier {
        0 => TIER_BLUE,
        1 => TIER_GREEN,
        4 | 5 => TIER_RED,
        _ => ACCENT_BLUE,
    }
}

fn format_tier(tier: i32) -> String {
    if tier == 0 {
        "OP".to_owned()
    } else {
        tier.to_string()
    }
}

/// 旧版 championSearchAliases.ts 的 CHAMPION_SEARCH_ALIASES_BY_ID（AGPL-3.0-or-later，逐条搬运）。
/// 搜索框与旧版一致：label/realName/nickname/id + aliases 任一命中即保留。
fn champion_aliases(champion_id: i32) -> &'static [&'static str] {
    match champion_id {
        1 => &["安妮", "火女"],
        2 => &["奥拉夫"],
        3 => &["加里奥", "石像"],
        4 => &["卡牌", "崔斯特"],
        5 => &["赵信", "信爷"],
        6 => &["螃蟹", "厄加特"],
        7 => &["妖姬", "乐芙兰"],
        8 => &["吸血鬼", "血鬼", "弗拉基米尔"],
        9 => &["稻草人", "末日", "费德提克"],
        10 => &["天使", "凯尔"],
        11 => &["剑圣", "易大师", "易"],
        12 => &["牛头", "老牛", "阿利斯塔"],
        13 => &["瑞兹", "流浪", "光头"],
        14 => &["塞恩", "亡灵"],
        15 => &["轮子妈", "希维尔"],
        16 => &["奶妈", "星妈", "索拉卡"],
        17 => &["提莫"],
        18 => &["小炮", "崔丝塔娜"],
        19 => &["狼人", "沃里克"],
        20 => &["努努", "雪人", "努努和威朗普"],
        21 => &["女枪", "赏金", "厄运小姐", "MF"],
        22 => &["寒冰", "艾希"],
        23 => &["蛮王", "泰达米尔"],
        24 => &["武器", "贾克斯"],
        25 => &["莫甘娜"],
        26 => &["时光", "时光老头", "基兰"],
        27 => &["炼金", "辛吉德"],
        28 => &["寡妇", "伊芙琳"],
        29 => &["老鼠", "图奇"],
        30 => &["死歌", "卡尔萨斯"],
        31 => &["大虫子", "虫子", "科加斯"],
        32 => &["木木", "阿木木"],
        33 => &["龙龟", "拉莫斯"],
        34 => &["冰鸟", "凤凰", "艾尼维亚"],
        35 => &["小丑", "萨科"],
        36 => &["蒙多", "医生"],
        37 => &["琴女", "娑娜"],
        38 => &["卡萨丁", "卡萨"],
        39 => &["女刀", "刀妹", "艾瑞莉娅"],
        40 => &["风女", "迦娜"],
        41 => &["船长", "普朗克"],
        42 => &["飞机", "库奇"],
        43 => &["扇子妈", "卡尔玛"],
        44 => &["宝石", "塔里克"],
        45 => &["小法", "维迦"],
        48 => &["巨魔", "特朗德尔"],
        50 => &["乌鸦", "斯维因"],
        51 => &["女警", "凯特琳"],
        53 => &["机器人", "布里茨"],
        54 => &["石头人", "石头", "墨菲特"],
        55 => &["卡特", "卡特琳娜", "不祥"],
        56 => &["梦魇", "魔腾"],
        57 => &["大树", "树精", "茂凯"],
        58 => &["鳄鱼", "雷克顿"],
        59 => &["皇子", "嘉文", "嘉文四世"],
        60 => &["蜘蛛", "蜘蛛女", "伊莉丝"],
        61 => &["发条", "奥莉安娜"],
        62 => &["猴子", "悟空"],
        63 => &["火男", "布兰德"],
        64 => &["盲僧", "瞎子", "李青"],
        67 => &["VN", "薇恩", "暗夜"],
        68 => &["兰博"],
        69 => &["蛇女", "卡西奥佩娅"],
        72 => &["蝎子", "斯卡纳", "水晶先锋"],
        74 => &["大头", "黑默丁格"],
        75 => &["狗头", "内瑟斯"],
        76 => &["豹女", "奈德丽"],
        77 => &["乌迪尔"],
        78 => &["波比"],
        79 => &["古拉加斯"],
        80 => &["潘森"],
        81 => &["EZ", "伊泽", "伊泽瑞尔", "小黄毛"],
        82 => &["铁男", "莫德", "莫德凯撒"],
        83 => &["掘墓", "约里克"],
        84 => &["阿卡丽", "阿卡莉"],
        85 => &["凯南", "电耗子"],
        86 => &["盖伦", "大宝剑"],
        89 => &["日女", "曙光", "蕾欧娜"],
        90 => &["蚂蚱", "马尔扎哈", "玛尔扎哈"],
        91 => &["男刀", "泰隆"],
        92 => &["瑞文", "锐雯", "放逐"],
        96 => &["大嘴", "克格莫"],
        98 => &["慎", "腰子"],
        99 => &["光辉", "拉克丝"],
        101 => &["泽拉斯"],
        102 => &["龙女", "希瓦娜"],
        103 => &["狐狸", "阿狸", "九尾"],
        104 => &["男枪", "格雷福斯"],
        105 => &["小鱼人", "鱼人", "菲兹"],
        106 => &["狗熊", "熊", "沃利贝尔"],
        107 => &["狮子狗", "雷恩加尔"],
        110 => &["维鲁斯", "韦鲁斯"],
        111 => &["泰坦", "诺提勒斯"],
        112 => &["维克托", "三只手"],
        113 => &["猪妹", "瑟庄妮"],
        114 => &["剑姬", "菲奥娜"],
        115 => &["炸弹人", "吉格斯"],
        117 => &["露露", "璐璐"],
        119 => &["德莱文", "文森特"],
        120 => &["人马", "赫卡里姆"],
        121 => &["螳螂", "卡兹克"],
        122 => &["诺手", "诺克", "德莱厄斯"],
        126 => &["杰斯", "炮锤"],
        127 => &["冰女", "丽桑卓"],
        131 => &["皎月", "黛安娜"],
        133 => &["奎因", "鸟人"],
        134 => &["辛德拉", "球女"],
        136 => &["龙王", "奥瑞利安索尔", "索尔"],
        141 => &["凯隐"],
        142 => &["佐伊"],
        143 => &["婕拉"],
        145 => &["卡莎"],
        147 => &["萨勒芬妮", "歌姬", "萨勒芬"],
        150 => &["纳尔"],
        154 => &["扎克"],
        157 => &["亚索", "风男", "快乐风男", "托儿索"],
        161 => &["大眼", "维克兹"],
        163 => &["塔莉垭"],
        164 => &["卡蜜尔", "卡密尔"],
        166 => &["阿克尚"],
        200 => &["卑尔维斯", "女皇", "虚空女皇"],
        201 => &["布隆"],
        202 => &["烬"],
        203 => &["千珏", "羊灵", "狼灵"],
        221 => &["泽丽"],
        222 => &["金克丝", "金克斯"],
        223 => &["塔姆", "蛤蟆"],
        233 => &["贝蕾亚"],
        234 => &["佛耶戈", "破败王"],
        235 => &["赛娜"],
        236 => &["卢锡安", "奥巴马"],
        238 => &["劫", "火影"],
        240 => &["克烈"],
        245 => &["艾克"],
        246 => &["奇亚娜", "琪亚娜"],
        254 => &["蔚"],
        266 => &["剑魔", "亚托克斯"],
        267 => &["娜美", "鲛姬"],
        268 => &["沙皇", "黄鸡", "阿兹尔"],
        350 => &["猫咪", "悠米", "猫"],
        360 => &["莎弥拉", "沙弥拉"],
        412 => &["锤石"],
        420 => &["俄洛伊", "触手妈"],
        421 => &["挖掘机", "雷克塞"],
        427 => &["翠神", "艾翁"],
        429 => &["滑板鞋", "卡莉丝塔"],
        432 => &["巴德"],
        497 => &["洛"],
        498 => &["霞"],
        516 => &["奥恩", "山羊"],
        517 => &["塞拉斯", "偷男"],
        518 => &["妮蔻"],
        523 => &["厄斐琉斯", "月男", "残月", "吴E凡", "吴亦凡"],
        526 => &["芮尔"],
        555 => &["派克"],
        711 => &["薇古丝", "愁云"],
        777 => &["永恩"],
        799 => &["安蓓萨", "狼母"],
        800 => &["梅尔"],
        804 => &["芸阿娜", "尤娜拉"],
        805 => &["洛克", "灰烬驱魔人", "Locke"],
        875 => &["瑟提", "劲夫"],
        876 => &["莉莉娅", "小鹿"],
        887 => &["格温"],
        888 => &["烈娜塔", "炼金男爵", "格拉斯克", "戈拉斯克"],
        893 => &["阿萝拉", "极光", "兔子"],
        895 => &["尼菈"],
        897 => &["奎桑提"],
        901 => &["小火龙", "斯莫德", "炽炎雏龙"],
        902 => &["米利欧", "明烛"],
        904 => &["亚恒", "不落魔锋"],
        910 => &["彗", "绘", "画家"],
        950 => &["纳亚菲利", "百裂冥犬"],
        _ => &[],
    }
}

fn champion_matches_search(champion_id: i32, keyword: &str) -> bool {
    if keyword.is_empty() {
        return true;
    }
    let id = champion_id as u64;
    let name = champions::display_name(id).to_lowercase();
    let title = champions::title(id).unwrap_or("").to_lowercase();
    id.to_string().contains(keyword)
        || name.contains(keyword)
        || title.contains(keyword)
        || champion_aliases(champion_id)
            .iter()
            .any(|alias| alias.to_lowercase().contains(keyword))
}

fn build_rows(state: &OpggWindowState) -> Vec<RowData> {
    let Some(list) = state.list.as_ref() else {
        return Vec::new();
    };
    let mut rows: Vec<RowData> = if state.position == Position::None {
        list.rows_overall()
            .into_iter()
            .filter_map(|item| {
                item.stats.as_ref().map(|stats| RowData {
                    champion_id: item.champion_id,
                    rank: item.rank,
                    tier: item.tier,
                    stats: stats.clone(),
                    counters: Vec::new(),
                })
            })
            .collect()
    } else {
        list.rows_for_position(state.position.code())
            .into_iter()
            .filter_map(|(item, position)| {
                position.stats.as_ref().map(|stats| RowData {
                    champion_id: item.champion_id,
                    rank: position.rank,
                    tier: position.tier,
                    stats: stats.clone(),
                    counters: position
                        .counters
                        .iter()
                        .take(3)
                        .map(|counter| counter.champion_id)
                        .collect(),
                })
            })
            .collect()
    };
    let query = state.search.trim().to_lowercase();
    if !query.is_empty() {
        rows.retain(|row| champion_matches_search(row.champion_id, &query));
    }
    if state.champion_filter > 0 {
        rows.retain(|row| row.champion_id == state.champion_filter);
    }
    rows
}

/// 旧版浏览器滚动条 thumb：长度 = viewport²/content（clamp 40..track），位置按 offset 比例。
fn detail_scrollbar_thumb(track: Rect, viewport: f32, content_height: f32, offset: f32) -> Rect {
    let thumb_height = (viewport * viewport / content_height.max(viewport))
        .clamp(40.0, track.height())
        .min(track.height());
    let max_scroll = (content_height - viewport).max(0.0);
    let thumb_y = if max_scroll > 0.0 {
        track.top() + offset.clamp(0.0, max_scroll) / max_scroll * (track.height() - thumb_height)
    } else {
        track.top()
    };
    Rect::from_min_size(
        egui::pos2(track.left(), thumb_y),
        Vec2::new(DETAIL_SCROLLBAR_W, thumb_height),
    )
}

/// 详情页专用滚动条（不改公共滚动主题）：8px，track #1d1d1f，thumb #333336，圆角4。
/// thumb 长度按旧版浏览器公式 viewport²/content 计算，位置随 ScrollArea offset。
fn draw_detail_scrollbar(
    ui: &Ui,
    content: Rect,
    output: &egui::containers::scroll_area::ScrollAreaOutput<()>,
) {
    let track = Rect::from_min_max(
        egui::pos2(content.right() - DETAIL_SCROLLBAR_W, content.top()),
        egui::pos2(content.right(), content.bottom()),
    );
    if track.height() <= 1.0 {
        return;
    }
    let viewport = output.inner_rect.height().max(1.0);
    let content_height = output.content_size.y.max(viewport);
    let offset = output.state.clamped_offset().y;
    let thumb = detail_scrollbar_thumb(track, viewport, content_height, offset);
    let painter = ui.painter();
    painter.rect_filled(track, CornerRadius::ZERO, DETAIL_SCROLLBAR_TRACK);
    painter.rect_filled(thumb, CornerRadius::same(4), DETAIL_SCROLLBAR_THUMB);
}

fn detail_view(
    ui: &mut Ui,
    _p: &Palette,
    state: &mut OpggWindowState,
    panel: Rect,
    assets_cache: &mut AssetCache,
) {
    let Some(selected) = state.selected.clone() else {
        return;
    };
    let detail = state.detail.clone();
    let icons = state.icons.clone();
    let gray_tex = state.rune_gray_tex.clone();
    let painter = ui.painter().clone();
    painter.rect_filled(panel, CornerRadius::same(14), PANEL_BG);
    painter.rect_stroke(
        panel,
        CornerRadius::same(14),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let header_h = 82.0;
    let header = Rect::from_min_max(panel.min, egui::pos2(panel.right(), panel.top() + header_h));
    let title = champion_list_name(selected.champion_id);
    // 旧版 OpggChampionQuery.filterLabel：排位带段位+分路；非排位仅 "KR · 模式"。
    let subtitle = if state.mode == Mode::Ranked {
        format!(
            "KR · {} · {} · {}",
            state.mode.label(),
            state.tier.label(),
            state.position.label()
        )
    } else {
        format!("KR · {}", state.mode.label())
    };
    let icon_rect = Rect::from_min_size(
        egui::pos2(header.left() + 16.0, header.top() + 14.0),
        Vec2::splat(42.0),
    );
    champion_icon(ui, assets_cache, selected.champion_id, icon_rect, HEADER_BG);
    painter.text(
        egui::pos2(icon_rect.right() + 10.0, header.top() + 14.0),
        Align2::LEFT_TOP,
        &title,
        theme::bold(21.0),
        TEXT,
    );
    painter.text(
        egui::pos2(icon_rect.right() + 10.0, header.top() + 45.0),
        Align2::LEFT_TOP,
        truncate(&subtitle, 360.0, 13.0),
        theme::bold(13.0),
        TEXT_SECONDARY,
    );
    // 右侧劣势对位条（旧版 300×? bg tertiary）
    let strip = Rect::from_min_size(
        egui::pos2(header.right() - 16.0 - 300.0, header.center().y - 26.0),
        Vec2::new(300.0, 52.0),
    );
    painter.rect_filled(strip, CornerRadius::same(10), HEADER_BG);
    painter.rect_stroke(
        strip,
        CornerRadius::same(10),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    painter.text(
        egui::pos2(strip.left() + 10.0, strip.center().y),
        Align2::LEFT_CENTER,
        "劣势对位",
        theme::bold(20.0),
        TEXT,
    );
    let counters: Vec<i32> = selected.counters.iter().take(3).copied().collect();
    let total_w = counters.len() as f32 * 32.0 + counters.len().saturating_sub(1) as f32 * 8.0;
    let mut counter_x = strip.right() - 10.0 - total_w;
    for counter in &counters {
        let rect = Rect::from_min_size(
            egui::pos2(counter_x, strip.center().y - 16.0),
            Vec2::splat(32.0),
        );
        champion_icon(ui, assets_cache, *counter, rect, PANEL_BG);
        counter_x += 40.0;
    }
    if counters.is_empty() {
        // 旧版 OpggChampionPanel：无劣势对位数据时显示 "-"。
        painter.text(
            egui::pos2(strip.right() - 14.0, strip.center().y),
            Align2::RIGHT_CENTER,
            "-",
            theme::bold(16.0),
            TEXT_TERTIARY,
        );
    }
    painter.hline(
        header.x_range(),
        header.bottom() - 0.5,
        Stroke::new(1.0, BORDER),
    );

    let content = Rect::from_min_max(
        egui::pos2(panel.left() + 1.0, header.bottom()),
        egui::pos2(panel.right() - 1.0, panel.bottom() - 1.0),
    );
    let reset_scroll = state.detail_scroll_reset;
    let mut retry_clicked = false;
    let scroll_output = ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
        ui.set_clip_rect(content);
        let mut scroll_area = ScrollArea::vertical()
            .id_salt(("rp-opgg-detail", selected.champion_id))
            .auto_shrink([false, false])
            .scroll_bar_visibility(
                egui::containers::scroll_area::ScrollBarVisibility::AlwaysHidden,
            );
        if reset_scroll {
            scroll_area = scroll_area.scroll_offset(Vec2::ZERO);
        }
        scroll_area.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = detail_content_width(content);
            let x0 = content.left() + 16.0;
            let origin = ui.cursor().min.y;
            let mut y = origin + 14.0;
            if let Some(detail) = detail.as_ref() {
                // 摘要四卡
                let card_w = (width - 30.0) / 4.0;
                let values = [
                    ("胜率", format_percent_opt_detail(detail.stats.win_rate)),
                    ("登场率", format_percent_opt_detail(detail.stats.pick_rate)),
                    ("禁用率", format_percent_opt_detail(detail.stats.ban_rate)),
                    (
                        "KDA",
                        detail
                            .stats
                            .kda
                            .map(|value| format!("{value:.2}"))
                            .unwrap_or_else(|| "-".to_owned()),
                    ),
                ];
                for (index, (label, value)) in values.iter().enumerate() {
                    let rect = Rect::from_min_size(
                        egui::pos2(x0 + index as f32 * (card_w + 10.0), y),
                        Vec2::new(card_w, 70.0),
                    );
                    painter.rect_filled(rect, CornerRadius::same(10), HEADER_BG);
                    painter.rect_stroke(
                        rect,
                        CornerRadius::same(10),
                        Stroke::new(1.0, BORDER),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        egui::pos2(rect.left() + 12.0, rect.top() + 11.0),
                        Align2::LEFT_TOP,
                        *label,
                        theme::bold(12.0),
                        TEXT_SECONDARY,
                    );
                    painter.text(
                        egui::pos2(rect.left() + 12.0, rect.top() + 34.0),
                        Align2::LEFT_TOP,
                        value,
                        theme::bold(20.0),
                        TEXT,
                    );
                }
                y += 70.0 + 11.0;
                // 旧版 buildSections：召唤师技能 →（斗魂）强化符文 → 符文 → 技能 → 出门装 → 鞋子 → 核心 → 四五六件。
                let mut sections: Vec<(&str, &[OpggBuildOption])> =
                    vec![("召唤师技能", &detail.summoner_spells)];
                if detail.mode == "arena" {
                    sections.push(("强化符文", &detail.augments));
                }
                sections.extend([
                    ("符文", detail.runes.as_slice()),
                    ("技能点法", detail.skill_orders.as_slice()),
                    ("出门装", detail.starter_items.as_slice()),
                    ("鞋子", detail.boots.as_slice()),
                    ("核心装备", detail.core_items.as_slice()),
                ]);
                let mut skill_index = 0usize;
                for (title, options) in sections {
                    if options.is_empty() {
                        // 旧版空区块保留外框并显示“暂无数据”（斗魂无技能/符文/出门装等）。
                        let section_h = detail_section_frame_height(20.0);
                        let section =
                            Rect::from_min_size(egui::pos2(x0, y), Vec2::new(width, section_h));
                        draw_section_frame(ui, section, title, false, false);
                        painter.text(
                            egui::pos2(
                                section.left() + 14.0,
                                detail_section_body_top(section) + 1.0,
                            ),
                            Align2::LEFT_TOP,
                            "暂无数据",
                            theme::bold(12.0),
                            TEXT_SECONDARY,
                        );
                        y += section_h + 12.0;
                        continue;
                    }
                    if title == "符文" {
                        if let Some(option) = options.first() {
                            let section_h = detail_section_frame_height(40.0 + 16.0 + 196.0);
                            let section =
                                Rect::from_min_size(egui::pos2(x0, y), Vec2::new(width, section_h));
                            draw_section_frame(ui, section, "符文", false, false);
                            let selected_rune =
                                state.rune_index.min(options.len().saturating_sub(1));
                            let selected_option = options.get(selected_rune).unwrap_or(option);
                            if let Some(chosen) = draw_rune_board(
                                ui,
                                assets_cache,
                                &icons,
                                RuneBoardArgs {
                                    section,
                                    options,
                                    selected_rune,
                                    gray_tex: &gray_tex,
                                    option: selected_option,
                                },
                            ) {
                                state.rune_index = chosen;
                            }
                            y += section_h + 12.0;
                        }
                        continue;
                    }
                    let expanded = state.detail_expanded.iter().any(|item| item == title);
                    let visible = if expanded {
                        options.len()
                    } else {
                        options.len().min(2)
                    };
                    let row_h = if title == "技能点法" { 62.0 } else { 53.0 };
                    let body_h = visible as f32 * row_h + (visible.saturating_sub(1)) as f32 * 9.0;
                    let section_h = detail_section_frame_height(body_h);
                    let section =
                        Rect::from_min_size(egui::pos2(x0, y), Vec2::new(width, section_h));
                    if draw_section_frame(ui, section, title, true, expanded) {
                        if expanded {
                            state.detail_expanded.retain(|item| item != title);
                        } else {
                            state.detail_expanded.push(title.to_owned());
                        }
                    }
                    for (index, option) in options.iter().take(visible).enumerate() {
                        let row = Rect::from_min_size(
                            egui::pos2(
                                section.left() + 13.0,
                                detail_section_body_top(section) + index as f32 * (row_h + 9.0),
                            ),
                            Vec2::new(section.width() - 27.0, row_h),
                        );
                        if title == "技能点法" {
                            draw_skill_order_row(
                                ui,
                                assets_cache,
                                row,
                                option,
                                skill_index + index,
                            );
                        } else {
                            draw_build_row(ui, assets_cache, &icons, row, option, icon_kind(title));
                        }
                    }
                    if title == "技能点法" {
                        skill_index += options.len();
                    }
                    y += section_h + 12.0;
                }
                // 第四/五/六件装备
                if !detail.last_items.is_empty() {
                    let col_titles = ["第四件装备", "第五件装备", "第六件装备"];
                    let col_w = (width - 2.0) / 3.0;
                    let expanded = state
                        .detail_expanded
                        .iter()
                        .any(|item| item == "第四/五/六件装备");
                    let visible_rows = if expanded { 5 } else { 2 };
                    let grid_h = 29.0 + visible_rows as f32 * 56.0;
                    let section_h = detail_section_frame_height(grid_h);
                    let section =
                        Rect::from_min_size(egui::pos2(x0, y), Vec2::new(width, section_h));
                    if draw_section_frame(ui, section, "第四/五/六件装备", true, expanded) {
                        if expanded {
                            state
                                .detail_expanded
                                .retain(|item| item != "第四/五/六件装备");
                        } else {
                            state.detail_expanded.push("第四/五/六件装备".to_owned());
                        }
                    }
                    let grid = Rect::from_min_size(
                        egui::pos2(section.left() + 13.0, detail_section_body_top(section)),
                        Vec2::new(section.width() - 26.0, grid_h),
                    );
                    let options = &detail.last_items;
                    for (column, title) in col_titles.iter().enumerate() {
                        let title = *title;
                        let col_x = grid.left() + column as f32 * (col_w + 1.0);
                        let header_rect = Rect::from_min_size(
                            egui::pos2(col_x, grid.top()),
                            Vec2::new(col_w, 29.0),
                        );
                        painter.rect_filled(header_rect, CornerRadius::ZERO, HEADER_BG);
                        painter.text(
                            egui::pos2(header_rect.left() + 10.0, header_rect.center().y),
                            Align2::LEFT_CENTER,
                            title,
                            theme::bold(12.0),
                            TEXT_SECONDARY,
                        );
                        for row_index in 0..visible_rows {
                            let opt_index = column * 5 + row_index;
                            let Some(option) = options.get(opt_index) else {
                                continue;
                            };
                            let row = Rect::from_min_size(
                                egui::pos2(col_x, grid.top() + 29.0 + row_index as f32 * 56.0),
                                Vec2::new(col_w, 56.0),
                            );
                            draw_last_item_row(ui, assets_cache, &icons, row, option);
                        }
                    }
                    y += section_h + 12.0;
                }
                // 关键：把绘制高度登记给 ScrollArea，否则内容高度为 0、无法滚动。
                ui.allocate_space(Vec2::new(width, y - origin + 12.0));
            } else {
                let empty_text = if state.detail_loading {
                    "正在读取 OP.GG 详情…".to_owned()
                } else if !state.status.is_empty() {
                    state.status.clone()
                } else {
                    "暂无 OP.GG 详情".to_owned()
                };
                let retryable = state.detail_retryable();
                painter.text(
                    egui::pos2(content.center().x, content.top() + 80.0),
                    Align2::CENTER_CENTER,
                    empty_text,
                    theme::bold(14.0),
                    TEXT_SECONDARY,
                );
                if retryable {
                    let retry_rect = Rect::from_center_size(
                        egui::pos2(content.center().x, content.top() + 122.0),
                        Vec2::new(76.0, 28.0),
                    );
                    if action_button(ui, retry_rect, "重试", false) {
                        retry_clicked = true;
                    }
                }
            }
        })
    });
    draw_detail_scrollbar(ui, content, &scroll_output.inner);
    state.detail_scroll_reset = false;
    if retry_clicked {
        state.retry_current_panel();
    }
}

fn draw_section_frame(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    expandable: bool,
    expanded: bool,
) -> bool {
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(11),
        Color32::from_rgba_unmultiplied(41, 151, 255, 9),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    painter.text(
        egui::pos2(rect.left() + 13.0, rect.top() + 13.0),
        Align2::LEFT_TOP,
        title,
        theme::bold(15.0),
        TEXT,
    );
    let mut clicked = false;
    if expandable {
        let badge = Rect::from_min_size(
            egui::pos2(rect.right() - 13.0 - 62.0, rect.top() + 9.0),
            Vec2::new(62.0, 28.0),
        );
        let response = ui.interact(
            badge,
            ui.make_persistent_id(("rp-opgg-section-toggle", title)),
            Sense::click(),
        );
        if response.clicked() {
            clicked = true;
        }
        painter.rect_filled(
            badge,
            CornerRadius::same(7),
            Color32::from_rgba_unmultiplied(41, 151, 255, 30),
        );
        painter.rect_stroke(
            badge,
            CornerRadius::same(7),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(41, 151, 255, 115)),
            egui::StrokeKind::Inside,
        );
        painter.text(
            egui::pos2(badge.center().x - 4.0, badge.center().y),
            Align2::CENTER_CENTER,
            if expanded { "收起" } else { "展开" },
            theme::bold(12.0),
            ACCENT_BLUE,
        );
        let chevron = if expanded {
            [
                egui::pos2(badge.right() - 14.0, badge.center().y + 2.0),
                egui::pos2(badge.right() - 10.0, badge.center().y - 3.0),
                egui::pos2(badge.right() - 6.0, badge.center().y + 2.0),
            ]
        } else {
            [
                egui::pos2(badge.right() - 14.0, badge.center().y - 3.0),
                egui::pos2(badge.right() - 10.0, badge.center().y + 2.0),
                egui::pos2(badge.right() - 6.0, badge.center().y - 3.0),
            ]
        };
        painter.add(egui::Shape::line(
            chevron.to_vec(),
            Stroke::new(1.8, ACCENT_BLUE),
        ));
    }
    let _ = ui;
    clicked
}

#[derive(Clone, Copy, PartialEq)]
enum DetailIconKind {
    Spell,
    Item,
    Perk,
}

fn icon_kind(title: &str) -> DetailIconKind {
    if title == "召唤师技能" {
        DetailIconKind::Spell
    } else {
        DetailIconKind::Item
    }
}

fn icon_request(
    icons: &Option<IconMaps>,
    kind: DetailIconKind,
    id: i64,
) -> (AssetKind, i64, Option<&str>) {
    let category = match kind {
        DetailIconKind::Spell => AssetKind::Spell,
        DetailIconKind::Item => AssetKind::Item,
        DetailIconKind::Perk => AssetKind::Perk,
    };
    let path = icons.as_ref().and_then(|maps| match kind {
        DetailIconKind::Spell => maps.spells.get(&id),
        DetailIconKind::Item => maps.items.get(&id),
        DetailIconKind::Perk => maps.perks.get(&id),
    });
    (category, id, path.map(String::as_str))
}

fn paint_asset_icon(
    ui: &mut Ui,
    cache: &mut AssetCache,
    (kind, id, path): (AssetKind, i64, Option<&str>),
    rect: Rect,
    fallback: Color32,
    radius: f32,
    label: &str,
) {
    if let Some(texture) = cache.get_by_id_with(ui.ctx(), kind, id, path) {
        ui.painter().image(
            texture.id(),
            rect,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius as u8), fallback);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    if !label.is_empty() {
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            theme::bold(11.0),
            TEXT,
        );
    }
}

fn draw_build_row(
    ui: &mut Ui,
    cache: &mut AssetCache,
    icons: &Option<IconMaps>,
    row: Rect,
    option: &OpggBuildOption,
    kind: DetailIconKind,
) {
    ui.painter()
        .rect_filled(row, CornerRadius::same(9), HEADER_BG);
    let mut x = row.left() + 8.0;
    for id in option.ids.iter().take(6) {
        let rect = Rect::from_min_size(egui::pos2(x, row.center().y - 14.0), Vec2::splat(28.0));
        paint_asset_icon(
            ui,
            cache,
            icon_request(icons, kind, *id as i64),
            rect,
            PANEL_BG,
            7.0,
            "",
        );
        x += 33.0;
    }
    draw_build_meta(ui, row, option);
}

fn draw_build_meta(ui: &Ui, row: Rect, option: &OpggBuildOption) {
    let painter = ui.painter();
    let columns = [
        (
            "选择率",
            format!("{:.1}%", option.pick_rate * 100.0),
            String::new(),
        ),
        (
            "胜率",
            format!("{:.1}%", option.win_rate * 100.0),
            String::new(),
        ),
        ("样本", format_games(option.games), String::new()),
    ];
    let mut right = row.right() - 8.0;
    for (label, value, _) in columns.iter().rev() {
        let value_w = 58.0_f32;
        let left = right - value_w;
        painter.text(
            egui::pos2(right, row.center().y + 10.0),
            Align2::RIGHT_CENTER,
            value,
            theme::bold(17.0),
            TEXT,
        );
        painter.text(
            egui::pos2(right, row.center().y - 10.0),
            Align2::RIGHT_CENTER,
            *label,
            theme::bold(12.0),
            Color32::from_rgb(56, 189, 248),
        );
        right = left - 16.0;
    }
}

fn format_games(games: i64) -> String {
    let digits = games.abs().to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if games < 0 {
        format!("-{out}")
    } else {
        out
    }
}

fn draw_skill_order_row(
    ui: &mut Ui,
    cache: &mut AssetCache,
    row: Rect,
    option: &OpggBuildOption,
    index: usize,
) {
    ui.painter()
        .rect_filled(row, CornerRadius::same(9), HEADER_BG);
    ui.painter().text(
        egui::pos2(row.left() + 8.0, row.center().y),
        Align2::LEFT_CENTER,
        format!("#{}", index + 1),
        theme::bold(12.0),
        TEXT_SECONDARY,
    );
    let mut x = row.left() + 34.0;
    for (id_index, id) in option.ids.iter().enumerate() {
        let chip = Rect::from_min_size(egui::pos2(x, row.center().y - 12.5), Vec2::splat(25.0));
        draw_skill_chip(ui, chip, *id, 12.0);
        x += 30.0;
        if id_index + 1 < option.ids.len() {
            ui.painter().text(
                egui::pos2(x - 5.0, row.center().y),
                Align2::CENTER_CENTER,
                "›",
                theme::bold(14.0),
                TEXT_SECONDARY,
            );
            x += 12.0;
        }
    }
    let sequence: Vec<i32> = if option.order.is_empty() {
        Vec::new()
    } else {
        option.order.iter().take(15).copied().collect()
    };
    if !sequence.is_empty() {
        let seq_y = row.top() + 38.0;
        let mut sx = row.left() + 34.0;
        for id in sequence {
            let chip = Rect::from_min_size(egui::pos2(sx, seq_y), Vec2::splat(22.0));
            draw_skill_chip(ui, chip, id, 11.0);
            sx += 27.0;
        }
    }
    let _ = cache;
}

fn skill_color(id: i32) -> Color32 {
    match id {
        1 => Color32::from_rgb(56, 189, 248),
        2 => Color32::from_rgb(34, 197, 94),
        3 => Color32::from_rgb(249, 115, 22),
        4 => Color32::from_rgb(139, 92, 246),
        _ => TEXT,
    }
}

fn skill_label(id: i32) -> &'static str {
    match id {
        1 => "Q",
        2 => "W",
        3 => "E",
        4 => "R",
        _ => "?",
    }
}

fn draw_skill_chip(ui: &Ui, rect: Rect, id: i32, font: f32) {
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(
            skill_color(id).r(),
            skill_color(id).g(),
            skill_color(id).b(),
            28,
        ),
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        skill_label(id),
        theme::bold(font),
        skill_color(id),
    );
}

struct RuneBoardArgs<'a> {
    section: Rect,
    options: &'a [OpggBuildOption],
    selected_rune: usize,
    gray_tex: &'a HashMap<i64, TextureHandle>,
    option: &'a OpggBuildOption,
}

fn draw_rune_board(
    ui: &mut Ui,
    cache: &mut AssetCache,
    icons: &Option<IconMaps>,
    args: RuneBoardArgs<'_>,
) -> Option<usize> {
    let RuneBoardArgs {
        section,
        options,
        selected_rune,
        gray_tex,
        option,
    } = args;
    let board = Rect::from_min_size(
        egui::pos2(section.left() + 13.0, detail_rune_body_top(section)),
        Vec2::new(section.width() - 26.0, 40.0 + 16.0 + 196.0),
    );
    let painter = ui.painter().clone();
    painter.rect_filled(
        board,
        CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(255, 255, 255, 9),
    );
    // tabs
    let mut x = board.left() + 12.0;
    let mut chosen = None;
    for (index, candidate) in options.iter().take(4).enumerate() {
        let tab = Rect::from_min_size(egui::pos2(x, board.top() + 10.0), Vec2::new(86.0, 40.0));
        let active = index == selected_rune;
        let response = ui.interact(
            tab,
            ui.make_persistent_id(("rp-opgg-rune-tab", index)),
            Sense::click(),
        );
        if response.clicked() {
            chosen = Some(index);
        }
        painter.rect_filled(
            tab,
            CornerRadius::same(8),
            if active {
                Color32::from_rgba_unmultiplied(41, 151, 255, 36)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 41)
            },
        );
        painter.rect_stroke(
            tab,
            CornerRadius::same(8),
            Stroke::new(
                1.0,
                if active {
                    Color32::from_rgba_unmultiplied(41, 151, 255, 184)
                } else {
                    BORDER
                },
            ),
            egui::StrokeKind::Inside,
        );
        let ids: Vec<i64> = candidate.ids.iter().take(2).map(|id| *id as i64).collect();
        let mut ix = tab.left() + 12.0;
        for id in ids {
            let icon =
                Rect::from_min_size(egui::pos2(ix, tab.center().y - 12.0), Vec2::splat(24.0));
            paint_asset_icon(
                ui,
                cache,
                icon_request(icons, DetailIconKind::Perk, id),
                icon,
                PANEL_BG,
                6.0,
                "",
            );
            ix += 31.0;
        }
        x += 86.0 + 8.0;
    }

    let ids = &option.ids;
    let id_at = |index: usize| ids.get(index).copied().unwrap_or(0) as i64;
    let primary_page = id_at(0);
    let secondary_page = id_at(1);
    let primary_selected: Vec<i64> = ids.iter().skip(2).take(4).map(|id| *id as i64).collect();
    let secondary_selected: Vec<i64> = ids.iter().skip(6).take(2).map(|id| *id as i64).collect();
    let stat_ids: Vec<i64> = ids.iter().skip(8).take(3).map(|id| *id as i64).collect();
    let primary_set: HashSet<i64> = primary_selected.iter().copied().collect();
    let secondary_set: HashSet<i64> = secondary_selected.iter().copied().collect();
    let layout_primary = rune_tree_layout(primary_page);
    let layout_secondary = rune_tree_layout(secondary_page);

    let content_left = board.left() + 12.0;
    let content_top = board.top() + 66.0;
    // 主系：基石行（仅显示已选基石）+ 后续 3 行全部槽位（未选灰态）
    let primary_rows = layout_primary.unwrap_or(&[]);
    if let Some(row) = primary_rows.first() {
        for id in row.iter().copied().filter(|id| primary_set.contains(id)) {
            let rect =
                Rect::from_min_size(egui::pos2(content_left, content_top), Vec2::splat(28.0));
            draw_rune_slot(
                ui,
                cache,
                icons,
                gray_tex.get(&id),
                RuneSlot {
                    rect,
                    id,
                    selected: true,
                },
            );
        }
        let keystone = primary_selected.first().copied().unwrap_or(0);
        let name = rune_name(keystone);
        let name_galley = painter.layout_no_wrap(name.to_owned(), theme::bold(15.0), TEXT);
        let name_x = content_left + 38.0;
        painter.galley(
            egui::pos2(name_x, content_top + 14.0 - name_galley.size().y / 2.0),
            name_galley.clone(),
            TEXT,
        );
        let win_text = format!("胜率：{:.1}%", option.win_rate * 100.0);
        let win_galley = painter.layout_no_wrap(win_text, theme::bold(13.0), TEXT);
        painter.galley(
            egui::pos2(
                name_x + name_galley.size().x + 8.0,
                content_top + 14.0 - win_galley.size().y / 2.0,
            ),
            win_galley,
            TEXT,
        );
    }
    let row_pitch = 42.0;
    for (row_index, row) in primary_rows.iter().skip(1).enumerate() {
        let y = content_top + 42.0 + row_index as f32 * row_pitch;
        for (slot_index, id) in row.iter().enumerate() {
            let rect = Rect::from_min_size(
                egui::pos2(content_left + slot_index as f32 * 56.0, y),
                Vec2::splat(28.0),
            );
            draw_rune_slot(
                ui,
                cache,
                icons,
                gray_tex.get(id),
                RuneSlot {
                    rect,
                    id: *id,
                    selected: primary_set.contains(id),
                },
            );
        }
    }
    // 副系：右侧第二棵树（与旧版一致，首行起点下移 34）
    let primary_width = 3.0 * 28.0 + 2.0 * 28.0;
    let secondary_x = content_left + primary_width + 65.0;
    if let Some(rows) = layout_secondary {
        for (row_index, row) in rows.iter().skip(1).enumerate() {
            let y = content_top + 34.0 + row_index as f32 * row_pitch;
            for (slot_index, id) in row.iter().enumerate() {
                let rect = Rect::from_min_size(
                    egui::pos2(secondary_x + slot_index as f32 * 56.0, y),
                    Vec2::splat(28.0),
                );
                draw_rune_slot(
                    ui,
                    cache,
                    icons,
                    gray_tex.get(id),
                    RuneSlot {
                        rect,
                        id: *id,
                        selected: secondary_set.contains(id),
                    },
                );
            }
        }
    }
    // 碎片列
    let shards_x = secondary_x + primary_width + 42.0;
    let stat_labels = ["攻击速度", "适应之力", "成长生命值"];
    for (index, id) in stat_ids.iter().enumerate() {
        let y = content_top + 34.0 + index as f32 * 38.0;
        let rect = Rect::from_min_size(egui::pos2(shards_x, y), Vec2::splat(28.0));
        draw_rune_slot(
            ui,
            cache,
            icons,
            gray_tex.get(id),
            RuneSlot {
                rect,
                id: *id,
                selected: true,
            },
        );
        painter.text(
            egui::pos2(rect.right() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            rune_stat_label(*id, stat_labels.get(index).copied().unwrap_or("属性碎片")),
            theme::bold(12.0),
            TEXT_SECONDARY,
        );
    }
    // 指标列
    let metrics_x = board.right() - 12.0;
    painter.text(
        egui::pos2(metrics_x, content_top + 36.0),
        Align2::RIGHT_CENTER,
        "选择率",
        theme::bold(13.0),
        Color32::from_rgb(56, 189, 248),
    );
    painter.text(
        egui::pos2(metrics_x, content_top + 58.0),
        Align2::RIGHT_CENTER,
        format!("{:.1}%", option.pick_rate * 100.0),
        theme::bold(16.0),
        TEXT,
    );
    painter.text(
        egui::pos2(metrics_x, content_top + 86.0),
        Align2::RIGHT_CENTER,
        "样本",
        theme::bold(13.0),
        Color32::from_rgb(56, 189, 248),
    );
    painter.text(
        egui::pos2(metrics_x, content_top + 108.0),
        Align2::RIGHT_CENTER,
        format!("{} 场次", format_games(option.games)),
        theme::bold(16.0),
        TEXT,
    );
    chosen
}

fn rune_tree_layout(page_id: i64) -> Option<&'static [&'static [i64]]> {
    Some(match page_id {
        8000 => &[
            &[8005, 8008, 8021, 8010],
            &[9101, 9111, 8009],
            &[9104, 9105, 9103],
            &[8014, 8017, 8299],
        ],
        8100 => &[
            &[8112, 8128, 9923],
            &[8126, 8139, 8143],
            &[8137, 8140, 8141],
            &[8135, 8105, 8106],
        ],
        8200 => &[
            &[8214, 8229, 8230, 8992],
            &[8224, 8226, 8275],
            &[8210, 8234, 8233],
            &[8237, 8232, 8236],
        ],
        8300 => &[
            &[8351, 8360, 8369],
            &[8306, 8304, 8321],
            &[8313, 8352, 8345],
            &[8347, 8410, 8316],
        ],
        8400 => &[
            &[8437, 8439, 8465],
            &[8446, 8463, 8401],
            &[8429, 8444, 8473],
            &[8451, 8453, 8242],
        ],
        _ => return None,
    })
}

fn rune_stat_label(id: i64, fallback: &str) -> &str {
    match id {
        5001 => "成长生命值",
        5002 => "护甲",
        5003 => "魔抗",
        5005 => "攻击速度",
        5007 => "技能急速",
        5008 => "适应之力",
        5010 => "移动速度",
        5011 => "固定生命值",
        5012 => "成长双抗",
        _ => fallback,
    }
}

struct RuneSlot {
    rect: Rect,
    id: i64,
    selected: bool,
}

fn draw_rune_slot(
    ui: &mut Ui,
    cache: &mut AssetCache,
    icons: &Option<IconMaps>,
    gray: Option<&TextureHandle>,
    slot: RuneSlot,
) {
    let RuneSlot { rect, id, selected } = slot;
    let response = ui.interact(
        rect,
        ui.make_persistent_id((
            "rp-opgg-rune-slot",
            id,
            rect.left() as i32,
            rect.top() as i32,
        )),
        Sense::hover(),
    );
    let hovered = response.hovered();
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(7),
        if selected {
            Color32::from_rgba_unmultiplied(41, 151, 255, 31)
        } else if hovered {
            Color32::from_rgba_unmultiplied(255, 255, 255, 18)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 56)
        },
    );
    // 旧版规则：muted = opacity 0.56 * img opacity 0.48，img grayscale(1)；
    // 选中/悬停用彩色原图。灰度纹理启动时生成并缓存，不逐帧转图。
    if selected || hovered {
        paint_asset_icon_tint(
            ui,
            cache,
            icon_request(icons, DetailIconKind::Perk, id),
            rect,
            PANEL_BG,
            7.0,
            Color32::WHITE,
        );
    } else if let Some(texture) = gray {
        ui.painter().image(
            texture.id(),
            rect,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::from_rgba_unmultiplied(255, 255, 255, 72),
        );
    } else {
        // 无 LCU 灰度纹理时回退为暗色占位，避免洗亮。
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), PANEL_BG);
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(
            1.0,
            if selected {
                Color32::from_rgba_unmultiplied(41, 151, 255, 148)
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 31)
            },
        ),
        egui::StrokeKind::Inside,
    );
    if response.hovered() {
        show_rune_tooltip(ui, cache, icons, id, rect);
    }
}

/// 旧版 AssetHoverTooltip.vue 定位规则：默认锚点下方 8px；下方不足翻到上方 8px；
/// 视口四边 12px；水平按锚点左缘 clamp。返回卡片左上角（客户区本地坐标）。
fn rune_tooltip_position(anchor: Rect, card: Vec2, client: Rect) -> egui::Pos2 {
    let margin = 12.0_f32;
    let gap = 8.0_f32;
    let below_y = anchor.bottom() + gap;
    let above_y = anchor.top() - gap - card.y;
    let mut y = below_y;
    if y + card.y > client.bottom() - margin {
        if above_y >= margin {
            y = above_y;
        } else {
            y = client.bottom() - margin - card.y;
        }
    }
    y = y.clamp(margin, (client.bottom() - margin - card.y).max(margin));
    let x = anchor
        .left()
        .clamp(margin, (client.right() - margin - card.x).max(margin));
    egui::pos2(x, y)
}

/// 旧版 AssetHoverTooltip：42px 图标 + 金色标题 + 深色描边卡 + 完整说明（含分行）。
/// 定位按旧版 AssetHoverTooltip.vue：默认锚点下方 8px；下方不足翻到锚点上方 8px；
/// 左右/视口边距 12px。卡尺寸由 galley 实测文本 + 42px 图标 + padding 计算，不按字符数估高。
#[allow(deprecated)] // Area 使用稳定 Id::new（egui 0.37 标记 deprecated，但语义稳定）
fn show_rune_tooltip(
    ui: &mut Ui,
    cache: &mut AssetCache,
    icons: &Option<IconMaps>,
    id: i64,
    anchor: Rect,
) {
    let (name, raw_description) = match rune_meta(id) {
        Some(meta) => (meta.name.clone(), meta.description.clone()),
        None => (format!("符文 #{id}"), String::new()),
    };
    let description = clean_rune_text(&raw_description);
    let body = if description.is_empty() {
        "暂无详细说明".to_owned()
    } else {
        description
    };
    let title_color = Color32::from_rgb(245, 217, 154);
    let body_color = Color32::from_rgba_unmultiplied(237, 241, 247, 235);
    let text_width = 208.0_f32;
    let title_galley = ui
        .painter()
        .layout(name, theme::bold(13.0), title_color, text_width);
    let body_galley = ui
        .painter()
        .layout(body, theme::font(12.0), body_color, text_width);
    let title_height = title_galley.size().y;
    let body_height = body_galley.size().y;
    let content_height = (title_height + 4.0 + body_height).max(42.0);
    let card_width = 10.0 + 42.0 + 10.0 + text_width + 10.0;
    let card_height = content_height + 20.0;

    // 只取客户区尺寸并归零到本地坐标，避免把桌面 inner_rect 原点与 pointer/锚点局部坐标混用。
    let client_size = ui
        .ctx()
        .input(|input| input.viewport().inner_rect)
        .map(|rect| rect.size())
        .unwrap_or(Vec2::new(980.0, 720.0));
    let client = Rect::from_min_size(egui::pos2(0.0, 0.0), client_size);
    let position = rune_tooltip_position(anchor, Vec2::new(card_width, card_height), client);
    let ctx = ui.ctx().clone();
    egui::Area::new(egui::Id::new(("rp-rune-tooltip", id)))
        .order(egui::Order::Tooltip)
        .fixed_pos(position)
        .show(&ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (card_rect, _) =
                ui.allocate_exact_size(Vec2::new(card_width, card_height), Sense::hover());
            let painter = ui.painter().clone();
            // 近似旧版 box-shadow（低透明多层，不引入额外依赖）。
            for offset in [egui::vec2(0.0, 8.0), egui::vec2(0.0, 14.0)] {
                painter.rect_filled(
                    card_rect.translate(offset),
                    CornerRadius::same(4),
                    Color32::from_rgba_unmultiplied(0, 0, 0, 48),
                );
            }
            painter.rect_filled(
                card_rect,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(9, 13, 21, 240),
            );
            painter.rect_stroke(
                card_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(201, 170, 113, 122)),
                egui::StrokeKind::Inside,
            );
            let icon_rect =
                Rect::from_min_size(card_rect.min + egui::vec2(10.0, 10.0), Vec2::splat(42.0));
            paint_asset_icon(
                ui,
                cache,
                icon_request(icons, DetailIconKind::Perk, id),
                icon_rect,
                PANEL_BG,
                4.0,
                "",
            );
            painter.rect_stroke(
                icon_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(201, 170, 113, 87)),
                egui::StrokeKind::Inside,
            );
            let text_x = icon_rect.right() + 10.0;
            painter.galley(
                egui::pos2(text_x, card_rect.top() + 10.0),
                title_galley,
                title_color,
            );
            painter.galley(
                egui::pos2(text_x, card_rect.top() + 10.0 + title_height + 4.0),
                body_galley,
                body_color,
            );
        });
}

fn paint_asset_icon_tint(
    ui: &mut Ui,
    cache: &mut AssetCache,
    (kind, id, path): (AssetKind, i64, Option<&str>),
    rect: Rect,
    fallback: Color32,
    radius: f32,
    tint: Color32,
) {
    if let Some(texture) = cache.get_by_id_with(ui.ctx(), kind, id, path) {
        ui.painter().image(
            texture.id(),
            rect,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            tint,
        );
        return;
    }
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius as u8), fallback);
}

fn rune_name(id: i64) -> &'static str {
    match id {
        8112 => "电刑",
        8124 => "相位猛冲",
        8005 => "强攻",
        8010 => "征服者",
        8021 => "迅捷步法",
        8437 => "余震",
        _ => "",
    }
}

fn draw_last_item_row(
    ui: &mut Ui,
    cache: &mut AssetCache,
    icons: &Option<IconMaps>,
    row: Rect,
    option: &OpggBuildOption,
) {
    ui.painter().rect_filled(row, CornerRadius::ZERO, HEADER_BG);
    let mut x = row.left() + 10.0;
    for id in option.ids.iter().take(3) {
        let rect = Rect::from_min_size(egui::pos2(x, row.center().y - 14.0), Vec2::splat(28.0));
        paint_asset_icon(
            ui,
            cache,
            icon_request(icons, DetailIconKind::Item, *id as i64),
            rect,
            PANEL_BG,
            7.0,
            "",
        );
        x += 33.0;
    }
    ui.painter().text(
        egui::pos2(row.right() - 10.0, row.center().y - 8.0),
        Align2::RIGHT_CENTER,
        format!("{:.1}%", option.win_rate * 100.0),
        theme::bold(13.0),
        Color32::from_rgb(79, 140, 255),
    );
    ui.painter().text(
        egui::pos2(row.right() - 10.0, row.center().y + 10.0),
        Align2::RIGHT_CENTER,
        format!("{} 场次", format_games(option.games)),
        theme::bold(12.0),
        TEXT_SECONDARY,
    );
}

fn champion_select_label(champion_id: i32) -> String {
    // 旧版原生 <select> 选英雄显示 champion.name（称号），窄宽度下左截断为前 2 个汉字。
    champions::title(champion_id as u64)
        .filter(|title| !title.is_empty())
        .map(|title| title.chars().take(2).collect())
        .unwrap_or_else(|| champions::display_name(champion_id as u64))
}

fn format_build(option: &OpggBuildOption) -> String {
    if !option.ids.is_empty() {
        return option
            .ids
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(" · ");
    }
    option
        .order
        .iter()
        .map(|step| match step {
            1 => "Q".to_owned(),
            2 => "W".to_owned(),
            3 => "E".to_owned(),
            4 => "R".to_owned(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" > ")
}

fn format_percent(value: f64) -> String {
    format!("{:.2}%", value * 100.0)
}

/// 旧前端 formatPercent：缺失/非数字显示 "-"（如大乱斗禁用率、斗魂胜率/KDA）。
fn format_percent_opt(value: Option<f64>) -> String {
    match value {
        Some(value) => format_percent(value),
        None => "-".to_owned(),
    }
}

fn format_percent_opt_detail(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{:.1}%", value * 100.0),
        None => "-".to_owned(),
    }
}

fn truncate(text: &str, width: f32, font_size: f32) -> String {
    let approx = (width / (font_size * 0.6)) as usize;
    if text.chars().count() <= approx.max(1) {
        text.to_owned()
    } else {
        let mut truncated: String = text.chars().take(approx.saturating_sub(1)).collect();
        truncated.push('…');
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn default_state_is_closed_and_loads_on_open() {
        let mut state = OpggWindowState::default();
        assert!(!state.is_open());
        state.open();
        assert!(state.is_open());
        assert!(state.list.is_some());
        assert_eq!(state.mode, Mode::Ranked);
        assert_eq!(state.tier, Tier::EmeraldPlus);
        assert_eq!(state.position, Position::Mid);
    }

    #[test]
    fn tier_options_match_old_version() {
        let labels: Vec<&str> = Tier::ALL.iter().map(|tier| tier.label()).collect();
        assert_eq!(
            labels,
            vec![
                "全部段位",
                "铁铜银+",
                "黄金+",
                "铂金+",
                "翡翠+",
                "钻石+",
                "大师",
                "大师+",
                "宗师",
                "王者"
            ]
        );
        assert_eq!(Mode::ALL.len(), 5);
        assert_eq!(Position::ALL.len(), 6);
    }

    #[test]
    fn rows_are_filtered_by_search_and_position() {
        let mut state = OpggWindowState::default();
        state.open();
        let rows = build_rows(&state);
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|row| row.rank > 0));
        state.search = "九尾".to_owned();
        let filtered = build_rows(&state);
        assert!(filtered.iter().any(|row| row.champion_id == 103));
    }

    #[test]
    fn selecting_champion_loads_detail_or_note() {
        let mut state = OpggWindowState::default();
        state.open();
        state.select(103, 1, 1, None, Vec::new());
        assert_eq!(
            state.selected.as_ref().map(|row| row.champion_id),
            Some(103)
        );
        assert!(state.detail.is_some());
        state.select(9999, 0, 0, None, Vec::new());
        assert!(state.detail.is_none());
        assert!(!state.status.is_empty());
    }

    #[test]
    fn search_matches_alias_id_and_clears() {
        let mut state = OpggWindowState::default();
        state.open();
        let baseline = build_rows(&state).len();
        assert!(baseline > 0);
        // 旧版 championOptionMatchesSearch：别名（火女→安妮=1）
        state.search = "火女".to_owned();
        let rows = build_rows(&state);
        assert!(
            rows.iter().any(|row| row.champion_id == 1),
            "alias search miss"
        );
        // 旧版 String(id).includes(keyword)：103 命中九尾妖狐
        state.search = "103".to_owned();
        let rows = build_rows(&state);
        assert!(
            rows.iter().any(|row| row.champion_id == 103),
            "id search miss"
        );
        // 旧版清空搜索恢复完整列表
        state.search.clear();
        assert_eq!(build_rows(&state).len(), baseline);
    }

    #[test]
    fn filter_change_keeps_detail_and_refresh_keeps_panel() {
        let mut state = OpggWindowState::default();
        state.open();
        state.select(103, 1, 1, None, Vec::new());
        assert!(state.detail.is_some());
        // 旧版 handleModeFilterChange：championId 存在时继续详情页
        state.set_mode(Mode::Aram);
        assert_eq!(state.mode, Mode::Aram);
        assert_eq!(state.tier, Tier::All);
        assert_eq!(state.position, Position::None);
        assert!(!state.follow_current);
        assert_eq!(
            state.selected.as_ref().map(|row| row.champion_id),
            Some(103)
        );
        assert!(state.detail.is_some());
        // 旧版 refreshActiveOpggPanel：详情页重载详情，不清英雄/筛选
        state.set_mode(Mode::Ranked);
        state.set_tier(Tier::EmeraldPlus);
        let tier_before = state.tier;
        state.refresh_current_panel();
        assert_eq!(state.tier, tier_before);
        assert_eq!(
            state.selected.as_ref().map(|row| row.champion_id),
            Some(103)
        );
        assert!(state.detail.is_some());
    }

    #[test]
    fn follow_without_game_returns_default_list_without_error() {
        let mut state = OpggWindowState::default();
        state.open();
        state.select(103, 1, 1, None, Vec::new());
        state.follow_current(&ClientSnapshot::default());
        assert!(state.follow_current);
        assert_eq!(state.mode, Mode::Ranked);
        assert_eq!(state.tier, Tier::EmeraldPlus);
        assert_eq!(state.position, Position::Mid);
        assert!(state.selected.is_none());
        assert!(state.list.is_some());
        assert!(state.status.is_empty(), "无对局时旧版不弹错误文案");
    }

    #[test]
    fn back_to_list_resets_filters_and_scroll_generation() {
        let mut state = OpggWindowState::default();
        state.open();
        state.select(103, 1, 1, None, Vec::new());
        state.champion_filter = 103;
        let generation = state.list_generation;
        state.back_to_list();
        assert!(state.selected.is_none());
        assert!(state.detail.is_none());
        assert_eq!(state.champion_filter, 0);
        assert_eq!(state.list_generation, generation + 1);
    }

    #[test]
    fn rune_meta_maps_name_and_description() {
        let meta = rune_meta(8112).expect("8112 电刑应存在");
        assert_eq!(meta.name, "电刑");
        assert!(meta.description.contains("自适应伤害"));
        assert!(rune_meta(999_999).is_none());
    }

    #[test]
    fn clean_rune_text_strips_lcu_markup() {
        let raw = "<b>参与击杀</b>英雄&nbsp;获得&lol-uikit>1</lol-uikit>个纪念品<br><br>冷却：20秒";
        let cleaned = clean_rune_text(raw);
        assert!(cleaned.contains("参与击杀"));
        assert!(!cleaned.contains('<'));
        assert!(!cleaned.contains('&'));
        assert!(cleaned.contains("冷却：20秒"));
    }

    #[test]
    fn rune_tooltip_prefers_full_long_description() {
        // 旧版实测：这四个符文均应显示 longDesc（含数值/冷却/触发说明）。
        let malice = rune_meta(8126).expect("8126 恶意中伤应存在");
        assert_eq!(malice.name, "恶意中伤");
        assert!(malice.description.contains("10~45"), "恶意中伤缺伤害数值");
        assert!(
            malice.description.contains("冷却时间：4秒"),
            "恶意中伤缺冷却"
        );

        let absolute = rune_meta(8233).expect("8233 绝对专注应存在");
        assert_eq!(absolute.name, "绝对专注");
        assert!(absolute.description.contains("18攻击力或30法术强度"));
        assert!(absolute.description.contains("1级时"));

        let taste = rune_meta(8139).expect("8139 血之滋味应存在");
        assert!(taste.description.contains("16-40"));
        assert!(taste.description.contains("冷却时间：20秒"));

        let electrocute = rune_meta(8112).expect("8112 电刑应存在");
        assert!(electrocute.description.contains("70 - 240"));
        assert!(electrocute.description.contains("冷却时间：20秒"));
    }

    #[test]
    fn rune_tooltip_falls_back_when_long_description_missing() {
        let fallback = pick_tooltip_text(TooltipTextSource {
            description: "",
            desc: "",
            long_desc: "",
            short_desc: "短说明",
        });
        assert_eq!(fallback, "短说明");
        let mut source = TooltipTextSource {
            description: "description",
            desc: "",
            long_desc: "long",
            short_desc: "short",
        };
        assert_eq!(pick_tooltip_text(source), "long");
        source.long_desc = "";
        assert_eq!(pick_tooltip_text(source), "description");
    }

    #[test]
    fn rune_tooltip_normalizes_breaks_and_tags() {
        let raw = "<b>治疗效果</b>：16-40<br>冷却时间：20秒<br><br>额外说明&nbsp;文本";
        let text = clean_rune_text(raw);
        assert!(!text.contains('<'));
        assert!(!text.contains('&'));
        assert!(text.contains('\n'), "br 应保留分行");
        assert!(text.contains("治疗效果"));
        assert!(text.contains("冷却时间：20秒"));
    }

    #[test]
    fn grayscale_image_has_equal_channels() {
        let image = ColorImage::from_rgba_unmultiplied([2, 1], &[255, 0, 0, 255, 0, 255, 0, 128]);
        let gray = grayscale_color_image(&image);
        for pixel in &gray.pixels {
            let [r, g, b, _] = pixel.to_array();
            assert_eq!(r, g);
            assert_eq!(g, b);
        }
    }

    #[test]
    fn tooltip_flips_above_when_bottom_space_insufficient() {
        let client = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(980.0, 720.0));
        let card = Vec2::new(280.0, 170.0);
        // 底部槽位：下方只剩 100px，空间不足，应翻到锚点上方且整卡在客户区内。
        let anchor = Rect::from_min_size(egui::pos2(100.0, 600.0), Vec2::splat(28.0));
        let position = rune_tooltip_position(anchor, card, client);
        assert!(position.y + card.y <= client.bottom() - 12.0 + 0.01);
        assert!(position.y + card.y <= anchor.top());
        assert!(position.y >= 12.0);
    }

    #[test]
    fn tooltip_below_and_clamped_inside_client() {
        let client = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(980.0, 720.0));
        let card = Vec2::new(280.0, 120.0);
        // 正常槽位：默认锚点下方 8px。
        let anchor = Rect::from_min_size(egui::pos2(200.0, 400.0), Vec2::splat(28.0));
        let position = rune_tooltip_position(anchor, card, client);
        assert!((position.y - (anchor.bottom() + 8.0)).abs() < 0.01);
        // 靠近左右边缘时水平钳制，整卡可见。
        let left = rune_tooltip_position(
            Rect::from_min_size(egui::pos2(0.0, 300.0), Vec2::splat(28.0)),
            card,
            client,
        );
        assert!(left.x >= 12.0);
        let right = rune_tooltip_position(
            Rect::from_min_size(egui::pos2(950.0, 300.0), Vec2::splat(28.0)),
            card,
            client,
        );
        assert!(right.x + card.x <= client.right() - 12.0 + 0.01);
    }

    #[test]
    fn rune_section_geometry_relative_to_outer_frame() {
        // 旧版：符文外框顶 470，内卡顶 512（relative 42），第一排按钮 522（relative 52）。
        let section = Rect::from_min_size(egui::pos2(0.0, 471.0), Vec2::new(900.0, 318.0));
        let card_top = detail_rune_body_top(section);
        assert!((card_top - 471.0 - 42.0).abs() < 0.01);
        assert!((card_top + 10.0 - 471.0 - 52.0).abs() < 0.01);
    }

    #[test]
    fn detail_section_geometry_matches_old_measurements() {
        // 旧版召唤师技能区：277..457，2 行 53px + gap9；内文起点 relative +52。
        assert!((detail_section_frame_height(53.0 * 2.0 + 9.0) - 181.0).abs() < 0.01);
        let section = Rect::from_min_size(egui::pos2(0.0, 277.0), Vec2::new(900.0, 181.0));
        assert!((detail_section_body_top(section) - (277.0 + 52.0)).abs() < 0.01);
    }

    #[test]
    fn detail_scrollbar_thumb_matches_browser_geometry() {
        let track = Rect::from_min_size(egui::pos2(963.0, 182.0), Vec2::new(8.0, 528.0));
        let thumb = detail_scrollbar_thumb(track, 528.0, 528.0 * 528.0 / 171.0, 0.0);
        assert!((thumb.height() - 171.0).abs() < 2.0);
        assert!((thumb.top() - track.top()).abs() < 0.01);
        let content = 528.0 * 528.0 / 171.0;
        let bottom = detail_scrollbar_thumb(track, 528.0, content, content - 528.0);
        assert!((bottom.bottom() - track.bottom()).abs() < 0.01);
    }

    #[test]
    fn detail_width_and_scroll_reset_flags() {
        let content = Rect::from_min_max(egui::pos2(9.0, 182.0), egui::pos2(971.0, 710.0));
        assert!((detail_content_width(content) - 922.0).abs() < 0.01);
        // section 矩形右缘 947；渲染背景最后像素 = 947-2 = 945。
        assert!((detail_section_right(content) - 947.0).abs() < 0.01);
        assert!((detail_section_right(content) - 2.0 - 945.0).abs() < 0.01);
        let section = Rect::from_min_size(egui::pos2(25.0, 277.0), Vec2::new(922.0, 181.0));
        let row_right = section.left() + 13.0 + (section.width() - 27.0);
        // row 矩形右缘 933；渲染背景最后像素 = 932。
        assert!((row_right - 933.0).abs() < 0.01);
        assert!((row_right - 1.0 - 932.0).abs() < 0.01);
        let mut state = OpggWindowState::default();
        state.select(103, 1, 1, None, Vec::new());
        assert!(state.detail_scroll_reset);
        state.detail_scroll_reset = false;
        state.back_to_list();
        assert!(state.detail_scroll_reset);
    }

    #[test]
    fn format_helpers() {
        assert_eq!(format_percent(0.5123), "51.23%");
        assert_eq!(format_tier(0), "OP");
        assert_eq!(format_tier(1), "1");
        let option = OpggBuildOption {
            label: "skill_order".to_owned(),
            ids: Vec::new(),
            order: vec![2, 1, 3, 4],
            games: 1,
            win_rate: 0.5,
            pick_rate: 0.1,
        };
        assert_eq!(format_build(&option), "W > Q > E > R");
    }

    // ---------------- 真实链路（注入假 HTTP，不联网） ----------------

    const RAW_RANKED_LIST: &str =
        include_str!("../../rp-client/fixtures/opgg/upstream/list_ranked.json");
    const RAW_ARAM_LIST: &str =
        include_str!("../../rp-client/fixtures/opgg/upstream/list_aram.json");
    const RAW_ARENA_LIST: &str =
        include_str!("../../rp-client/fixtures/opgg/upstream/list_arena.json");
    const RAW_DETAIL_RANKED: &str =
        include_str!("../../rp-client/fixtures/opgg/upstream/detail_103_ranked_mid.json");
    const RAW_DETAIL_ARAM: &str =
        include_str!("../../rp-client/fixtures/opgg/upstream/detail_103_aram.json");
    const RAW_DETAIL_ARENA: &str =
        include_str!("../../rp-client/fixtures/opgg/upstream/detail_103_arena.json");

    type Log = Arc<Mutex<Vec<String>>>;

    fn fake_live_http(
        log: Log,
        fail: Arc<Mutex<bool>>,
        slow_ranked_ms: u64,
    ) -> rp_client::opgg::OpggHttp {
        Arc::new(move |url: &str| {
            log.lock().unwrap().push(url.to_owned());
            if *fail.lock().unwrap() {
                return Err(OpggError::Network);
            }
            let slow = if url.contains("/champions/ranked/") && !url.ends_with("/versions") {
                slow_ranked_ms
            } else {
                0
            };
            if slow > 0 {
                std::thread::sleep(Duration::from_millis(slow));
            }
            if url.ends_with("/versions") {
                return Ok(r#"{"data":["16.24","16.23"]}"#.to_owned());
            }
            if url.contains("/champions/ranked?") {
                return Ok(RAW_RANKED_LIST.to_owned());
            }
            if url.contains("/champions/aram?") {
                return Ok(RAW_ARAM_LIST.to_owned());
            }
            if url.contains("/champions/arena?") {
                return Ok(RAW_ARENA_LIST.to_owned());
            }
            if url.contains("/champions/ranked/") {
                return Ok(RAW_DETAIL_RANKED.to_owned());
            }
            if url.contains("/champions/aram/") {
                return Ok(RAW_DETAIL_ARAM.to_owned());
            }
            if url.contains("/champions/arena/") {
                return Ok(RAW_DETAIL_ARENA.to_owned());
            }
            Err(OpggError::Network)
        })
    }

    fn live_state(http: rp_client::opgg::OpggHttp, cache: Option<PathBuf>) -> OpggWindowState {
        let mut state = OpggWindowState::default();
        state.source = DataSource::Live;
        state.client = OpggClient::with_http("https://og.test", cache, http);
        state.script.clear();
        state.reopen_after_ms = None;
        state
    }

    fn wait_until(
        state: &mut OpggWindowState,
        mut cond: impl FnMut(&OpggWindowState) -> bool,
    ) -> bool {
        for _ in 0..400 {
            state.poll_workers();
            if cond(state) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn temp_cache(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "rp-app-opgg-test-{}-{tag}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp cache dir");
        dir
    }

    #[test]
    fn live_list_fetch_labels_live_version_and_timestamp() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let mut state = live_state(fake_live_http(log.clone(), fail, 0), None);
        state.open();
        assert!(state.list_loading, "首开应先显示读取中，不阻塞 UI");
        assert!(
            wait_until(&mut state, |s| s.list.is_some() && !s.list_loading),
            "live list timeout"
        );
        assert_eq!(state.list.as_ref().map(|list| list.items.len()), Some(9));
        let meta = state.list_meta.as_ref().expect("list meta");
        assert_eq!(meta.version, "16.24");
        assert!(!meta.from_cache && !meta.stale);
        assert_eq!(meta.fetched_local.len(), 11, "MM-DD HH:MM");
        let (line1, line2, warn) = state.current_notice_lines();
        assert!(line1.contains("实时") && line1.contains("16.24"), "{line1}");
        assert!(line2.starts_with("拉取 "), "{line2}");
        assert!(!warn);
        let requests = log.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0],
            "https://og.test/api/kr/champions/ranked/versions"
        );
        assert_eq!(
            requests[1],
            "https://og.test/api/kr/champions/ranked?tier=emerald_plus&version=16.24"
        );
    }

    #[test]
    fn live_detail_fetch_and_mode_switch_do_not_cross_page() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let mut state = live_state(fake_live_http(log.clone(), fail, 0), None);
        state.open();
        assert!(wait_until(&mut state, |s| s.list.is_some() && !s.list_loading));

        state.select(103, 1, 1, None, Vec::new());
        assert!(state.detail.is_none(), "切英雄先清旧详情，防串页");
        assert!(state.detail_loading);
        assert!(wait_until(&mut state, |s| s.detail.is_some() && !s.detail_loading));
        let detail = state.detail.as_ref().expect("ranked detail");
        assert_eq!(detail.champion_id, 103);
        assert_eq!(detail.mode, "ranked");
        assert_eq!(detail.position, "mid");
        assert_eq!(detail.tier, "emerald_plus");
        assert_eq!(detail.skill_orders.len(), 4);
        assert_eq!(detail.core_items.len(), 5);
        assert_eq!(detail.last_items.len(), 15);
        assert!(!detail.augments.is_empty() || detail.augments.is_empty());
        let meta = state.detail_meta.as_ref().expect("detail meta");
        assert_eq!(meta.version, "16.24");
        assert!(state.current_notice().contains("实时"));

        // 切模式（详情页保留英雄）：先清旧详情，再取新筛选的详情；旧查询结果不得回填。
        state.set_mode(Mode::Arena);
        assert_eq!(state.selected.as_ref().map(|s| s.champion_id), Some(103));
        assert!(state.detail.is_none());
        assert!(state.detail_loading);
        assert!(wait_until(&mut state, |s| s.detail.is_some() && !s.detail_loading));
        let arena = state.detail.as_ref().expect("arena detail");
        assert_eq!(arena.champion_id, 103);
        assert_eq!(arena.mode, "arena");
        assert_eq!(arena.position, "none");
        assert_eq!(arena.tier, "all");
        assert!(arena.stats.win_rate.is_none(), "斗魂无 win_rate");
        assert!(arena.stats.kda.is_none());
        assert_eq!(format_percent_opt_detail(arena.stats.win_rate), "-");
        assert!(arena.skill_orders.len() > 0);
        assert!(arena.augments.is_empty());
        assert_eq!(
            state.detail_meta.as_ref().map(|m| m.version.as_str()),
            Some("16.24")
        );
        let requests = log.lock().unwrap().clone();
        assert!(requests.contains(
            &"https://og.test/api/kr/champions/arena/103?tier=all&version=16.24".to_owned()
        ));
        assert_eq!(state.detail_matches_current_for_test(), Some(true));
        assert!(state.list.is_none(), "切模式后未回列表，旧列表不应残留");

        state.back_to_list();
        assert!(wait_until(&mut state, |s| s.list.is_some() && !s.list_loading));
        let list = state.list.as_ref().expect("arena list");
        assert_eq!(list.mode, "arena");
        assert_eq!(list.tier, "all");
        assert_eq!(list.items.len(), 5);
        assert_eq!(
            state.list_meta.as_ref().map(|m| m.version.as_str()),
            Some("16.24")
        );
        assert_eq!(state.list_matches_current_for_test(), Some(true));
    }

    #[test]
    fn stale_hero_response_is_dropped() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let mut state = live_state(fake_live_http(log.clone(), fail, 250), None);
        state.select(103, 1, 1, None, Vec::new());
        std::thread::sleep(Duration::from_millis(30));
        state.select(86, 2, 2, None, Vec::new());
        assert_eq!(state.selected.as_ref().map(|s| s.champion_id), Some(86));
        assert!(
            wait_until(&mut state, |s| s.detail.is_some() && !s.detail_loading),
            "86 detail timeout"
        );
        assert_eq!(state.detail.as_ref().map(|d| d.champion_id), Some(86));
        let seq_after = state.detail_seq;
        // 等足够久让 103 的慢响应到达；必须被丢弃，不得覆盖 86。
        std::thread::sleep(Duration::from_millis(380));
        state.poll_workers();
        assert_eq!(state.detail.as_ref().map(|d| d.champion_id), Some(86));
        assert_eq!(state.selected.as_ref().map(|s| s.champion_id), Some(86));
        assert_eq!(state.detail_seq, seq_after);
        assert_eq!(state.detail_matches_current_for_test(), Some(true));
        let requests = log.lock().unwrap().clone();
        assert!(requests.iter().any(|url| url.contains("/ranked/103/mid")));
        assert!(requests.iter().any(|url| url.contains("/ranked/86/mid")));
    }

    #[test]
    fn stale_filter_response_is_dropped() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let mut state = live_state(fake_live_http(log.clone(), fail, 250), None);
        state.select(103, 1, 1, None, Vec::new());
        std::thread::sleep(Duration::from_millis(30));
        state.set_mode(Mode::Arena);
        assert!(state.detail.is_none());
        assert!(
            wait_until(&mut state, |s| s.detail.is_some() && !s.detail_loading),
            "arena detail timeout"
        );
        let seq_after = state.detail_seq;
        std::thread::sleep(Duration::from_millis(380));
        state.poll_workers();
        let detail = state.detail.as_ref().expect("detail");
        assert_eq!(detail.mode, "arena", "旧 ranked 慢响应不得覆盖 arena");
        assert_eq!(detail.position, "none");
        assert_eq!(state.selected.as_ref().map(|s| s.champion_id), Some(103));
        assert_eq!(state.detail_seq, seq_after);
        assert_eq!(state.detail_matches_current_for_test(), Some(true));
    }

    #[test]
    fn live_failure_without_cache_shows_error_and_retry_recovers() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(true));
        let mut state = live_state(fake_live_http(log.clone(), fail.clone(), 0), None);
        state.open();
        assert!(
            wait_until(&mut state, |s| !s.list_loading && s.list_retryable()),
            "list error state timeout"
        );
        assert!(state.list.is_none());
        assert_eq!(state.list_meta.as_ref().map(|m| m.version.clone()), None);
        let err = state.list_error.clone().expect("list error");
        assert!(err.contains("网络请求失败"), "{err}");
        assert!(state.status.contains("网络请求失败"));
        assert!(state.current_notice().contains("请求失败"));
        assert!(state.current_notice_lines().2, "错误态用警示色");

        // 网络恢复后重试：重新走真实链路。
        *fail.lock().unwrap() = false;
        state.retry_current_panel();
        assert!(wait_until(&mut state, |s| s.list.is_some() && !s.list_loading));
        assert_eq!(state.list.as_ref().map(|l| l.items.len()), Some(9));
        assert!(state.list_error.is_none());
        assert!(state.current_notice().contains("实时"));

        // 详情失败 + 重试恢复。
        *fail.lock().unwrap() = true;
        state.select(103, 1, 1, None, Vec::new());
        assert!(
            wait_until(&mut state, |s| !s.detail_loading && s.detail_retryable()),
            "detail error state timeout"
        );
        assert!(state.detail.is_none());
        let derr = state.detail_error.clone().expect("detail error");
        assert!(derr.contains("网络请求失败"), "{derr}");
        assert!(state.current_notice().contains("请求失败"));
        *fail.lock().unwrap() = false;
        state.retry_current_panel();
        assert!(wait_until(&mut state, |s| s.detail.is_some() && !s.detail_loading));
        assert_eq!(state.detail.as_ref().map(|d| d.champion_id), Some(103));
        assert!(state.detail_error.is_none());
    }

    #[test]
    fn live_failure_with_cache_shows_timestamped_stale_and_refresh_recovers() {
        let cache = temp_cache("stale-window");
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let mut state = live_state(
            fake_live_http(log.clone(), fail.clone(), 0),
            Some(cache.clone()),
        );
        state.open();
        assert!(wait_until(&mut state, |s| s.list.is_some() && !s.list_loading));
        let fetched_local = state.list_meta.as_ref().unwrap().fetched_local.clone();
        let version = state.list_meta.as_ref().unwrap().version.clone();
        assert!(state.current_notice().contains("实时"));

        // 网络失败 + 刷新（force）：回退到明确标时的真实缓存，绝不冒充实时。
        *fail.lock().unwrap() = true;
        state.refresh_current_panel();
        assert!(
            wait_until(&mut state, |s| !s.list_loading
                && s.list_meta.as_ref().is_some_and(|m| m.stale)),
            "stale list timeout"
        );
        let meta = state.list_meta.as_ref().expect("stale meta");
        assert!(meta.from_cache && meta.stale);
        assert_eq!(meta.version, version);
        assert_eq!(meta.fetched_local, fetched_local);
        assert_eq!(state.list.as_ref().map(|l| l.items.len()), Some(9));
        assert!(state.list_error.is_some(), "保留网络失败原因");
        let (line1, line2, warn) = state.current_notice_lines();
        assert!(line1.contains("缓存(网络失败)"), "{line1}");
        assert!(line2.starts_with("拉取 "), "{line2}");
        assert!(warn);
        assert!(
            !state.list_retryable(),
            "有缓存时显示缓存，不弹整页错误重试"
        );

        // 详情失败回退：同样带拉取时间。
        *fail.lock().unwrap() = false;
        state.select(103, 1, 1, None, Vec::new());
        assert!(wait_until(&mut state, |s| s.detail.is_some() && !s.detail_loading));
        let detail_local = state.detail_meta.as_ref().unwrap().fetched_local.clone();
        let detail_version = state.detail_meta.as_ref().unwrap().version.clone();
        *fail.lock().unwrap() = true;
        state.refresh_current_panel();
        assert!(
            wait_until(&mut state, |s| !s.detail_loading
                && s.detail_meta.as_ref().is_some_and(|m| m.stale)),
            "stale detail timeout"
        );
        let dmeta = state.detail_meta.as_ref().expect("stale detail meta");
        assert!(dmeta.from_cache && dmeta.stale);
        assert_eq!(dmeta.version, detail_version);
        assert_eq!(dmeta.fetched_local, detail_local);
        assert_eq!(state.detail.as_ref().map(|d| d.champion_id), Some(103));
        assert!(state.detail_error.is_some());
        let (line1, _, warn) = state.current_notice_lines();
        assert!(line1.contains("缓存(网络失败)"), "{line1}");
        assert!(warn);

        // 网络恢复后刷新：重新实时。
        *fail.lock().unwrap() = false;
        state.refresh_current_panel();
        assert!(
            wait_until(&mut state, |s| !s.detail_loading
                && s.detail_meta.as_ref().is_some_and(|m| !m.stale)),
            "recovered detail timeout"
        );
        assert!(state.current_notice().contains("实时"));
        assert!(state.detail_error.is_none());
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn repeated_open_reuses_state_without_refetch() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let mut state = live_state(fake_live_http(log.clone(), fail, 0), None);
        state.open();
        assert!(wait_until(&mut state, |s| s.list.is_some() && !s.list_loading));
        state.select(103, 1, 1, None, Vec::new());
        assert!(wait_until(&mut state, |s| s.detail.is_some() && !s.detail_loading));
        let requests_before = log.lock().unwrap().len();
        let list_seq = state.list_seq;
        let detail_seq = state.detail_seq;

        // 重复打开（再次点击 OP.GG）：复用同一状态/视图，不重新拉取，也不清详情。
        state.open();
        std::thread::sleep(Duration::from_millis(80));
        state.poll_workers();
        assert!(state.is_open());
        assert_eq!(state.list_seq, list_seq);
        assert_eq!(state.detail_seq, detail_seq);
        assert_eq!(state.list.as_ref().map(|l| l.items.len()), Some(9));
        assert_eq!(state.detail.as_ref().map(|d| d.champion_id), Some(103));
        assert_eq!(log.lock().unwrap().len(), requests_before);

        // 关闭后重新打开：已有数据仍直接复用，不重取。
        state.open = false;
        state.open();
        std::thread::sleep(Duration::from_millis(80));
        state.poll_workers();
        assert_eq!(log.lock().unwrap().len(), requests_before);
        assert_eq!(state.list.as_ref().map(|l| l.items.len()), Some(9));
        assert_eq!(state.detail.as_ref().map(|d| d.champion_id), Some(103));
    }

    #[test]
    fn offline_mode_is_labeled_non_live() {
        let mut state = OpggWindowState::default();
        assert_eq!(state.source, DataSource::Offline, "单测默认离线，不联网");
        state.open();
        assert!(state.list.is_some());
        let meta = state.list_meta.as_ref().expect("offline meta");
        assert!(meta.fetched_local.is_empty());
        assert_eq!(meta.version, "16.23");
        let (line1, line2, warn) = state.current_notice_lines();
        assert!(
            line1.contains("离线夹具") && line1.contains("非实时"),
            "{line1}"
        );
        assert!(line2.contains("16.23"), "{line2}");
        assert!(!warn);
        assert!(state.current_notice().contains("离线夹具"));
        assert!(state.list_rx.is_none() && state.detail_rx.is_none());
        // 离线缺失详情：同样明确标注非实时。
        state.select(9999, 0, 0, None, Vec::new());
        assert!(state.detail.is_none());
        assert!(state.status.contains("非实时"), "{}", state.status);
        assert!(state.status.contains("离线夹具"), "{}", state.status);
        assert!(
            !state.detail_retryable(),
            "离线未覆盖不是网络错误，不弹重试"
        );
        let (line1, _, _) = state.current_notice_lines();
        assert!(
            line1.contains("离线夹具") && line1.contains("非实时"),
            "{line1}"
        );
    }

    #[test]
    fn script_actions_drive_filters_and_selection() {
        let mut state = OpggWindowState::default();
        state.open();
        let snapshot = ClientSnapshot::default();
        state.run_script_action("mode:arena", &snapshot);
        assert_eq!(state.mode, Mode::Arena);
        assert_eq!(state.tier, Tier::All);
        assert_eq!(state.position, Position::None);
        assert!(state.list.is_some());
        state.run_script_action("select:103", &snapshot);
        assert_eq!(state.selected.as_ref().map(|s| s.champion_id), Some(103));
        assert!(state.detail.is_some());
        state.run_script_action("back", &snapshot);
        assert!(state.selected.is_none());
        assert!(state.list.is_some());
        state.run_script_action("mode:ranked", &snapshot);
        state.run_script_action("tier:emerald_plus", &snapshot);
        state.run_script_action("position:mid", &snapshot);
        assert_eq!(state.mode, Mode::Ranked);
        assert_eq!(state.tier, Tier::EmeraldPlus);
        assert_eq!(state.position, Position::Mid);
        state.run_script_action("search:九尾", &snapshot);
        assert_eq!(state.search, "九尾");
        assert!(!state.follow_current);
    }
}
