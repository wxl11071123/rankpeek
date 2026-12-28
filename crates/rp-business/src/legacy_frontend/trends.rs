//! 战绩趋势聚合（旧 HomeChart.vue + services/homeChartEntries.ts 的图表数据口径移植）。
//!
//! 旧版首页图表：
//! - 队列固定 420（单双排）/ 440（灵活组排），后端按 queueId 取最近 50 场；
//! - `createHomeChartEntries` 按 gameCreation 倒序生成条目，再取最近 10 场、反转为时间正序；
//! - 可选分路过滤（all/top/jungle/mid/bottom/support/unknown）；
//! - 指标含 RP 指数（每局 RP 模型里当前账号的 finalScore）等；RP 缺失的点直接跳过。
//!
//! 本模块把上述「过滤 + 指标取值 + 时间序列」抽成纯函数，输入由调用方从 rp-store 战绩/导出 JSON 组装，
//! 不依赖网络；任务书要求的「胜率」指标旧 HomeChart 没有，这里定义为「最近 N 场滚动胜率」
//! （N 默认 10，可在 [`TrendOptions`] 调整），口径写入 docs/research/ui-data-parity.md §5。

use serde::{Deserialize, Deserializer, Serialize};

/// 首页趋势队列（旧 QueueMode）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrendQueue {
    /// 单双排（420）。
    Solo,
    /// 灵活组排（440）。
    Flex,
}

impl TrendQueue {
    /// 队列 id。
    pub fn queue_id(self) -> i64 {
        match self {
            TrendQueue::Solo => 420,
            TrendQueue::Flex => 440,
        }
    }

    /// 从 queueId 解析（只支持 420/440）。
    pub fn from_queue_id(queue_id: i64) -> Option<Self> {
        match queue_id {
            420 => Some(TrendQueue::Solo),
            440 => Some(TrendQueue::Flex),
            _ => None,
        }
    }

    /// 旧 UI 标签。
    pub fn label_zh(self) -> &'static str {
        match self {
            TrendQueue::Solo => "单双排",
            TrendQueue::Flex => "灵活组排",
        }
    }
}

/// 趋势分路（旧 HomeChartLaneKey）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrendLane {
    /// 全部分路。
    #[default]
    All,
    /// 上路。
    Top,
    /// 打野。
    Jungle,
    /// 中路。
    Mid,
    /// 下路。
    Bottom,
    /// 辅助。
    Support,
    /// 未识别。
    Unknown,
}

impl TrendLane {
    /// 从存储/接口里的 lane 字符串解析（未知 → unknown）。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
            "top" => TrendLane::Top,
            "jungle" => TrendLane::Jungle,
            "mid" | "middle" => TrendLane::Mid,
            "bottom" => TrendLane::Bottom,
            "support" => TrendLane::Support,
            "all" => TrendLane::All,
            _ => TrendLane::Unknown,
        }
    }

    /// 旧 UI 标签。
    pub fn label_zh(self) -> &'static str {
        match self {
            TrendLane::All => "全部分路",
            TrendLane::Top => "上路",
            TrendLane::Jungle => "打野",
            TrendLane::Mid => "中路",
            TrendLane::Bottom => "下路",
            TrendLane::Support => "辅助",
            TrendLane::Unknown => "未知",
        }
    }
}

impl<'de> Deserialize<'de> for TrendLane {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(deserializer)?;
        Ok(Self::parse(raw.as_deref()))
    }
}

/// 趋势指标（旧 HomeChart METRIC_OPTIONS 子集 + 任务书要求的胜率）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TrendMetric {
    /// RP 指数（每局 RP 模型 finalScore）。
    RpIndex,
    /// 滚动胜率（0~1；最近 N 场）。
    WinRate,
    /// KDA = (k+a)/max(1,d)。
    Kda,
    /// 击杀。
    Kills,
    /// 死亡。
    Deaths,
    /// 助攻。
    Assists,
    /// 经济。
    Gold,
    /// 伤害转化率（%）。
    DamageRate,
    /// 15 分钟对线经济差。
    GoldDiff15,
    /// 视野得分。
    VisionScore,
}

