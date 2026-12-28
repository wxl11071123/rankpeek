//! 页面注册表：严格按旧版 RP 1.6.1 的 7 个侧栏入口。
//!
//! 首页已按旧版布局还原；其余页面本轮先保留旧版页面框架 + “还原中”占位，
//! 不出现旧版没有的入口（报告/关于/搜索等已从导航移除）。

use eframe::egui;
use rp_core::client::ClientSnapshot;

use crate::assets::UiAssets;
use crate::legacy_matches::MatchesUiState;
use crate::reports::ReportsLoad;
use crate::theme::Palette;

pub mod ai_analysis;
mod artwork;
pub mod gaming;
pub mod hextech;
pub mod home;
pub mod match_history;
mod profile_tags;
mod ranked_charts;
mod rp_panel;
pub mod settings;
pub mod summoner;

/// 页面标识（顺序与旧版侧栏一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageId {
    Home,
    Gaming,
    Summoner,
    MatchHistory,
    AiAnalysis,
    Hextech,
    Settings,
}

impl PageId {
    /// 全部页面（旧版侧栏顺序）。
    pub const ALL: [Self; 7] = [
        Self::Home,
        Self::Gaming,
        Self::Summoner,
        Self::MatchHistory,
        Self::AiAnalysis,
        Self::Hextech,
        Self::Settings,
    ];

    /// 侧栏文案（旧版 zh-CN）。
    pub fn title(self) -> &'static str {
        match self {
            Self::Home => "首页",
            Self::Gaming => "对战信息",
            Self::Summoner => "战绩查询",
            Self::MatchHistory => "我的战绩",
            Self::AiAnalysis => "AI 分析",
            Self::Hextech => "海斗",
            Self::Settings => "设置",
        }
    }

    /// 导航图标下标（与 assets 中的 3x PNG 顺序一致）。
    pub fn icon_index(self) -> usize {
        match self {
            Self::Home => 0,
            Self::Gaming => 1,
            Self::Summoner => 2,
            Self::MatchHistory => 3,
            Self::AiAnalysis => 4,
            Self::Hextech => 5,
            Self::Settings => 6,
        }
    }

    /// 启动环境变量/调试用短代码。
    pub fn from_code(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "home" => Some(Self::Home),
            "gaming" => Some(Self::Gaming),
            "summoner" => Some(Self::Summoner),
            "match-history" | "match_history" | "matches" => Some(Self::MatchHistory),
            "ai-analysis" | "ai" => Some(Self::AiAnalysis),
            "hextech" | "arena" | "sea-analysis" => Some(Self::Hextech),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }
}

/// 页面请求 App 执行的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    SeaAnalysis,
    /// 刷新连接（旧版首页按钮）。
    RefreshConnection,
    /// 弹一条轻量提示。
    ShowToast(String),
    /// 抽取今日运势。
    DrawFortune,
    /// 重新读取复盘记录。
    RefreshReports,
    /// 打开报告详情（详情还原中）。
    OpenReport(String),
    /// 同步当前账号并重新加载本地战绩。
    ReloadMatches,
    /// 按需读取尚未缓存的对局详情。
    FetchMatchDetail(crate::match_history_data::DetailKey, String),
    /// 按 Riot ID 查询他人战绩。
    LookupSummoner(String),
    LoadMoreSummonerMatches {
        puuid: String,
        offset: usize,
    },
    /// 切换主题。
    SetTheme(crate::theme::ThemeChoice),
    /// 打开 OP.GG 独立窗口。
    OpenOpggWindow,
    /// 手动验收电子教练报告。
    GenerateCoachSummary,
    /// 打开全部战绩，或定位到首页点选的那一局。
    OpenHistory(Option<String>),
}

/// 页面渲染上下文（只读快照/数据 + 可变页面内状态）。
pub struct PageCtx<'a> {
    pub ui: &'a mut egui::Ui,
    pub p: &'a Palette,
    pub assets: &'a UiAssets,
    pub snapshot: &'a ClientSnapshot,
    pub matches: &'a MatchesUiState,
    pub reports: &'a ReportsLoad,
    pub home: &'a mut home::HomeUiState,
    /// 对战信息页状态（自动分析开关等）。
    pub gaming: &'a mut gaming::GamingUiState,
    /// 我的战绩页状态（筛选/展开/加载更多）。
    pub match_history: &'a mut match_history::MatchHistoryUiState,
    /// 异步游戏素材缓存（英雄头像等）。
    pub assets_cache: &'a mut crate::asset_cache::AssetCache,
    /// 他人战绩查询结果（后台线程事件）。
    pub summoner_lookup: Option<&'a crate::data::LookupEvent>,
    /// 战绩查询页状态（搜索/最近查询/筛选）。
    pub summoner: &'a mut summoner::SummonerUiState,
    /// AI 分析页状态（历史报告筛选）。
    pub ai_analysis: &'a mut ai_analysis::AiAnalysisUiState,
    /// 海斗页状态（数据包/搜索/tab）。
    pub hextech: &'a mut hextech::HextechUiState,
    /// 设置页状态。
    pub settings: &'a mut settings::SettingsUiState,
    /// 当前主题（设置页外观切换用）。
    pub theme: crate::theme::ThemeChoice,
    /// 报告页状态（列表加载/筛选）。
    pub reports_ui: &'a mut crate::reports::ReportsUiState,
    /// LCU 游戏素材目录（技能/装备/符文 iconPath）。
    pub catalog: &'a crate::game_catalog::GameCatalog,
    /// 旧库对局详情缓存。
    pub match_detail: &'a mut crate::match_detail_ui::MatchDetailUi,
    /// 今日已抽到的运势标签（None = 今日未抽）。
    pub fortune_label: Option<&'a str>,
    /// 等待刷新完成的连接状态（按钮显示“刷新中”）。
    pub refresh_pending: bool,
    /// 账号头像纹理（None 用兜底占位）。
    pub avatar: Option<&'a egui::TextureHandle>,
}

/// 渲染页面。
pub fn render(page: PageId, ctx: &mut PageCtx<'_>) -> Vec<Action> {
    match page {
        PageId::Home => home::render(ctx),
        PageId::Gaming => gaming::render(ctx),
        PageId::MatchHistory => match_history::render(ctx),
        PageId::Summoner => summoner::render(ctx),
        PageId::AiAnalysis => ai_analysis::render(ctx),
        PageId::Hextech => hextech::render(ctx),
        PageId::Settings => settings::render(ctx),
    }
}
