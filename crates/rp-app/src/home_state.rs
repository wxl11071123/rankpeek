//! 首页本地状态。每个账号每天抽一次，避开最近七签，保留十四条历史。
use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

mod fortunes;
pub use fortunes::BOOK;
const EDITION: u8 = 2;

/// 单日抽签记录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FortuneEntry {
    /// 本地日期 YYYY-MM-DD。
    pub date: String,
    /// 旧签池下标不对应百签，保留原记录但不重新解释。
    #[serde(default)]
    edition: u8,
    /// BOOK 中从零起的下标。
    pub fortune_index: usize,
}

/// 单个账号的抽签历史（最多 14 条）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FortuneRecord {
    #[serde(default)]
    pub history: Vec<FortuneEntry>,
}

/// home-state.json 文件内容。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HomeStateFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub fortune: BTreeMap<String, FortuneRecord>,
}

fn default_version() -> u32 {
    1
}

/// 首页本地状态（App 持有）。
pub struct FortuneState {
    path: PathBuf,
    file: HomeStateFile,
    account_key: String,
}

impl FortuneState {
    /// 加载本地状态（文件缺失/损坏时用空状态）。
    pub fn load(account_key: impl Into<String>) -> Self {
        let path = state_path();
        let file = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<HomeStateFile>(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            file,
            account_key: account_key.into(),
        }
    }

    /// 切换账号（puuid 变化时调用）。
    pub fn set_account(&mut self, account_key: impl Into<String>) {
        self.account_key = account_key.into();
    }

    /// 今日该账号已抽到的签文（None = 未抽）。
    pub fn today_label(&self) -> Option<&'static str> {
        let today = today_key();
        let record = self.file.fortune.get(&self.account_key)?;
        let entry = record
            .history
            .iter()
            .find(|entry| entry.edition == EDITION && entry.date == today)?;
        BOOK.get(entry.fortune_index).map(|f| f.title)
    }

    /// 抽取今日运势；已抽过返回今日签文，否则随机抽取并持久化。
    pub fn draw_today(&mut self, bridge: bool) -> &'static str {
        let today = today_key();
        let seed = draw_seed(&self.account_key, &today);
        let record = self
            .file
            .fortune
            .entry(self.account_key.clone())
            .or_default();
        let label = draw_with(record, &today, seed, bridge);
        let _ = self.save();
        label
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.file)?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// 抽签（纯函数，便于单测）：同一天返回已抽结果；否则避开最近 7 条随机抽并写入历史（最多 14 条）。
fn draw_with(record: &mut FortuneRecord, today: &str, seed: u64, bridge: bool) -> &'static str {
    if let Some(f) = record
        .history
        .iter()
        .find(|entry| entry.edition == EDITION && entry.date == today)
        .and_then(|entry| BOOK.get(entry.fortune_index))
    {
        return f.title;
    }
    record
        .history
        .retain(|entry| entry.edition != EDITION || entry.fortune_index < BOOK.len());
    let recent: Vec<_> = record
        .history
        .iter()
        .rev()
        .filter(|entry| entry.edition == EDITION)
        .take(7)
        .map(|entry| entry.fortune_index)
        .collect();
    let index = fortunes::pick(seed, bridge, &recent);
    record.history.push(FortuneEntry {
        date: today.to_owned(),
        edition: EDITION,
        fortune_index: index,
    });
    if record.history.len() > 14 {
        let drain = record.history.len() - 14;
        record.history.drain(..drain);
    }
    BOOK[index].title
}