impl TrendMetric {
    /// 指标名（与旧 HomeChart 字段名一致）。
    pub fn as_str(self) -> &'static str {
        match self {
            TrendMetric::RpIndex => "rpIndex",
            TrendMetric::WinRate => "winRate",
            TrendMetric::Kda => "kda",
            TrendMetric::Kills => "kills",
            TrendMetric::Deaths => "deaths",
            TrendMetric::Assists => "assists",
            TrendMetric::Gold => "gold",
            TrendMetric::DamageRate => "damageRate",
            TrendMetric::GoldDiff15 => "goldDiff15",
            TrendMetric::VisionScore => "visionScore",
        }
    }

    /// 旧 UI 标签。
    pub fn label_zh(self) -> &'static str {
        match self {
            TrendMetric::RpIndex => "RP 指数",
            TrendMetric::WinRate => "胜率",
            TrendMetric::Kda => "KDA",
            TrendMetric::Kills => "击杀",
            TrendMetric::Deaths => "死亡",
            TrendMetric::Assists => "助攻",
            TrendMetric::Gold => "经济",
            TrendMetric::DamageRate => "伤害转化率",
            TrendMetric::GoldDiff15 => "15分钟对线经济差",
            TrendMetric::VisionScore => "视野得分",
        }
    }
}

/// 趋势输入条目（调用方从 rp-store/导出 JSON 组装；字段缺失用 None）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrendEntry {
    /// 对局 id。
    pub game_id: i64,
    /// 对局开始时间（Unix 毫秒）。
    pub game_creation: i64,
    /// 队列 id（420/440 才参与首页趋势）。
    pub queue_id: i64,
    /// 是否获胜。
    pub win: bool,
    /// 分路（chart lane 口径）。
    #[serde(default)]
    pub lane: TrendLane,
    /// RP 指数（每局 RP 模型 finalScore；没有为 None）。
    pub rp_index: Option<f64>,
    /// 击杀。
    pub kills: f64,
    /// 死亡。
    pub deaths: f64,
    /// 助攻。
    pub assists: f64,
    /// 经济。
    pub gold: Option<f64>,
    /// 视野得分。
    pub vision_score: Option<f64>,
    /// 伤害转化率（%）。
    pub damage_rate: Option<f64>,
    /// 15 分钟对线经济差。
    pub gold_diff15: Option<f64>,
}

/// 聚合选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrendOptions {
    /// 队列。
    pub queue: TrendQueue,
    /// 分路过滤（All=不过滤）。
    pub lane: TrendLane,
    /// 指标。
    pub metric: TrendMetric,
    /// 最多展示最近多少场（旧 MAX_DISPLAY_MATCHES=10）。
    pub display_limit: usize,
    /// 滚动胜率窗口（仅 WinRate 指标使用；0 按 1 处理）。
    pub win_rate_window: usize,
}

impl Default for TrendOptions {
    fn default() -> Self {
        Self {
            queue: TrendQueue::Solo,
            lane: TrendLane::All,
            metric: TrendMetric::RpIndex,
            display_limit: 10,
            win_rate_window: 10,
        }
    }
}

/// 一个趋势点。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendPoint {
    /// 对局 id。
    pub game_id: i64,
    /// 对局开始时间（Unix 毫秒）。
    pub game_creation: i64,
    /// 指标值。
    pub value: f64,
}

/// 趋势摘要（图表上方统计用）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendSummary {
    /// 展示窗口内的对局数。
    pub matches: usize,
    /// 胜场。
    pub wins: usize,
    /// 负场。
    pub losses: usize,
    /// 胜率（0~1；无对局为 None）。
    pub win_rate: Option<f64>,
    /// 平均 RP 指数（窗口内非空值）。
    pub avg_rp_index: Option<f64>,
    /// 指标均值（窗口内非空值）。
    pub avg_value: Option<f64>,
}

/// 聚合结果（时间正序，供 UI 直接画折线）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendSeries {
    /// 指标名。
    pub metric: String,
    /// 队列名。
    pub queue: String,
    /// 队列 id。
    pub queue_id: i64,
    /// 分路过滤。
    pub lane: String,
    /// 时间正序数据点。
    pub points: Vec<TrendPoint>,
    /// 摘要。
    pub summary: TrendSummary,
}

