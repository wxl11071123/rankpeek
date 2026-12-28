//! 旧版 Electron/Vue 前端业务逻辑的 Rust 移植（UI 还原用，产物给工位2 首页/标题栏）。
//!
//! 新任务书以 RP 1.6.1 界面/交互为唯一基准，首页需要：抽个签、战绩趋势（RP 指数）、
//! 段位中文名、公告中心。这些逻辑原本只在旧前端 JS 里，本模块按**逐值对拍**移植：
//!
//! | 模块 | 旧前端出处 | 状态 |
//! | --- | --- | --- |
//! | [`rp_index`] | `renderer/services/matchRpIndex.ts`（打包 `matchRpIndex-B9tsDtam.js`） | RP 指数逐值对拍（真实 200 场） |
//! | [`tier_map`] | `renderer/utils/constants.ts`、`utils/rankDisplay.ts`、段位图标 import | 中文名/短名/图标文件名映射 |
//! | [`fortune`] | `renderer/utils/homeInsights.ts` + `views/HomeView.vue` | 每日抽签（选择逻辑对拍 + 确定性种子） |
//! | [`announcements`] | `renderer/services/rankpeekCloudClient.ts` + `components/AppAnnouncements.vue` | 公告模型/拉取/已读忽略持久化 |
//! | [`trends`] | `renderer/services/homeChartEntries.ts` | 按队列/指标的时间序列聚合 |
//!
//! 旧前端 TS/打包 JS 只读引用；对拍 golden 由 Node 跑旧打包 chunk 生成，见
//! `crates/rp-business/fixtures/ui-parity/` 与 `docs/research/ui-data-parity.md`。

pub mod announcements;
pub mod fortune;
pub mod lane;
pub mod rp_index;
pub mod tier_map;
pub mod trends;
pub mod types;

pub use announcements::{
    parse_announcement_body, Announcement, AnnouncementBlock, AnnouncementCenter,
    AnnouncementConfig, AnnouncementDisplay, AnnouncementLevel, AnnouncementQuery,
    AnnouncementSnapshot, AnnouncementSource, AnnouncementState, AnnouncementStateStore,
    AnnouncementView,
};
pub use fortune::{
    draw_daily_fortune, draw_daily_fortune_with_rng, get_current_fortune, get_fortune_by_id,
    get_today_key, Fortune, FortuneDraw, FortuneHistoryEntry, FortuneRecord, FortuneStore,
    FortuneTone, FORTUNE_POOL,
};
pub use lane::ParticipantLane;
pub use rp_index::{
    create_match_rp_index_model, create_rp_trend_label, format_rp_score, MatchRpIndexModel,
    MatchRpIndexOptions, RpIndexPoint, RpIndexUnavailableReason, RpPlayerIndex, RP_TREND_LABELS,
};
pub use tier_map::{
    format_rank_tier, get_tier_cn, get_tier_short, tier_icon_file, TierDisplay, TIER_CN_MAP,
    TIER_SHORT_MAP,
};
pub use trends::{
    aggregate_trend, TrendEntry, TrendLane, TrendMetric, TrendOptions, TrendPoint, TrendQueue,
    TrendSeries, TrendSummary,
};
pub use types::{
    GameDetail, GameParticipant, GameStats, MatchTimeline, ParticipantFrame, ParticipantTimeline,
    TimelineEvent, TimelineFrame,
};