fn draw_seed(account: &str, today: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in account.bytes().chain(today.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 本地日期（旧版按本地时区；这里按固定 UTC+8 计算，避免引入时区依赖）。
pub fn today_key() -> String {
    let now_ms = rp_core::now_unix_ms() as i64 + 8 * 3_600_000;
    let days = now_ms.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn state_path() -> PathBuf {
    crate::settings_store::ui_data_root().join("home-state.json")
}

// ---------------------------------------------------------------------------
// 首页战绩趋势状态（旧 HomeChart.vue / services/homeChartEntries.ts 数据口径）
// ---------------------------------------------------------------------------

/// 趋势渲染阶段（与当前账号/连接状态绑定；非 Ready 时条目一律清空）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrendPhase {
    /// 未连接客户端或无账号：旧文案「连接客户端后查看战绩趋势」。
    #[default]
    Disconnected,
    /// 战绩后台加载中，或 Ready 数据仍属于上一账号：旧文案「正在读取最近战绩...」。
    Loading,
    /// 战绩后台加载失败：旧文案「战绩趋势加载失败」。
    Failed,
    /// 当前账号的战绩摘要已就绪（可能 0 条排位/0 个指标点）。
    Ready,
}

/// 趋势条目构建的详情来源（生产为 MatchDetailUi 的按 puuid 读穿透缓存；单测用内存 Map）。
pub trait TrendDetailSource {
    /// 取该账号在该对局中的详情；无缓存/无匹配参与者时返回 None。
    fn trend_detail(&mut self, puuid: &str, match_id: &str) -> Option<&rp_store::MatchDetail>;
}

impl TrendDetailSource for crate::match_detail_ui::MatchDetailUi {
    fn trend_detail(&mut self, puuid: &str, match_id: &str) -> Option<&rp_store::MatchDetail> {
        self.get(puuid, match_id)
    }
}

/// 首页趋势跨帧状态。
///
/// 不保存任何夹具/上一账号条目：内容仅来自 ctx.matches（当前账号 Ready 行）与
/// ctx.match_detail 详情；非 Ready、断开、账号不一致时立即清空。为避免详情晚到
/// 造成条目陈旧，Ready 帧按当前行与详情重建（MatchDetailUi 自身按 puuid+match_id
/// 缓存读穿透，重算为轻量纯计算，不做网络/阻塞 IO）。
#[derive(Debug, Clone, Default)]
pub struct TrendUiState {
    phase: TrendPhase,
    /// 仅属于 account（当前 puuid）的条目；离开 Ready/换号即清空。
    entries: Vec<rp_business::legacy_frontend::trends::TrendEntry>,
    /// 条目所属账号（puuid）；用于换号时先清空再重建，绝不混用。
    account: Option<String>,
}

impl TrendUiState {
    /// 当前阶段。
    pub fn phase(&self) -> TrendPhase {
        self.phase
    }

    /// 当前账号的条目（非 Ready 恒为空切片）。
    pub fn entries(&self) -> &[rp_business::legacy_frontend::trends::TrendEntry] {
        &self.entries
    }

    pub(crate) fn entries_mut(
        &mut self,
    ) -> &mut [rp_business::legacy_frontend::trends::TrendEntry] {
        &mut self.entries
    }

    /// 条目所属账号（仅 Ready 时为 Some）。
    pub fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }

    fn clear(&mut self, phase: TrendPhase) {
        self.entries.clear();
        self.account = None;
        self.phase = phase;
    }

    /// 根据连接快照、当前账号与 MatchesLoad 同步趋势阶段与条目。
    ///
    /// - 未连接/无 puuid → Disconnected，清空；
    /// - 战绩 Loading → Loading，清空；Failed → Failed，清空；
    /// - Ready 但账号不是当前 snapshot puuid（或无账号）→ Loading，清空；
    /// - Ready 且账号一致 → 仅用当前账号行 + 详情重建条目（先清空旧账号内容）。
    pub fn sync<D: TrendDetailSource + ?Sized>(
        &mut self,
        connected: bool,
        snapshot_puuid: Option<&str>,
        matches: &crate::legacy_matches::MatchesUiState,
        details: &mut D,
    ) {
        let snapshot_puuid = snapshot_puuid
            .map(str::trim)
            .filter(|puuid| !puuid.is_empty());
        if !connected || snapshot_puuid.is_none() {
            self.clear(TrendPhase::Disconnected);
            return;
        }
        let puuid = snapshot_puuid.unwrap_or_default();
        match &matches.load {
            crate::legacy_matches::MatchesLoad::Loading => self.clear(TrendPhase::Loading),
            crate::legacy_matches::MatchesLoad::Failed(_) => self.clear(TrendPhase::Failed),
            crate::legacy_matches::MatchesLoad::Ready(data) => {
                let ready_account = data.account.as_ref().map(|account| account.puuid.as_str());
                if ready_account != Some(puuid) {
                    // 换号/旧账号数据尚未替换：清空并等待新账号加载。
                    self.clear(TrendPhase::Loading);
                    return;
                }
                // 换号（即使 Ready 数据账号已变）先清空旧账号条目，再按当前 puuid 重建。
                if self
                    .account
                    .as_deref()
                    .is_some_and(|account| account != puuid)
                {
                    self.clear(TrendPhase::Loading);
                }
                let entries = build_trend_entries(puuid, &data.matches, details);
                self.entries = entries;
                self.account = Some(puuid.to_owned());
                self.phase = TrendPhase::Ready;
            }
        }
    }
}

/// 当前账号行 + 详情 → 趋势条目（旧 createHomeChartEntry 口径；仅排位 420/440 参与聚合）。
///
/// - 摘要 K/D/A/win 必须完整且 championId 为正（旧 hasCompleteParticipantStats /
///   hasPositiveChampionId）；详情只按 puuid 匹配当前账号，缺失/不匹配时不借用他人数据。
/// - 详情仅补齐：金币、对英雄伤害、视野分、分路；伤害转化率 = 伤害/金币*100（旧版在无
///   challenges.damagePerGold 时的第二公式）；15 分钟经济差来自详情，RP 指数由首页按需加载时间线后补齐。
/// - 零击杀短局按旧 isShortZeroKdaSummary 剔除：K/D/A 全 0 且时长 < 300s 且（金币缺失或
///   ≤1200）且（伤害缺失或 ≤1000）。
pub fn trend_entry_from_sources(
    puuid: &str,
    row: &rp_store::legacy_sqlite::MatchRecordRow,
    detail: Option<&rp_store::MatchDetail>,
) -> Option<rp_business::legacy_frontend::trends::TrendEntry> {
    use rp_business::legacy_frontend::trends::TrendEntry;

    let win = match row.win? {
        1 => true,
        0 => false,
        _ => return None,
    };
    let champion_id = row.champion_id.filter(|id| *id > 0)?;
    let _ = champion_id;
    let kills = row.kills?;
    let deaths = row.deaths?;
    let assists = row.assists?;

    // 详情参与者必须与当前账号 puuid 匹配，绝不把其他玩家的详情 stats 记到当前账号。
    let participant = detail.and_then(|detail| {
        detail
            .participants
            .iter()
            .find(|participant| participant.puuid.as_deref() == Some(puuid))
    });

    let duration_secs = row
        .game_duration
        .or_else(|| detail.and_then(|detail| detail.duration_secs));
    // 旧 createHomeChartEntry：stats = {...summaryStats, ...detailStats}；新摘要行已有
    // gold_earned/total_damage 列时作底，详情参与者匹配时覆盖。
    let gold = participant
        .and_then(|participant| participant.gold_earned)
        .or(row.gold_earned)
        .map(|value| value as f64);
    let damage = participant
        .and_then(|participant| participant.damage_to_champions)
        .or(row.total_damage_dealt_to_champions)
        .map(|value| value as f64);

    // 旧 isShortZeroKdaSummary：仅 0/0/0 短局且无经济/伤害佐证时剔除。
    if kills == 0 && deaths == 0 && assists == 0 {
        if let Some(seconds) = duration_secs {
            if seconds < 300
                && gold.is_none_or(|value| value <= 1200.0)
                && damage.is_none_or(|value| value <= 1000.0)
            {
                return None;
            }
        }
    }

    let lane = resolve_trend_lane(participant, row);
    let game_creation = row
        .game_creation
        .or_else(|| detail.and_then(|detail| detail.game_creation_ms))
        .unwrap_or(0);
    let queue_id = row
        .queue_id
        .or_else(|| detail.and_then(|detail| detail.queue_id))
        .unwrap_or(0);
    let game_id = row
        .match_id
        .parse::<i64>()
        .ok()
        .or_else(|| detail.and_then(|detail| detail.game_id))
        .unwrap_or(0);
    let vision_score = participant
        .and_then(|participant| participant.vision_score)
        .map(|value| value as f64);
    let damage_rate = match (gold, damage) {
        (Some(gold), Some(damage)) if gold > 0.0 && damage > 0.0 => Some(damage / gold * 100.0),
        _ => None,
    };

    Some(TrendEntry {
        game_id,
        game_creation,
        queue_id,
        win,
        lane,
        rp_index: None,
        kills: kills as f64,
        deaths: deaths as f64,
        assists: assists as f64,
        gold,
        vision_score,
        damage_rate,
        gold_diff15: participant.and_then(|p| p.gold_diff15).map(|v| v as f64),
    })
}

/// 构建当前账号的全部趋势条目（含非排位行；由 aggregate_trend 按 420/440 过滤）。
pub fn build_trend_entries<D: TrendDetailSource + ?Sized>(
    puuid: &str,
    rows: &[rp_store::legacy_sqlite::MatchRecordRow],
    details: &mut D,
) -> Vec<rp_business::legacy_frontend::trends::TrendEntry> {
    let mut entries = Vec::new();
    for row in rows {
        // 防御：只认当前账号的行（切换账号过程中即使数据混杂也不串号）。
        if !row.account_puuid.is_empty() && row.account_puuid != puuid {
            continue;
        }
        let detail = details.trend_detail(puuid, &row.match_id);
        if let Some(entry) = trend_entry_from_sources(puuid, row, detail) {
            entries.push(entry);
        }
    }
    // 旧 createHomeChartEntries：按 gameCreation 倒序（随后 aggregate_trend 取最近 10 场并反转正序）。
    entries.sort_by(|left, right| {
        right
            .game_creation
            .cmp(&left.game_creation)
            .then_with(|| right.game_id.cmp(&left.game_id))
    });
    entries
}

/// 旧 homeChartEntries.resolveLane + normalizeLane：详情 lane/position/role 与摘要 lane/role。
fn resolve_trend_lane(
    participant: Option<&rp_store::ParticipantDetail>,
    row: &rp_store::legacy_sqlite::MatchRecordRow,
) -> rp_business::legacy_frontend::trends::TrendLane {
    use rp_business::legacy_frontend::trends::TrendLane;

    fn normalized(value: Option<&str>) -> String {
        value
            .unwrap_or_default()
            .trim()
            .to_ascii_uppercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("_")
    }

    let detail_lane = normalized(participant.and_then(|player| player.lane.as_deref()));
    let detail_role = normalized(participant.and_then(|player| player.role.as_deref()));
    let detail_position = normalized(participant.and_then(|player| player.position.as_deref()));
    let summary_lane = normalized(row.lane.as_deref());
    let summary_role = normalized(row.role.as_deref());

    let candidates = [
        detail_lane.clone(),
        detail_position.clone(),
        summary_lane.clone(),
        summary_role.clone(),
        detail_role.clone(),
    ];
    if candidates.iter().any(|value| value == "JUNGLE") {
        return TrendLane::Jungle;
    }
    if candidates.iter().any(|value| value == "TOP") {
        return TrendLane::Top;
    }
    if candidates
        .iter()
        .any(|value| value == "MIDDLE" || value == "MID")
    {
        return TrendLane::Mid;
    }
    let is_support = detail_role.contains("SUPPORT")
        || summary_role.contains("SUPPORT")
        || detail_position == "UTILITY"
        || detail_position == "SUPPORT"
        || summary_lane == "UTILITY"
        || detail_lane == "UTILITY";
    if is_support {
        return TrendLane::Support;
    }
    let is_bottom = detail_lane == "BOTTOM"
        || detail_lane == "BOT"
        || detail_role == "DUO_CARRY"
        || summary_role == "DUO_CARRY"
        || detail_position == "BOTTOM"
        || detail_position == "BOT"
        || summary_lane == "BOTTOM"
        || summary_lane == "BOT";
    if is_bottom {
        return TrendLane::Bottom;
    }
    TrendLane::Unknown
}

/// 旧 HomeChart emptyText：断开/加载/失败/无排位/当前指标无点，各有独立空态文案。
/// 返回 None 表示有可绘制点。
pub fn trend_empty_text(
    phase: TrendPhase,
    series: &rp_business::legacy_frontend::trends::TrendSeries,
) -> Option<&'static str> {
    match phase {
        TrendPhase::Disconnected => Some("连接客户端后查看战绩趋势"),
        TrendPhase::Loading => Some("正在读取最近战绩..."),
        TrendPhase::Failed => Some("战绩趋势加载失败"),
        TrendPhase::Ready => {
            if series.summary.matches == 0 {
                Some("请先多打排位哦~")
            } else if series.points.is_empty() {
                Some("暂无数据")
            } else {
                None
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_once_per_day_and_avoid_recent() {
        let mut record = FortuneRecord::default();
        let first = draw_with(&mut record, "2026-12-01", 7, true);
        assert_eq!(record.history.len(), 1);
        let again = draw_with(&mut record, "2026-12-01", 99, false);
        assert_eq!(first, again);
        assert_eq!(record.history.len(), 1);

        // 连续 7 天不重复，同一天不增长。
        for day in 2..=7 {
            let label = draw_with(&mut record, &format!("2026-12-0{day}"), day, false);
            assert_eq!(record.history.len(), day as usize);
            assert!(BOOK.iter().any(|f| f.title == label));
        }
        let indices: std::collections::HashSet<usize> = record
            .history
            .iter()
            .map(|entry| entry.fortune_index)
            .collect();
        assert_eq!(indices.len(), 7);
    }

    #[test]
    fn legacy_index_does_not_change_meaning() {
        let mut r: FortuneRecord =
            serde_json::from_str(r#"{"history":[{"date":"2026-12-01","fortune_index":38}]}"#)
                .unwrap();
        assert_eq!(draw_with(&mut r, "2026-12-01", 0, false), "天命所归");
        let mut restored: FortuneRecord =
            serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(
            draw_with(&mut restored, "2026-12-01", 990, true),
            "天命所归"
        );
        assert_eq!(restored.history.len(), 2);
    }

    #[test]
    fn history_is_pruned_to_14() {
        let mut record = FortuneRecord::default();
        for day in 1..=20 {
            draw_with(&mut record, &format!("2026-11-{day:02}"), day, false);
        }
        assert_eq!(record.history.len(), 14);
    }

    #[test]
    fn today_key_is_local_date() {
        let key = today_key();
        assert_eq!(key.len(), 10);
        assert_eq!(&key[4..5], "-");
        assert_eq!(&key[7..8], "-");
    }

    // -----------------------------------------------------------------------
    // 首页趋势：旧夹具逐点对照 / 队列与位置筛选 / 账号隔离 / 空态
    // -----------------------------------------------------------------------
    use rp_business::legacy_frontend::trends::{
        aggregate_trend as aggregate, TrendEntry, TrendLane, TrendMetric, TrendOptions as Options,
        TrendQueue as Queue,
    };
    use rp_store::legacy_sqlite::{AccountRow, MatchRecordRow};
    use rp_store::{MatchDetail, ParticipantDetail};
    use std::collections::HashMap;

    /// 仅在测试中保留的旧版真实 SGP 排位夹具（3 场 420 + 10 场海斗噪声）；运行时绝不引用。
    const TREND_FIXTURE: &str =
        include_str!("../../rp-business/fixtures/ui-parity/trends_real_ranked.json");

    impl TrendDetailSource for HashMap<String, MatchDetail> {
        fn trend_detail(&mut self, _puuid: &str, match_id: &str) -> Option<&MatchDetail> {
            self.get(match_id)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        match_id: &str,
        account: &str,
        queue_id: i64,
        created: i64,
        champion_id: i64,
        win: i64,
        kills: i64,
        deaths: i64,
        assists: i64,
        lane: &str,
        duration: Option<i64>,
    ) -> MatchRecordRow {
        MatchRecordRow {
            id: 0,
            region: "CN".to_owned(),
            match_id: match_id.to_owned(),
            account_puuid: account.to_owned(),
            queue_id: Some(queue_id),
            queue_name: None,
            game_mode: None,
            game_version: None,
            game_creation: Some(created),
            game_duration: duration,
            champion_id: Some(champion_id),
            win: Some(win),
            kills: Some(kills),
            deaths: Some(deaths),
            assists: Some(assists),
            lane: Some(lane.to_owned()),
            role: None,
            fetched_at: String::new(),
            updated_at: String::new(),
            gold_earned: None,
            total_damage_dealt_to_champions: None,
            team_kills: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn detail_with(
        match_id: &str,
        puuid: &str,
        queue_id: i64,
        created: i64,
        kills: i64,
        deaths: i64,
        assists: i64,
        lane: &str,
        win: bool,
        gold: Option<i64>,
        damage: Option<i64>,
        vision: Option<i64>,
        duration: Option<i64>,
    ) -> MatchDetail {
        MatchDetail {
            match_id: match_id.to_owned(),
            game_id: match_id.parse::<i64>().ok(),
            region: Some("CN".to_owned()),
            queue_id: Some(queue_id),
            queue_name: None,
            game_mode: None,
            game_type: None,
            map_id: None,
            game_creation_ms: Some(created),
            duration_secs: duration,
            game_version: None,
            winning_team: Some(if win { 100 } else { 200 }),
            ranked_source: None,
            sea_source: None,
            source: rp_store::MatchDetailSource::MatchDetails,
            participants: vec![ParticipantDetail {
                participant_id: 1,
                team_id: if win { 100 } else { 200 },
                champion_id: Some(141),
                puuid: Some(puuid.to_owned()),
                lane: Some(lane.to_owned()),
                position: None,
                role: None,
                kills: Some(kills),
                deaths: Some(deaths),
                assists: Some(assists),
                win: Some(win),
                gold_earned: gold,
                damage_to_champions: damage,
                vision_score: vision,
                ..Default::default()
            }],
            teams: Vec::new(),
        }
    }

    fn account_row(puuid: &str) -> AccountRow {
        AccountRow {
            id: 1,
            region: "CN".to_owned(),
            puuid: puuid.to_owned(),
            game_name: Some("测试号".to_owned()),
            tag_line: Some("0001".to_owned()),
            summoner_name: None,
            display_name: Some("测试号#0001".to_owned()),
            profile_icon_id: None,
            summoner_level: None,
            last_selected: 1,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn ready_matches(
        account: Option<&str>,
        loaded_at: u64,
        rows: Vec<MatchRecordRow>,
    ) -> crate::legacy_matches::MatchesUiState {
        crate::legacy_matches::MatchesUiState {
            load: crate::legacy_matches::MatchesLoad::Ready(Box::new(
                crate::legacy_matches::MatchesData {
                    source_path: std::path::PathBuf::new(),
                    copy_path: std::path::PathBuf::new(),
                    accounts: Vec::new(),
                    account: account.map(account_row),
                    matches: rows,
                    total_rows: 0,
                    db_bytes: 0,
                    wal_bytes: 0,
                    loaded_at_unix_ms: loaded_at,
                    warnings: Vec::new(),
                },
            )),
            refreshing: false,
        }
    }

    fn lane_upper(lane: TrendLane) -> &'static str {
        match lane {
            TrendLane::All => "ALL",
            TrendLane::Top => "TOP",
            TrendLane::Jungle => "JUNGLE",
            TrendLane::Mid => "MIDDLE",
            TrendLane::Bottom => "BOTTOM",
            TrendLane::Support => "SUPPORT",
            TrendLane::Unknown => "UNKNOWN",
        }
    }

    #[test]
    fn real_fixture_points_match_old_for_supported_metrics_and_filters() {
        let fixture: Vec<TrendEntry> = serde_json::from_str(TREND_FIXTURE).expect("old fixture");
        assert_eq!(fixture.len(), 13);
        let mut rows = Vec::new();
        let mut details: HashMap<String, MatchDetail> = HashMap::new();
        for entry in &fixture {
            let id = entry.game_id.to_string();
            let lane = lane_upper(entry.lane);
            rows.push(row(
                &id,
                "acct-real",
                entry.queue_id,
                entry.game_creation,
                141,
                i64::from(entry.win),
                entry.kills as i64,
                entry.deaths as i64,
                entry.assists as i64,
                lane,
                Some(1800),
            ));
            let gold = entry.gold.unwrap_or_default().round() as i64;
            let damage = entry
                .damage_rate
                .map(|rate| (rate / 100.0 * gold as f64).round() as i64);
            details.insert(
                id.clone(),
                detail_with(
                    &id,
                    "acct-real",
                    entry.queue_id,
                    entry.game_creation,
                    entry.kills as i64,
                    entry.deaths as i64,
                    entry.assists as i64,
                    lane,
                    entry.win,
                    Some(gold),
                    damage,
                    entry.vision_score.map(|value| value.round() as i64),
                    Some(1800),
                ),
            );
        }
        let built = build_trend_entries("acct-real", &rows, &mut details);
        assert_eq!(built.len(), 13);
        assert!(built.iter().all(|entry| entry.rp_index.is_none()));
        assert!(built.iter().all(|entry| entry.gold_diff15.is_none()));

        // 至少两种旧指标逐点对照 + 队列/位置筛选：击杀、死亡、助攻、经济、伤害转化率、
        // 视野分、滚动胜率全部与旧版夹具一致（只比可得字段；RP/15 分钟经济差见下）。
        for metric in [
            TrendMetric::Kills,
            TrendMetric::Deaths,
            TrendMetric::Assists,
            TrendMetric::Gold,
            TrendMetric::DamageRate,
            TrendMetric::VisionScore,
            TrendMetric::WinRate,
        ] {
            let options = Options {
                metric,
                ..Options::default()
            };
            let expected = aggregate(&fixture, &options);
            let actual = aggregate(&built, &options);
            assert_eq!(
                actual.points.len(),
                expected.points.len(),
                "metric {metric:?}"
            );
            assert_eq!(
                actual.summary.matches, expected.summary.matches,
                "metric {metric:?}"
            );
            assert_eq!(
                actual.summary.wins, expected.summary.wins,
                "metric {metric:?}"
            );
            assert_eq!(
                actual.summary.losses, expected.summary.losses,
                "metric {metric:?}"
            );
            assert_eq!(
                actual.summary.win_rate, expected.summary.win_rate,
                "metric {metric:?}"
            );
            for (left, right) in actual.points.iter().zip(expected.points.iter()) {
                assert_eq!(left.game_id, right.game_id, "metric {metric:?} game id");
                assert!(
                    (left.value - right.value).abs() < 1e-4,
                    "metric {metric:?}: {} vs {}",
                    left.value,
                    right.value
                );
            }
        }

        // 位置筛选：旧夹具 420 中 jungle 2 场、bottom 1 场、top 0 场，逐点一致。
        for (lane, expected_len) in [
            (TrendLane::Jungle, 2usize),
            (TrendLane::Bottom, 1),
            (TrendLane::Top, 0),
        ] {
            let options = Options {
                lane,
                metric: TrendMetric::Kills,
                ..Options::default()
            };
            let expected = aggregate(&fixture, &options);
            let actual = aggregate(&built, &options);
            assert_eq!(expected.points.len(), expected_len, "fixture lane {lane:?}");
            assert_eq!(actual.points.len(), expected.points.len(), "lane {lane:?}");
            assert_eq!(
                actual.summary.matches, expected.summary.matches,
                "lane {lane:?}"
            );
            for (left, right) in actual.points.iter().zip(expected.points.iter()) {
                assert_eq!(left.game_id, right.game_id, "lane {lane:?} game");
                assert!(
                    (left.value - right.value).abs() < 1e-9,
                    "lane {lane:?} value"
                );
            }
        }

        // 灵活组排（440）：夹具与真实历史均无 440 → 两边都无点（切队列不残留 420）。
        let flex = Options {
            queue: Queue::Flex,
            metric: TrendMetric::Kills,
            ..Options::default()
        };
        assert!(aggregate(&fixture, &flex).points.is_empty());
        assert!(aggregate(&built, &flex).points.is_empty());

        // RP 指数与 15 分钟经济差：新数据源无字段 → 不造值；旧夹具有 3 点。
        let rp_expected = aggregate(
            &fixture,
            &Options {
                metric: TrendMetric::RpIndex,
                ..Options::default()
            },
        );
        let rp_actual = aggregate(
            &built,
            &Options {
                metric: TrendMetric::RpIndex,
                ..Options::default()
            },
        );
        assert_eq!(rp_expected.points.len(), 3);
        assert!(rp_actual.points.is_empty());
        assert!(rp_actual.summary.avg_rp_index.is_none());
        assert_eq!(rp_actual.summary.matches, rp_expected.summary.matches);
        let gd_expected = aggregate(
            &fixture,
            &Options {
                metric: TrendMetric::GoldDiff15,
                ..Options::default()
            },
        );
        let gd_actual = aggregate(
            &built,
            &Options {
                metric: TrendMetric::GoldDiff15,
                ..Options::default()
            },
        );
        assert_eq!(gd_expected.points.len(), 3);
        assert!(gd_actual.points.is_empty());
    }

    #[test]
    fn quality_and_zero_kda_rules_match_old_behavior() {
        let base = row(
            "3001",
            "acct",
            420,
            1000,
            141,
            0,
            0,
            0,
            0,
            "JUNGLE",
            Some(200),
        );
        assert!(
            trend_entry_from_sources("acct", &base, None).is_none(),
            "0/0/0 短局无经济/伤害佐证按旧口径剔除"
        );
        let with_gold = detail_with(
            "3001",
            "acct",
            420,
            1000,
            0,
            0,
            0,
            "JUNGLE",
            false,
            Some(1500),
            Some(0),
            Some(0),
            Some(200),
        );
        assert!(trend_entry_from_sources("acct", &base, Some(&with_gold)).is_some());
        let mut long_enough = base.clone();
        long_enough.game_duration = Some(300);
        assert!(trend_entry_from_sources("acct", &long_enough, None).is_some());
        let mut no_duration = base.clone();
        no_duration.game_duration = None;
        assert!(trend_entry_from_sources("acct", &no_duration, None).is_some());
        let mut non_zero = base.clone();
        non_zero.kills = Some(1);
        assert!(trend_entry_from_sources("acct", &non_zero, None).is_some());

        let mut no_win = base.clone();
        no_win.win = None;
        assert!(trend_entry_from_sources("acct", &no_win, Some(&with_gold)).is_none());
        let mut no_kills = base.clone();
        no_kills.kills = None;
        assert!(trend_entry_from_sources("acct", &no_kills, Some(&with_gold)).is_none());
        let mut bad_champion = base.clone();
        bad_champion.champion_id = Some(0);
        assert!(trend_entry_from_sources("acct", &bad_champion, Some(&with_gold)).is_none());

        // 摘要行列 gold/damage 作底，详情参与者匹配时覆盖（旧 stats 合并口径）。
        let mut summary_stats = base.clone();
        summary_stats.kills = Some(2);
        summary_stats.gold_earned = Some(4000);
        summary_stats.total_damage_dealt_to_champions = Some(2000);
        let summary_only = trend_entry_from_sources("acct", &summary_stats, None)
            .expect("summary gold/damage entry");
        assert_eq!(summary_only.gold, Some(4000.0));
        assert!((summary_only.damage_rate.expect("rate") - 50.0).abs() < 1e-9);
        let override_detail = detail_with(
            "3001",
            "acct",
            420,
            1000,
            2,
            0,
            0,
            "JUNGLE",
            true,
            Some(8000),
            Some(4000),
            Some(10),
            Some(200),
        );
        let overridden = trend_entry_from_sources("acct", &summary_stats, Some(&override_detail))
            .expect("detail override entry");
        assert_eq!(overridden.gold, Some(8000.0));
        assert!((overridden.damage_rate.expect("rate") - 50.0).abs() < 1e-9);
        assert_eq!(overridden.vision_score, Some(10.0));

        // 详情属于其他 puuid：不得把他人金币/伤害/视野/分路记到当前账号。
        let mut another = base.clone();
        another.kills = Some(2);
        let foreign = detail_with(
            "3001",
            "other-account",
            420,
            1000,
            9,
            9,
            9,
            "TOP",
            true,
            Some(9999),
            Some(9999),
            Some(99),
            Some(200),
        );
        let entry =
            trend_entry_from_sources("acct", &another, Some(&foreign)).expect("summary-only entry");
        assert_eq!(entry.gold, None);
        assert_eq!(entry.damage_rate, None);
        assert_eq!(entry.vision_score, None);
        assert_eq!(entry.kills, 2.0);
        assert_eq!(entry.lane, TrendLane::Jungle);
    }

    #[test]
    fn lane_resolution_and_detail_override_match_old_chart() {
        let mut base = row(
            "4001",
            "acct",
            420,
            1000,
            141,
            1,
            2,
            1,
            3,
            "TOP",
            Some(1800),
        );
        for (raw, expected) in [
            ("TOP", TrendLane::Top),
            ("JUNGLE", TrendLane::Jungle),
            ("MIDDLE", TrendLane::Mid),
            ("MID", TrendLane::Mid),
            ("BOTTOM", TrendLane::Bottom),
            ("BOT", TrendLane::Bottom),
            ("UTILITY", TrendLane::Support),
            ("NONE", TrendLane::Unknown),
        ] {
            base.lane = Some(raw.to_owned());
            base.role = None;
            let entry = trend_entry_from_sources("acct", &base, None).expect("entry");
            assert_eq!(entry.lane, expected, "summary lane {raw}");
        }
        base.lane = None;
        base.role = Some("SUPPORT".to_owned());
        assert_eq!(
            trend_entry_from_sources("acct", &base, None)
                .expect("entry")
                .lane,
            TrendLane::Support
        );
        base.role = Some("DUO_CARRY".to_owned());
        assert_eq!(
            trend_entry_from_sources("acct", &base, None)
                .expect("entry")
                .lane,
            TrendLane::Bottom
        );

        // 详情分路/位置优先；详情角色 SUPPORT / 位置 UTILITY 归辅助（旧 normalizeLane）。
        base.lane = Some("TOP".to_owned());
        base.role = None;
        let detail = detail_with(
            "4001",
            "acct",
            420,
            1000,
            2,
            1,
            3,
            "JUNGLE",
            true,
            Some(5000),
            Some(1500),
            Some(12),
            Some(1800),
        );
        let entry = trend_entry_from_sources("acct", &base, Some(&detail)).expect("entry");
        assert_eq!(entry.lane, TrendLane::Jungle);
        assert_eq!(entry.gold, Some(5000.0));
        assert_eq!(entry.vision_score, Some(12.0));
        assert!((entry.damage_rate.expect("damage rate") - 30.0).abs() < 1e-9);

        let mut position_only = detail.clone();
        position_only.participants[0].lane = None;
        position_only.participants[0].position = Some("UTILITY".to_owned());
        base.lane = None;
        assert_eq!(
            trend_entry_from_sources("acct", &base, Some(&position_only))
                .expect("entry")
                .lane,
            TrendLane::Support
        );

        // 金币<=0 或伤害缺失时伤害转化率保持 None（不造 0/Infinity）。
        let zero_gold = detail_with(
            "4001",
            "acct",
            420,
            1000,
            2,
            1,
            3,
            "TOP",
            true,
            Some(0),
            Some(100),
            Some(1),
            Some(1800),
        );
        assert_eq!(
            trend_entry_from_sources("acct", &base, Some(&zero_gold))
                .expect("entry")
                .damage_rate,
            None
        );
    }

    #[test]
    fn queue_440_position_filters_and_display_window() {
        let rows = vec![
            row(
                "5001",
                "acct",
                420,
                1000,
                141,
                1,
                3,
                1,
                2,
                "JUNGLE",
                Some(1800),
            ),
            row(
                "5002",
                "acct",
                420,
                2000,
                141,
                0,
                1,
                4,
                2,
                "BOTTOM",
                Some(1800),
            ),
            row(
                "5003",
                "acct",
                440,
                3000,
                222,
                1,
                7,
                2,
                5,
                "TOP",
                Some(1800),
            ),
            row(
                "5004",
                "acct",
                440,
                4000,
                222,
                0,
                2,
                6,
                3,
                "TOP",
                Some(1800),
            ),
            row(
                "5005",
                "acct",
                2400,
                5000,
                333,
                1,
                20,
                5,
                10,
                "UNKNOWN",
                Some(1800),
            ),
        ];
        let mut details: HashMap<String, MatchDetail> = HashMap::new();
        for detail in [
            detail_with(
                "5001",
                "acct",
                420,
                1000,
                3,
                1,
                2,
                "JUNGLE",
                true,
                Some(5000),
                Some(3000),
                Some(10),
                Some(1800),
            ),
            detail_with(
                "5002",
                "acct",
                420,
                2000,
                1,
                4,
                2,
                "BOTTOM",
                false,
                Some(5000),
                Some(2000),
                Some(8),
                Some(1800),
            ),
            detail_with(
                "5003",
                "acct",
                440,
                3000,
                7,
                2,
                5,
                "TOP",
                true,
                Some(9000),
                Some(5000),
                Some(15),
                Some(1800),
            ),
            detail_with(
                "5004",
                "acct",
                440,
                4000,
                2,
                6,
                3,
                "TOP",
                false,
                Some(6000),
                Some(2500),
                Some(9),
                Some(1800),
            ),
        ] {
            details.insert(detail.match_id.clone(), detail);
        }
        let built = build_trend_entries("acct", &rows, &mut details);
        assert_eq!(built.len(), 5, "2400 噪声保留在条目中，由队列过滤排除");

        let solo_all = aggregate(
            &built,
            &Options {
                metric: TrendMetric::Kills,
                ..Options::default()
            },
        );
        assert_eq!(solo_all.queue_id, 420);
        assert_eq!(solo_all.points.len(), 2);
        assert_eq!(solo_all.summary.matches, 2);
        assert_eq!(solo_all.summary.wins, 1);
        let solo_jungle = aggregate(
            &built,
            &Options {
                lane: TrendLane::Jungle,
                metric: TrendMetric::Kills,
                ..Options::default()
            },
        );
        assert_eq!(solo_jungle.points.len(), 1);
        assert_eq!(solo_jungle.points[0].game_id, 5001);
        let solo_top = aggregate(
            &built,
            &Options {
                lane: TrendLane::Top,
                ..Options::default()
            },
        );
        assert_eq!(solo_top.summary.matches, 0);
        assert_eq!(
            trend_empty_text(TrendPhase::Ready, &solo_top),
            Some("请先多打排位哦~")
        );

        let flex_all = aggregate(
            &built,
            &Options {
                queue: Queue::Flex,
                metric: TrendMetric::Kills,
                ..Options::default()
            },
        );
        assert_eq!(flex_all.points.len(), 2);
        assert_eq!(flex_all.summary.wins, 1);
        assert_eq!(flex_all.summary.win_rate, Some(0.5));
        let flex_top = aggregate(
            &built,
            &Options {
                queue: Queue::Flex,
                lane: TrendLane::Top,
                metric: TrendMetric::Kills,
                ..Options::default()
            },
        );
        assert_eq!(flex_top.points.len(), 2);
        assert_eq!(flex_top.points[0].game_id, 5003);
        assert_eq!(flex_top.points[1].game_id, 5004);
        let flex_support = aggregate(
            &built,
            &Options {
                queue: Queue::Flex,
                lane: TrendLane::Support,
                ..Options::default()
            },
        );
        assert_eq!(flex_support.summary.matches, 0);
    }

    #[test]
    fn trend_state_isolates_account_disconnect_loading_failed_and_empty() {
        let mut state = TrendUiState::default();
        let mut details: HashMap<String, MatchDetail> = HashMap::new();
        assert_eq!(state.phase(), TrendPhase::Disconnected);
        assert!(state.entries().is_empty());

        let rows_a = vec![row(
            "1001",
            "acct-a",
            420,
            1000,
            141,
            1,
            3,
            1,
            2,
            "JUNGLE",
            Some(1800),
        )];
        let matches_a = ready_matches(Some("acct-a"), 10, rows_a);
        state.sync(true, Some("acct-a"), &matches_a, &mut details);
        assert_eq!(state.phase(), TrendPhase::Ready);
        assert_eq!(state.account(), Some("acct-a"));
        assert_eq!(state.entries().len(), 1);
        assert_eq!(state.entries()[0].kills, 3.0);

        // 加载中：清空上一账号条目，不显示样本。
        let loading = crate::legacy_matches::MatchesUiState {
            load: crate::legacy_matches::MatchesLoad::Loading,
            refreshing: false,
        };
        state.sync(true, Some("acct-a"), &loading, &mut details);
        assert_eq!(state.phase(), TrendPhase::Loading);
        assert!(state.entries().is_empty());
        assert!(state.account().is_none());

        // 失败：清空。
        let failed = crate::legacy_matches::MatchesUiState {
            load: crate::legacy_matches::MatchesLoad::Failed(crate::legacy_matches::MatchesError {
                kind: crate::legacy_matches::MatchesErrorKind::MissingDatabase,
                message: "隔离夹具：数据库不存在".to_owned(),
                source_path: std::path::PathBuf::from("missing-rankpeek.db"),
            }),
            refreshing: false,
        };
        state.sync(true, Some("acct-a"), &failed, &mut details);
        assert_eq!(state.phase(), TrendPhase::Failed);
        assert!(state.entries().is_empty());

        // 断开：即使 Ready 数据还在，也立即清空。
        state.sync(true, Some("acct-a"), &matches_a, &mut details);
        assert_eq!(state.entries().len(), 1);
        state.sync(false, Some("acct-a"), &matches_a, &mut details);
        assert_eq!(state.phase(), TrendPhase::Disconnected);
        assert!(state.entries().is_empty());
        assert!(state.account().is_none());

        // 换号中（Ready 仍是 A，snapshot 已变 B）：清空并 Loading，绝不显示 A。
        state.sync(true, Some("acct-a"), &matches_a, &mut details);
        assert_eq!(state.entries().len(), 1);
        state.sync(true, Some("acct-b"), &matches_a, &mut details);
        assert_eq!(state.phase(), TrendPhase::Loading);
        assert!(state.entries().is_empty());
        assert!(state.account().is_none());

        // Ready B：只剩 B 的条目；A 的 gameId 绝不残留。
        let rows_b = vec![row(
            "2001",
            "acct-b",
            440,
            2000,
            222,
            1,
            5,
            2,
            1,
            "TOP",
            Some(1800),
        )];
        let matches_b = ready_matches(Some("acct-b"), 20, rows_b);
        state.sync(true, Some("acct-b"), &matches_b, &mut details);
        assert_eq!(state.phase(), TrendPhase::Ready);
        assert_eq!(state.account(), Some("acct-b"));
        assert_eq!(state.entries().len(), 1);
        assert_eq!(state.entries()[0].game_id, 2001);
        assert_eq!(state.entries()[0].lane, TrendLane::Top);

        // 无数据 Ready：仍为 Ready，条目空，文案由 chart 层给出「请先多打排位哦~」。
        let empty = ready_matches(Some("acct-b"), 30, Vec::new());
        state.sync(true, Some("acct-b"), &empty, &mut details);
        assert_eq!(state.phase(), TrendPhase::Ready);
        assert!(state.entries().is_empty());
        let series = aggregate(&[], &Options::default());
        assert_eq!(
            trend_empty_text(state.phase(), &series),
            Some("请先多打排位哦~")
        );

        // 再次加载：上一账号空态不残留任何条目。
        state.sync(true, Some("acct-a"), &matches_a, &mut details);
        assert_eq!(state.entries().len(), 1);
        state.sync(true, Some("acct-a"), &loading, &mut details);
        assert!(state.entries().is_empty());
    }

    #[test]
    fn trend_empty_text_covers_old_chart_states() {
        let empty_series = aggregate(&[], &Options::default());
        assert_eq!(
            trend_empty_text(TrendPhase::Disconnected, &empty_series),
            Some("连接客户端后查看战绩趋势")
        );
        assert_eq!(
            trend_empty_text(TrendPhase::Loading, &empty_series),
            Some("正在读取最近战绩...")
        );
        assert_eq!(
            trend_empty_text(TrendPhase::Failed, &empty_series),
            Some("战绩趋势加载失败")
        );
        let entry = TrendEntry {
            game_id: 1,
            game_creation: 1000,
            queue_id: 420,
            win: true,
            lane: TrendLane::Jungle,
            rp_index: None,
            kills: 3.0,
            deaths: 1.0,
            assists: 2.0,
            gold: Some(5000.0),
            vision_score: None,
            damage_rate: None,
            gold_diff15: None,
        };
        let rp_series = aggregate(
            &[entry.clone()],
            &Options {
                metric: TrendMetric::RpIndex,
                ..Options::default()
            },
        );
        assert_eq!(rp_series.summary.matches, 1);
        assert!(rp_series.points.is_empty());
        assert_eq!(
            trend_empty_text(TrendPhase::Ready, &rp_series),
            Some("暂无数据")
        );
        let kills_series = aggregate(
            &[entry],
            &Options {
                metric: TrendMetric::Kills,
                ..Options::default()
            },
        );
        assert_eq!(trend_empty_text(TrendPhase::Ready, &kills_series), None);
    }
}