/// 按队列/分路/指标聚合时间序列（纯函数，无网络）。
pub fn aggregate_trend(entries: &[TrendEntry], options: &TrendOptions) -> TrendSeries {
    let queue_id = options.queue.queue_id();
    let display_limit = options.display_limit.max(1);
    let win_rate_window = options.win_rate_window.max(1);

    // 1) 队列过滤 + 时间正序（gameCreation 升序；稳定排序保留输入顺序）
    let mut filtered: Vec<&TrendEntry> = entries
        .iter()
        .filter(|entry| entry.queue_id == queue_id)
        .collect();
    filtered.sort_by_key(|entry| entry.game_creation);

    // 2) 分路过滤
    if options.lane != TrendLane::All {
        filtered.retain(|entry| entry.lane == options.lane);
    }

    // 3) 指标取值
    let points: Vec<TrendPoint> = match options.metric {
        TrendMetric::WinRate => {
            let rolling = rolling_win_rate(&filtered, win_rate_window);
            let start = rolling.len().saturating_sub(display_limit);
            rolling[start..]
                .iter()
                .map(|(entry, value)| TrendPoint {
                    game_id: entry.game_id,
                    game_creation: entry.game_creation,
                    value: *value,
                })
                .collect()
        }
        _ => {
            let start = filtered.len().saturating_sub(display_limit);
            filtered[start..]
                .iter()
                .filter_map(|entry| {
                    metric_value(entry, options.metric).map(|value| TrendPoint {
                        game_id: entry.game_id,
                        game_creation: entry.game_creation,
                        value,
                    })
                })
                .collect()
        }
    };

    // 4) 摘要按展示窗口内全部对局（含指标为空的场次）计算胜率
    let window_start = filtered.len().saturating_sub(display_limit);
    let window: &[&TrendEntry] = &filtered[window_start..];
    let wins = window.iter().filter(|entry| entry.win).count();
    let losses = window.len().saturating_sub(wins);
    let win_rate = if window.is_empty() {
        None
    } else {
        Some(wins as f64 / window.len() as f64)
    };
    let rp_values: Vec<f64> = window
        .iter()
        .filter_map(|entry| entry.rp_index.filter(|value| value.is_finite()))
        .collect();
    let avg_rp_index = mean(&rp_values);
    let point_values: Vec<f64> = points.iter().map(|point| point.value).collect();
    let avg_value = mean(&point_values);

    TrendSeries {
        metric: options.metric.as_str().to_string(),
        queue: format!("{:?}", options.queue).to_lowercase(),
        queue_id,
        lane: format!("{:?}", options.lane).to_lowercase(),
        points,
        summary: TrendSummary {
            matches: window.len(),
            wins,
            losses,
            win_rate,
            avg_rp_index,
            avg_value,
        },
    }
}

fn rolling_win_rate(entries: &[&TrendEntry], window: usize) -> Vec<(TrendEntry, f64)> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let start = index.saturating_add(1).saturating_sub(window);
            let slice = &entries[start..=index];
            let wins = slice.iter().filter(|candidate| candidate.win).count();
            let rate = wins as f64 / slice.len() as f64;
            ((*entry).clone(), rate)
        })
        .collect()
}

fn metric_value(entry: &TrendEntry, metric: TrendMetric) -> Option<f64> {
    let value = match metric {
        TrendMetric::RpIndex => entry.rp_index,
        TrendMetric::WinRate => Some(if entry.win { 1.0 } else { 0.0 }),
        TrendMetric::Kda => {
            let kda = (entry.kills + entry.assists) / entry.deaths.max(1.0);
            Some(kda)
        }
        TrendMetric::Kills => Some(entry.kills),
        TrendMetric::Deaths => Some(entry.deaths),
        TrendMetric::Assists => Some(entry.assists),
        TrendMetric::Gold => entry.gold,
        TrendMetric::DamageRate => entry.damage_rate,
        TrendMetric::GoldDiff15 => entry.gold_diff15,
        TrendMetric::VisionScore => entry.vision_score,
    };
    value.filter(|value| value.is_finite())
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    Some(values.iter().sum::<f64>() / values.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        game_id: i64,
        game_creation: i64,
        queue_id: i64,
        win: bool,
        lane: TrendLane,
        rp_index: Option<f64>,
    ) -> TrendEntry {
        TrendEntry {
            game_id,
            game_creation,
            queue_id,
            win,
            lane,
            rp_index,
            kills: 5.0,
            deaths: 2.0,
            assists: 7.0,
            gold: Some(12000.0),
            vision_score: Some(20.0),
            damage_rate: Some(150.0),
            gold_diff15: Some(300.0),
        }
    }

    #[test]
    fn filters_queue_and_orders_chronologically() {
        let entries = vec![
            entry(1, 100, 420, true, TrendLane::Jungle, Some(6.0)),
            entry(2, 300, 440, false, TrendLane::Top, Some(4.0)),
            entry(3, 200, 420, false, TrendLane::Jungle, None),
            entry(4, 400, 420, true, TrendLane::Bottom, Some(7.5)),
        ];
        let series = aggregate_trend(&entries, &TrendOptions::default());
        assert_eq!(series.queue_id, 420);
        // rpIndex 缺失的 game 3 被跳过；时间正序 game1 → game4
        let ids: Vec<i64> = series.points.iter().map(|point| point.game_id).collect();
        assert_eq!(ids, vec![1, 4]);
        let values: Vec<f64> = series.points.iter().map(|point| point.value).collect();
        assert_eq!(values, vec![6.0, 7.5]);
        assert_eq!(series.summary.matches, 3);
        assert_eq!(series.summary.wins, 2);
        assert_eq!(series.summary.losses, 1);
    }

    #[test]
    fn lane_filter_and_display_limit() {
        let mut entries = Vec::new();
        for index in 0..15 {
            entries.push(entry(
                index,
                index * 100,
                420,
                index % 2 == 0,
                TrendLane::Top,
                Some(index as f64),
            ));
        }
        entries.push(entry(100, 100, 420, true, TrendLane::Support, Some(9.9)));
        let options = TrendOptions {
            lane: TrendLane::Top,
            display_limit: 3,
            ..TrendOptions::default()
        };
        let series = aggregate_trend(&entries, &options);
        let ids: Vec<i64> = series.points.iter().map(|point| point.game_id).collect();
        assert_eq!(ids, vec![12, 13, 14]);
        assert_eq!(series.points.last().map(|point| point.value), Some(14.0));
    }

    #[test]
    fn win_rate_uses_rolling_window() {
        let entries = vec![
            entry(1, 100, 420, true, TrendLane::All, None),
            entry(2, 200, 420, false, TrendLane::All, None),
            entry(3, 300, 420, true, TrendLane::All, None),
            entry(4, 400, 420, true, TrendLane::All, None),
        ];
        let options = TrendOptions {
            metric: TrendMetric::WinRate,
            win_rate_window: 2,
            ..TrendOptions::default()
        };
        let series = aggregate_trend(&entries, &options);
        let values: Vec<f64> = series.points.iter().map(|point| point.value).collect();
        assert_eq!(values, vec![1.0, 0.5, 0.5, 1.0]);
        assert_eq!(series.summary.win_rate, Some(0.75));
    }

    #[test]
    fn metrics_match_old_chart_formulas() {
        let entries = vec![entry(1, 100, 420, true, TrendLane::Top, Some(6.0))];
        for metric in [
            TrendMetric::Kda,
            TrendMetric::Kills,
            TrendMetric::Deaths,
            TrendMetric::Assists,
            TrendMetric::Gold,
            TrendMetric::DamageRate,
            TrendMetric::GoldDiff15,
            TrendMetric::VisionScore,
        ] {
            let series = aggregate_trend(
                &entries,
                &TrendOptions {
                    metric,
                    ..TrendOptions::default()
                },
            );
            assert_eq!(series.points.len(), 1, "metric {:?}", metric);
        }
        let kda = aggregate_trend(
            &entries,
            &TrendOptions {
                metric: TrendMetric::Kda,
                ..TrendOptions::default()
            },
        );
        assert_eq!(kda.points[0].value, 6.0);
    }

    #[test]
    fn empty_input_yields_empty_series() {
        let series = aggregate_trend(&[], &TrendOptions::default());
        assert!(series.points.is_empty());
        assert_eq!(series.summary.matches, 0);
        assert_eq!(series.summary.win_rate, None);
        assert_eq!(series.summary.avg_rp_index, None);
    }

    #[test]
    fn queue_helpers() {
        assert_eq!(TrendQueue::Solo.queue_id(), 420);
        assert_eq!(TrendQueue::Flex.queue_id(), 440);
        assert_eq!(TrendQueue::from_queue_id(420), Some(TrendQueue::Solo));
        assert_eq!(TrendQueue::from_queue_id(2400), None);
        assert_eq!(TrendLane::parse(Some("MID")), TrendLane::Mid);
        assert_eq!(TrendLane::parse(Some("weird")), TrendLane::Unknown);
        assert_eq!(TrendQueue::Solo.label_zh(), "单双排");
    }
}
