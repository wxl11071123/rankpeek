//! 排位详情使用同场时间线：选中 RP/线图标签后按需取数、缓存复用并绘制。
//!
//! 数据来源两条：旧缓存详情内嵌 timeline（detail.ranked_source），或按需经
//! timeline_data 全局 runtime 取 SGP DETAILS（region+gameId 隔离、SQLite 缓存、失败重试）。
//! 完整计分板仍由原详情链路渲染，本模块只负责 RP 指数与线图。

use std::collections::HashSet;
use std::sync::Arc;

use egui::{pos2, vec2, Align2, Color32, Sense, Stroke, Ui};
use rp_business::legacy_frontend::{
    create_match_rp_index_model, lane::resolve_participant_lane, GameDetail, GameParticipant,
    GameStats, MatchRpIndexModel, MatchRpIndexOptions, MatchTimeline, ParticipantLane,
    ParticipantTimeline, TimelineFrame,
};
use rp_store::MatchDetail;
use serde::Deserialize;
use serde_json::Value;

use crate::theme::{self, Palette};
use crate::timeline_data::{self, TimelineFailure, TimelineStatus};

type Point = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChartMetric {
    Gold,
    Xp,
}

#[derive(Clone, Debug)]
struct ChartKey {
    game_id: Option<i64>,
    source: Arc<str>,
    self_id: Option<u64>,
}

#[derive(Clone, Debug)]
struct ChartEvent {
    timestamp_ms: f64,
    kind: &'static str,
    killer: Option<u64>,
    victim: Option<u64>,
    involved: Vec<u64>,
    team_id: Option<u64>,
}

#[derive(Clone, Debug)]
struct ChartModel {
    rp: MatchRpIndexModel,
    gold: [Vec<Point>; 6],
    xp: [Vec<Point>; 6],
    events: Vec<ChartEvent>,
    lanes: [Option<(u64, u64)>; 5],
    max_time: f64,
}

#[derive(Clone, Debug)]
pub(super) struct RankedCharts {
    key: ChartKey,
    model: Option<ChartModel>,
    selected_players: HashSet<u64>,
    gold_metric: usize,
    metric: ChartMetric,
}

impl PartialEq for ChartKey {
    fn eq(&self, other: &Self) -> bool {
        self.game_id == other.game_id
            && self.self_id == other.self_id
            && Arc::ptr_eq(&self.source, &other.source)
    }
}

impl RankedCharts {
    fn new(key: ChartKey, self_id: Option<u64>, model: Option<ChartModel>) -> Self {
        let mut selected_players: HashSet<u64> = self_id.into_iter().collect();
        if let (Some(id), Some(model)) = (self_id, model.as_ref()) {
            if let MatchRpIndexModel::Ready { players, .. } = &model.rp {
                if let Some(me) = players.iter().find(|q| q.participant_id == id) {
                    let mut opponents = players
                        .iter()
                        .filter(|q| q.team_id != me.team_id && q.lane == me.lane);
                    if let (Some(opponent), None) = (opponents.next(), opponents.next()) {
                        selected_players.insert(opponent.participant_id);
                    }
                }
            }
        }
        Self {
            key,
            model,
            selected_players,
            gold_metric: 0,
            metric: ChartMetric::Gold,
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    palette: &Palette,
    cached: &mut Option<RankedCharts>,
    detail: &MatchDetail,
    self_id: Option<u64>,
    show_rp: bool,
    cache: &mut crate::asset_cache::AssetCache,
) -> bool {
    let game_id = detail
        .game_id
        .or_else(|| detail.match_id.parse::<i64>().ok())
        .filter(|id| *id > 0);

    // 1) 旧缓存详情内嵌 timeline：直接绘制（保留旧兼容路径）。
    if let Some(source) = detail.ranked_source.as_ref() {
        let key = ChartKey {
            game_id,
            source: source.clone(),
            self_id,
        };
        if cached.as_ref().is_none_or(|state| state.key != key) {
            let model = ChartModel::from_source(source, self_id);
            *cached = Some(RankedCharts::new(key, self_id, model));
        }
        let state = cached.as_mut().expect("ranked chart state");
        return draw_ready(ui, palette, state, detail, show_rp, cache);
    }

    // 2) 按需取时间线：按 (region, gameId) 经全局 runtime 单飞/缓存/重试。
    let Some(game_id) = game_id else {
        return false;
    };
    let region = detail.region.clone().unwrap_or_default();
    let (status, payload) = {
        let mut runtime = timeline_data::global(ui.ctx());
        runtime.drain();
        let mut status = runtime.status(&region, game_id);
        if matches!(status, TimelineStatus::Idle) {
            let _ = runtime.ensure(&region, game_id, false);
            status = runtime.status(&region, game_id);
        }
        (status, runtime.shared_payload(&region, game_id))
    };

    match status {
        TimelineStatus::Idle | TimelineStatus::Loading => {
            ui.label(
                egui::RichText::new("正在加载时间线…")
                    .font(theme::font(12.0))
                    .color(palette.text_secondary),
            );
            true
        }
        TimelineStatus::Failed(failure) => {
            let clicked = draw_failure(ui, palette, &failure);
            if clicked {
                let _ = timeline_data::global(ui.ctx()).retry(&region, game_id);
            }
            true
        }
        TimelineStatus::Ready => {
            let Some(payload) = payload else {
                let clicked = draw_failure(
                    ui,
                    palette,
                    &TimelineFailure::other("时间线数据为空，请重试"),
                );
                if clicked {
                    let _ = timeline_data::global(ui.ctx()).retry(&region, game_id);
                }
                return true;
            };
            let key = ChartKey {
                game_id: Some(game_id),
                source: payload.clone(),
                self_id,
            };
            if cached.as_ref().is_none_or(|state| state.key != key) {
                let model = ChartModel::from_match_detail(detail, &payload, self_id);
                *cached = Some(RankedCharts::new(key, self_id, model));
            }
            let state = cached.as_mut().expect("ranked chart state");
            draw_ready(ui, palette, state, detail, show_rp, cache)
        }
        TimelineStatus::Stale(failure) => {
            let Some(payload) = payload else {
                let clicked = draw_failure(ui, palette, &failure);
                if clicked {
                    let _ = timeline_data::global(ui.ctx()).retry(&region, game_id);
                }
                return true;
            };
            let key = ChartKey {
                game_id: Some(game_id),
                source: payload.clone(),
                self_id,
            };
            if cached.as_ref().is_none_or(|state| state.key != key) {
                let model = ChartModel::from_match_detail(detail, &payload, self_id);
                *cached = Some(RankedCharts::new(key, self_id, model));
            }
            let retry = ui
                .horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "当前显示缓存时间线；刷新失败：{}",
                            failure.message
                        ))
                        .font(theme::font(11.5))
                        .color(palette.error),
                    );
                    ui.button("重试").clicked()
                })
                .inner;
            if retry {
                let _ = timeline_data::global(ui.ctx()).retry(&region, game_id);
            }
            let state = cached.as_mut().expect("ranked chart state");
            let handled = draw_ready(ui, palette, state, detail, show_rp, cache);
            if !handled {
                ui.label(
                    egui::RichText::new("时间线缓存无法解析，请重试")
                        .font(theme::font(12.0))
                        .color(palette.error),
                );
            }
            true
        }
    }
}

fn draw_failure(ui: &mut Ui, p: &Palette, failure: &TimelineFailure) -> bool {
    ui.vertical(|ui| {
        ui.label(
            egui::RichText::new(format!("时间线获取失败：{}", failure.message))
                .font(theme::font(12.0))
                .color(p.error),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{}（{}）",
                    failure.kind.label(),
                    failure.kind.as_str()
                ))
                .font(theme::font(11.0))
                .color(p.text_secondary),
            );
            ui.button("重试").clicked()
        })
        .inner
    })
    .inner
}

fn draw_ready(
    ui: &mut Ui,
    palette: &Palette,
    state: &mut RankedCharts,
    detail: &MatchDetail,
    show_rp: bool,
    cache: &mut crate::asset_cache::AssetCache,
) -> bool {
    let Some(model) = state.model.as_ref() else {
        return false;
    };
    if show_rp {
        match &model.rp {
            MatchRpIndexModel::Ready {
                players,
                max_minute,
            } => {
                super::rp_panel::ranked(
                    ui,
                    palette,
                    cache,
                    detail,
                    players,
                    *max_minute,
                    &mut state.selected_players,
                );
                return true;
            }
            MatchRpIndexModel::Unavailable { .. } => {
                ui.label(
                    egui::RichText::new("RP 数据不足")
                        .font(theme::bold(13.0))
                        .color(palette.text),
                );
                ui.label(
                    egui::RichText::new("仅支持 10 分钟以上、完整五路对位且有时间线的排位对局")
                        .font(theme::font(11.5))
                        .color(palette.text_secondary),
                );
                return true;
            }
        }
    }

    if model.gold.iter().all(Vec::is_empty) && model.xp.iter().all(Vec::is_empty) {
        ui.label(
            egui::RichText::new("暂无时间线经济/经验数据")
                .font(theme::font(12.0))
                .color(palette.text_secondary),
        );
        return true;
    }
    ui.horizontal_wrapped(|ui| {
        for (index, name) in ["全队", "上路", "打野", "中路", "下路", "辅助"]
            .into_iter()
            .enumerate()
        {
            if ui
                .selectable_label(state.gold_metric == index, name)
                .clicked()
            {
                state.gold_metric = index;
            }
        }
        ui.separator();
        for (label, metric) in [("经济差", ChartMetric::Gold), ("经验差", ChartMetric::Xp)] {
            if ui.selectable_label(state.metric == metric, label).clicked() {
                state.metric = metric;
            }
        }
    });
    let selected_series = match state.metric {
        ChartMetric::Gold => &model.gold[state.gold_metric],
        ChartMetric::Xp => &model.xp[state.gold_metric],
    };
    if selected_series.is_empty() {
        ui.label(match state.metric {
            ChartMetric::Gold => "暂无该分路的经济差数据",
            ChartMetric::Xp => "暂无该分路的经验差数据",
        });
        return true;
    }
    let max_time = model.max_time.max(1.0);
    let max_diff = selected_series
        .iter()
        .map(|point| point.1.abs())
        .fold(500.0, f64::max);
    let pair = state
        .gold_metric
        .checked_sub(1)
        .and_then(|lane| model.lanes[lane]);
    draw_plot(
        ui,
        palette,
        selected_series,
        max_time,
        (-max_diff, max_diff),
        |ui, rect| matchup_icons(ui, rect, cache, detail, pair),
    );
    event_tracks(ui, palette, detail, model, pair);
    let last_gold = model.gold[state.gold_metric].last().map(|point| point.1);
    let last_xp = model.xp[state.gold_metric].last().map(|point| point.1);
    ui.label(
        egui::RichText::new(format!(
            "末点：经济差 {} · 经验差 {}",
            format_diff(last_gold),
            format_diff(last_xp)
        ))
        .font(theme::font(11.5))
        .color(palette.text),
    );
    let counts = event_counts(&model.events);
    if counts.iter().all(|count| *count == 0) {
        ui.label(
            egui::RichText::new("本局无击杀/推塔/史诗野怪事件")
                .font(theme::font(11.0))
                .color(palette.text_secondary),
        );
    } else {
        ui.label(
            egui::RichText::new(format!(
                "事件：击杀 {} · 推塔 {} · 小龙 {} · 大龙 {} · 先锋 {} · 巢虫 {}",
                counts[0], counts[1], counts[2], counts[3], counts[4], counts[5]
            ))
            .font(theme::font(11.0))
            .color(palette.text_secondary),
        );
    }
    if let Some(lane) = state.gold_metric.checked_sub(1) {
        if let Some((blue, red)) = model.lanes[lane] {
            ui.label(
                egui::RichText::new(format!(
                    "分路对位（{}）：{} vs {}",
                    ["上路", "打野", "中路", "下路", "辅助"][lane],
                    participant_label(detail, blue),
                    participant_label(detail, red)
                ))
                .font(theme::font(11.0))
                .color(palette.text_secondary),
            );
        }
    }
    true
}

fn format_diff(value: Option<f64>) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{value:+.0}"),
        _ => "—".to_owned(),
    }
}

fn participant_label(detail: &MatchDetail, participant_id: u64) -> String {
    detail
        .participants
        .iter()
        .find(|p| u64::try_from(p.participant_id).ok() == Some(participant_id))
        .map(super::match_history::player_display_name)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("玩家 {participant_id}"))
}

fn clock_label(ms: f64) -> String {
    let seconds = (ms / 1000.).floor() as u64;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn event_tracks(
    ui: &mut Ui,
    p: &Palette,
    detail: &MatchDetail,
    model: &ChartModel,
    lane: Option<(u64, u64)>,
) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.), Sense::hover());
    let left = area.left() + 45.;
    let right = area.right() - 12.;
    let event_x = |ev: &ChartEvent| {
        left + (right - left) * (ev.timestamp_ms / model.max_time.max(1.)).clamp(0., 1.) as f32
    };
    let name = |id: u64| {
        detail
            .participants
            .iter()
            .find(|q| q.participant_id == id as i64)
            .and_then(|q| q.champion_id)
            .map(|id| crate::champions::display_name(id as u64))
            .unwrap_or_else(|| "小兵或防御塔".to_owned())
    };
    for (team, label, ink, y) in [
        (100, "蓝方", p.accent, area.top() + 13.),
        (200, "红方", p.error, area.top() + 39.),
    ] {
        let painter = ui.painter();
        painter.text(
            pos2(area.left() + 5., y),
            Align2::LEFT_CENTER,
            label,
            theme::bold(11.),
            ink,
        );
        painter.hline(left..=right, y, Stroke::new(1., p.border));
        let mut clusters: Vec<Vec<&ChartEvent>> = vec![];
        for event in model.events.iter().filter(|ev| ev.team_id == Some(team)) {
            if let Some(last) = clusters
                .last_mut()
                .filter(|g| event_x(event) - event_x(g[0]) < 15.)
            {
                last.push(event);
            } else {
                clusters.push(vec![event]);
            }
        }
        for (index, cluster) in clusters.iter().enumerate() {
            let point = pos2(event_x(cluster[0]), y);
            let hit = ui.interact(
                egui::Rect::from_center_size(point, vec2(15., 19.)),
                ui.scope_id().with(("axis", team, index)),
                Sense::hover(),
            );
            let related = lane.is_none_or(|(a, b)| {
                cluster
                    .iter()
                    .any(|ev| ev.involved.contains(&a) || ev.involved.contains(&b))
            });
            let c = if related || hit.hovered() {
                ink
            } else {
                theme::blend(p.card, ink, 78)
            };
            let symbol = if cluster.len() > 1 {
                cluster.len().to_string()
            } else {
                match cluster[0].kind {
                    "kill" => "击",
                    "turret" => "塔",
                    "dragon" => "龙",
                    "baron" => "大",
                    "herald" => "先",
                    _ => "虫",
                }
                .to_owned()
            };
            painter.circle(point, 7., theme::blend(p.card, c, 32), Stroke::new(1., c));
            painter.text(point, Align2::CENTER_CENTER, symbol, theme::bold(10.), c);
            if hit.hovered() {
                painter.vline(point.x, area.y_range(), Stroke::new(1., ink));
                hit.on_hover_ui_at_pointer(|ui| {
                    for ev in cluster {
                        let killer = name(ev.killer.unwrap_or(0));
                        let action = match ev.kind {
                            "kill" => format!("击杀 {}", name(ev.victim.unwrap_or(0))),
                            "turret" => "摧毁防御塔".into(),
                            "dragon" => "击杀小龙".into(),
                            "baron" => "击杀纳什男爵".into(),
                            "herald" => "击杀峡谷先锋".into(),
                            _ => "击杀虚空巢虫".into(),
                        };
                        ui.colored_label(
                            ink,
                            format!("{}   {killer}   {action}", clock_label(ev.timestamp_ms)),
                        );
                        let assists = ev
                            .involved
                            .iter()
                            .copied()
                            .filter(|id| Some(*id) != ev.killer && Some(*id) != ev.victim)
                            .map(name)
                            .collect::<Vec<_>>();
                        if !assists.is_empty() {
                            ui.label(format!("助攻  {}", assists.join("、")));
                        }
                    }
                });
            }
        }
    }
}

fn matchup_icons(
    ui: &Ui,
    rect: egui::Rect,
    cache: &mut crate::asset_cache::AssetCache,
    detail: &MatchDetail,
    lane: Option<(u64, u64)>,
) {
    for (team, dy) in [(100, -28.), (200, 28.)] {
        let heroes: Vec<_> = detail
            .participants
            .iter()
            .filter(|q| {
                q.team_id == team
                    && lane.is_none_or(|(a, b)| {
                        q.participant_id == if team == 100 { a as i64 } else { b as i64 }
                    })
            })
            .filter_map(|q| q.champion_id)
            .take(5)
            .collect();
        let size = if lane.is_some() { 42. } else { 34. };
        for (i, id) in heroes.iter().enumerate() {
            let dx = (i as f32 - (heroes.len() as f32 - 1.) / 2.) * (size + 6.);
            if let Some(tex) = cache.get_by_id(ui.ctx(), crate::asset_local::Kind::Champion, *id) {
                let r =
                    egui::Rect::from_center_size(rect.center() + vec2(dx, dy), vec2(size, size));
                egui::Image::new(&tex)
                    .corner_radius(6)
                    .tint(Color32::from_white_alpha(67))
                    .paint_at(ui, r);
            }
        }
    }
}

fn fill_segment(painter: &egui::Painter, a: egui::Pos2, b: egui::Pos2, zero: f32, c: Color32) {
    let vertices = vec![pos2(a.x, zero), a, b, pos2(b.x, zero)];
    painter.add(egui::Shape::convex_polygon(
        vertices,
        theme::tint(c, 28),
        Stroke::NONE,
    ));
    painter.line_segment([a, b], Stroke::new(2., c));
}

fn event_counts(events: &[ChartEvent]) -> [usize; 6] {
    let mut counts = [0usize; 6];
    for event in events {
        let index = match event.kind {
            "kill" => 0,
            "turret" => 1,
            "dragon" => 2,
            "baron" => 3,
            "herald" => 4,
            "voidgrub" => 5,
            _ => continue,
        };
        counts[index] += 1;
    }
    counts
}

/// Use the same final score as the ranked detail tab, never the first participant by default.
pub(super) fn home_rp_score(
    detail: &MatchDetail,
    puuid: &str,
    external: Option<&str>,
) -> Option<f64> {
    let id = detail
        .participants
        .iter()
        .find(|p| p.puuid.as_deref() == Some(puuid))?
        .participant_id;
    let id = u64::try_from(id).ok().filter(|id| *id > 0)?;
    let model = if let Some(raw) = &detail.ranked_source {
        ChartModel::from_source(raw, Some(id))?
    } else {
        ChartModel::from_match_detail(detail, external?, Some(id))?
    };
    let MatchRpIndexModel::Ready { players, .. } = model.rp else {
        return None;
    };
    let score = players.iter().find(|p| p.participant_id == id)?.final_score;
    score.is_finite().then_some((score * 10.0).round() / 10.0)
}

impl ChartModel {
    fn from_source(raw: &str, self_id: Option<u64>) -> Option<Self> {
        let root: Value = serde_json::from_str(raw).ok()?;
        let detail = GameDetail::deserialize(&root).ok()?;
        let timeline = MatchTimeline::deserialize(
            root.get("timeline")
                .filter(|x| x.is_object())
                .unwrap_or(&root),
        )
        .ok()?;
        Some(Self::from_parts(&detail, &timeline, self_id))
    }

    fn from_match_detail(
        detail: &MatchDetail,
        payload: &str,
        self_id: Option<u64>,
    ) -> Option<Self> {
        let root: Value = serde_json::from_str(payload).ok()?;
        let timeline = MatchTimeline::deserialize(&root).ok()?;
        let game_detail = game_detail_from_match_detail(detail);
        Some(Self::from_parts(&game_detail, &timeline, self_id))
    }

    fn from_parts(detail: &GameDetail, timeline: &MatchTimeline, self_id: Option<u64>) -> Self {
        let rp = create_match_rp_index_model(
            Some(timeline),
            Some(detail),
            MatchRpIndexOptions {
                trend_label_participant_id: self_id,
            },
        );
        let mut frames: Vec<(f64, &TimelineFrame)> = timeline
            .frames
            .iter()
            .filter_map(|frame| {
                Some((
                    frame
                        .timestamp
                        .filter(|time| time.is_finite() && *time >= 0.0)?,
                    frame,
                ))
            })
            .collect();
        frames.sort_by(|left, right| left.0.total_cmp(&right.0));
        let max_time = frames.last().map_or(0.0, |(time, _)| *time);
        let gold = std::array::from_fn(|index| {
            player_diff_series(detail, &frames, lane_for_metric(index), "totalGold")
        });
        let xp = std::array::from_fn(|index| {
            player_diff_series(detail, &frames, lane_for_metric(index), "xp")
        });
        let lanes = std::array::from_fn(|index| {
            let lane = ParticipantLane::ORDER.get(index)?;
            let blue = detail
                .participants
                .iter()
                .find(|p| p.team_id == 100 && resolve_participant_lane(p) == Some(*lane))?
                .participant_id;
            let red = detail
                .participants
                .iter()
                .find(|p| p.team_id == 200 && resolve_participant_lane(p) == Some(*lane))?
                .participant_id;
            Some((blue, red))
        });
        let events = collect_events(timeline, detail, max_time);
        Self {
            rp,
            gold,
            xp,
            events,
            lanes,
            max_time,
        }
    }
}

fn lane_for_metric(index: usize) -> Option<ParticipantLane> {
    index
        .checked_sub(1)
        .and_then(|lane_index| ParticipantLane::ORDER.get(lane_index).copied())
}

fn player_diff_series(
    detail: &GameDetail,
    frames: &[(f64, &TimelineFrame)],
    lane: Option<ParticipantLane>,
    stat: &str,
) -> Vec<Point> {
    let team_players = |team: u64| {
        let mut participants: Vec<&GameParticipant> = detail
            .participants
            .iter()
            .filter(|participant| {
                participant.team_id == team
                    && lane.is_none_or(|lane| resolve_participant_lane(participant) == Some(lane))
            })
            .collect();
        if lane.is_some() {
            participants.truncate(1);
        }
        participants
    };
    let blue = team_players(100);
    let red = team_players(200);
    frames
        .iter()
        .filter_map(|(time, frame)| {
            Some((
                *time,
                team_stat(frame, &blue, stat)? - team_stat(frame, &red, stat)?,
            ))
        })
        .collect()
}

fn team_stat(frame: &TimelineFrame, team: &[&GameParticipant], stat: &str) -> Option<f64> {
    team.iter()
        .filter_map(|player| {
            let id = player.participant_id;
            let participant_frame =
                frame.participant_frames.get(&id.to_string()).or_else(|| {
                    frame
                        .participant_frames
                        .values()
                        .find(|entry| entry.participant_id == Some(id))
                })?;
            let value = match stat {
                "totalGold" => participant_frame.total_gold,
                "xp" => participant_frame.xp,
                _ => None,
            };
            value.filter(|amount| amount.is_finite())
        })
        .reduce(|sum, amount| sum + amount)
}

fn collect_events(timeline: &MatchTimeline, detail: &GameDetail, max_time: f64) -> Vec<ChartEvent> {
    let frame_events: Vec<_> = timeline
        .frames
        .iter()
        .flat_map(|f| f.events.iter())
        .collect();
    let events: Vec<_> = if timeline.events.is_empty() {
        frame_events
    } else {
        timeline.events.iter().collect()
    };
    let mut result = Vec::new();
    for event in events {
        let Some(timestamp) = event
            .timestamp
            .filter(|time| time.is_finite() && *time >= 0.0 && *time <= max_time + 1.0)
        else {
            continue;
        };
        let event_type = event
            .event_type
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let kind = match event_type.as_str() {
            "CHAMPION_KILL" => Some("kill"),
            "BUILDING_KILL" => {
                let raw = raw_event(event);
                let text = format!(
                    "{} {}",
                    event.raw_event_json.as_deref().unwrap_or(""),
                    raw.get("buildingType")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                )
                .to_ascii_uppercase();
                if text.contains("TOWER") || text.contains("TURRET") {
                    Some("turret")
                } else {
                    None
                }
            }
            "ELITE_MONSTER_KILL" => {
                let monster = event
                    .monster_type
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if monster.contains("BARON") {
                    Some("baron")
                } else if monster.contains("RIFTHERALD") || monster.contains("HERALD") {
                    Some("herald")
                } else if monster.contains("HORDE") || monster.contains("VOIDGRUB") {
                    Some("voidgrub")
                } else if monster.contains("DRAGON") {
                    Some("dragon")
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(kind) = kind else {
            continue;
        };
        let team_id = event
            .killer_id
            .and_then(|killer| {
                detail
                    .participants
                    .iter()
                    .find(|p| p.participant_id == killer)
                    .map(|p| p.team_id)
            })
            .or_else(|| {
                event
                    .victim_id
                    .and_then(|id| detail.participants.iter().find(|q| q.participant_id == id))
                    .map(|q| if q.team_id == 100 { 200 } else { 100 })
            })
            .or_else(|| {
                event.team_id.map(|team| {
                    if kind == "turret" {
                        if team == 100 {
                            200
                        } else {
                            100
                        }
                    } else {
                        team
                    }
                })
            });
        result.push(ChartEvent {
            killer: event.killer_id,
            victim: event.victim_id,
            involved: event
                .killer_id
                .into_iter()
                .chain(event.victim_id)
                .chain(event.assisting_participant_ids.iter().copied())
                .collect(),
            timestamp_ms: timestamp,
            kind,
            team_id,
        });
    }
    result.sort_by(|a, b| a.timestamp_ms.total_cmp(&b.timestamp_ms));
    result
}

fn raw_event(event: &rp_business::legacy_frontend::TimelineEvent) -> Value {
    event
        .raw_event_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or(Value::Null)
}

fn game_detail_from_match_detail(detail: &MatchDetail) -> GameDetail {
    let participants = detail
        .participants
        .iter()
        .map(|participant| {
            let total_cs = participant.cs_total.map(|value| value as f64);
            let cs_minions = participant
                .cs_minions
                .map(|value| value as f64)
                .or_else(|| {
                    total_cs.map(|total| {
                        total - participant.cs_neutral.map_or(0.0, |value| value as f64)
                    })
                });
            GameParticipant {
                participant_id: u64::try_from(participant.participant_id).unwrap_or(0),
                team_id: u64::try_from(participant.team_id).unwrap_or(0),
                champion_id: participant.champion_id,
                team_position: None,
                individual_position: participant.position.clone(),
                selected_position: None,
                stats: GameStats {
                    win: participant.win,
                    kills: participant.kills.map(|value| value as f64),
                    deaths: participant.deaths.map(|value| value as f64),
                    assists: participant.assists.map(|value| value as f64),
                    total_minions_killed: cs_minions,
                    neutral_minions_killed: participant.cs_neutral.map(|value| value as f64),
                    gold_earned: participant.gold_earned.map(|value| value as f64),
                    total_damage_dealt_to_champions: participant
                        .damage_to_champions
                        .map(|value| value as f64),
                    total_damage_taken: participant.damage_taken.map(|value| value as f64),
                    vision_score: participant.vision_score.map(|value| value as f64),
                },
                timeline: ParticipantTimeline {
                    lane: participant.lane.clone(),
                    role: participant.role.clone(),
                    team_position: None,
                    raw_lane: participant.lane.clone(),
                    raw_role: participant.role.clone(),
                },
            }
        })
        .collect();
    GameDetail {
        game_id: detail
            .game_id
            .or_else(|| detail.match_id.parse::<i64>().ok())
            .unwrap_or(0),
        queue_id: detail.queue_id.unwrap_or(0),
        game_duration: detail.duration_secs.unwrap_or(0),
        game_creation: detail.game_creation_ms.unwrap_or(0),
        participants,
    }
}

fn draw_plot(
    ui: &mut Ui,
    p: &Palette,
    points: &[Point],
    max_time: f64,
    range: (f64, f64),
    watermark: impl FnOnce(&Ui, egui::Rect),
) {
    let max_time = max_time.max(1.0);
    let (outer, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 232.0), Sense::hover());
    let rect = egui::Rect::from_min_max(outer.min + vec2(45.0, 9.0), outer.max - vec2(12.0, 23.0));
    watermark(ui, rect);
    let painter = ui.painter_at(outer);
    let to_pos = |(time, amount): Point| {
        pos2(
            rect.left() + rect.width() * (time / max_time).clamp(0.0, 1.0) as f32,
            rect.bottom()
                - rect.height() * ((amount - range.0) / (range.1 - range.0)).clamp(0.0, 1.0) as f32,
        )
    };
    for tick in 0..=4 {
        let amount = range.0 + (range.1 - range.0) * f64::from(tick) / 4.0;
        let y = to_pos((0.0, amount)).y;
        painter.hline(rect.x_range(), y, Stroke::new(1.0, p.border));
        painter.text(
            pos2(rect.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{amount:.0}"),
            theme::font(10.0),
            p.text_secondary,
        );
    }
    for tick in 0..=4 {
        let time = max_time * f64::from(tick) / 4.0;
        let x = to_pos((time, range.0)).x;
        painter.text(
            pos2(x, rect.bottom() + 4.0),
            Align2::CENTER_TOP,
            clock_label(time),
            theme::font(10.0),
            p.text_secondary,
        );
    }
    let zero_y = to_pos((0., 0.)).y;
    let ink = |v: f64| if v < 0. { p.error } else { p.accent };
    for segment in points.windows(2) {
        let [start, end] = [segment[0], segment[1]];
        if (start.1 < 0.) != (end.1 < 0.) {
            let zero = to_pos((
                start.0 + (end.0 - start.0) * -start.1 / (end.1 - start.1),
                0.,
            ));
            fill_segment(&painter, to_pos(start), zero, zero_y, ink(start.1));
            fill_segment(&painter, zero, to_pos(end), zero_y, ink(end.1));
        } else {
            fill_segment(&painter, to_pos(start), to_pos(end), zero_y, ink(end.1));
        }
    }
    if let Some(ptr) = response.hover_pos().filter(|pos| rect.contains(*pos)) {
        if let Some(&point) = points.iter().min_by(|a, b| {
            (to_pos(**a).x - ptr.x)
                .abs()
                .total_cmp(&(to_pos(**b).x - ptr.x).abs())
        }) {
            let at = to_pos(point);
            painter.vline(at.x, rect.y_range(), Stroke::new(1., p.text_secondary));
            painter.circle_filled(at, 3.5, ink(point.1));
            let side = if point.1 < 0. {
                "红方领先"
            } else if point.1 > 0. {
                "蓝方领先"
            } else {
                "持平"
            };
            response.on_hover_text_at_pointer(format!(
                "{}  {side}  {:.0}",
                clock_label(point.0),
                point.1.abs()
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cached_ranked_chart_keeps_team_and_lane_gold_in_timeline_order() {
        let source = r#"{
            "gameId":9, "queueId":420, "gameDuration":1000,
            "participants":[
                {"participantId":2,"teamId":100,"individualPosition":"TOP"},
                {"participantId":4,"teamId":100,"individualPosition":"BOTTOM"},
                {"participantId":8,"teamId":200,"teamPosition":"TOP"}
            ], "timeline":{"frames":[
                {"timestamp":120000,"participantFrames":{"blue":{"participantId":2,"totalGold":1200},"8":{"totalGold":1400},"4":{"totalGold":500}}},
                {"timestamp":60000,"participantFrames":{"2":{"totalGold":900},"8":{"totalGold":700},"4":{"totalGold":400}}},
                {"timestamp":0,"participantFrames":{"2":{"totalGold":500}}}
            ]}
        }"#;
        let model = ChartModel::from_source(source, Some(2)).unwrap();
        assert_eq!(model.gold[0], [(60_000.0, 600.0), (120_000.0, 300.0)]);
        assert_eq!(model.gold[1], [(60_000.0, 200.0), (120_000.0, -200.0)]);
        assert!(model.gold[4].is_empty());
        assert!(matches!(model.rp, MatchRpIndexModel::Unavailable { .. }));
    }

    #[test]
    fn external_timeline_maps_endpoint_gold_xp_lanes_events_and_rp() {
        let positions = ["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY"];
        let mut participants = Vec::new();
        for id in 1..=10u64 {
            let team = if id <= 5 { 100 } else { 200 };
            let pos = positions[((id - 1) % 5) as usize];
            participants.push(json!({
                "participant_id": id as i64,
                "puuid":format!("fixture-{id}"),
                "team_id": team,
                "champion_id": 100 + id as i64,
                "position": pos,
                "win": team == 100,
                "kills": 1, "deaths": 1, "assists": 2,
                "gold_earned": 10000,
                "cs_total": 100, "cs_minions": 90, "cs_neutral": 10,
                "damage_to_champions": 15000,
                "damage_taken": 12000,
                "vision_score": 20
            }));
        }
        let detail: MatchDetail = serde_json::from_value(json!({
            "match_id": "9001", "game_id": 9001, "region": "HN1", "queue_id": 420,
            "duration_secs": 1200, "game_creation_ms": 1, "winning_team": 100,
            "source": "match_details", "participants": participants, "teams": []
        }))
        .unwrap();
        let payload = json!({
            "gameId": 9001,
            "sgpServerId": "HN1",
            "frames": [
                {"timestamp": 0, "participantFrames": {
                    "1": {"participantId":1,"totalGold":500,"xp":0},
                    "6": {"participantId":6,"totalGold":500,"xp":0}
                }, "events": []},
                {"timestamp": 600000, "participantFrames": {
                    "1": {"participantId":1,"totalGold":8000,"xp":8000},
                    "2": {"participantId":2,"totalGold":6500,"xp":6000},
                    "3": {"participantId":3,"totalGold":6000,"xp":5500},
                    "4": {"participantId":4,"totalGold":7000,"xp":6500},
                    "5": {"participantId":5,"totalGold":4000,"xp":3500},
                    "6": {"participantId":6,"totalGold":7500,"xp":7800},
                    "7": {"participantId":7,"totalGold":6000,"xp":6200},
                    "8": {"participantId":8,"totalGold":6500,"xp":6000},
                    "9": {"participantId":9,"totalGold":7200,"xp":7000},
                    "10": {"participantId":10,"totalGold":3500,"xp":3200}
                }, "events": []}
            ],
            "events": [
                {"eventType":"CHAMPION_KILL","timestamp":300000,"killerId":1,"victimId":6},
                {"eventType":"BUILDING_KILL","timestamp":400000,"killerId":2,"teamId":100,"buildingType":"TOWER_BUILDING","towerType":"OUTER_TURRET","rawEventJson":r#"{"buildingType":"TOWER_BUILDING","towerType":"OUTER_TURRET"}"#},
                {"eventType":"ELITE_MONSTER_KILL","timestamp":500000,"killerId":3,"monsterType":"DRAGON"},
                {"eventType":"ELITE_MONSTER_KILL","timestamp":550000,"killerId":3,"monsterType":"BARON_NASHOR"},
                {"eventType":"ELITE_MONSTER_KILL","timestamp":560000,"killerId":4,"monsterType":"RIFTHERALD"},
                {"eventType":"ELITE_MONSTER_KILL","timestamp":570000,"killerId":5,"monsterType":"HORDE"}
            ]
        })
        .to_string();
        let model = ChartModel::from_match_detail(&detail, &payload, Some(1)).unwrap();
        // 末点：蓝队总金币 31500 - 红队 30700 = 800；总经验 29500 - 28200 = 1300。
        let final_frame = json!({"1":8000,"2":6500,"3":6000,"4":7000,"5":4000,"6":7500,"7":6000,"8":6500,"9":7200,"10":3500});
        let sum = |ids: &[&str]| {
            ids.iter()
                .map(|id| final_frame[*id].as_f64().unwrap())
                .sum::<f64>()
        };
        let expected_gold = sum(&["1", "2", "3", "4", "5"]) - sum(&["6", "7", "8", "9", "10"]);
        let gold = model.gold[0].last().unwrap().1;
        assert_eq!(gold, expected_gold);
        assert_eq!(model.lanes[0], Some((1, 6)));
        if matches!(model.rp, MatchRpIndexModel::Ready { .. }) {
            let chart = RankedCharts::new(
                ChartKey {
                    game_id: Some(1),
                    source: "fixture".into(),
                    self_id: Some(1),
                },
                Some(1),
                Some(model.clone()),
            );
            assert_eq!(chart.selected_players, HashSet::from([1, 6]));
        }
        // 上路：蓝方 1 号 8000 - 红方 6 号 7500 = 500。
        let top_gold = model.gold[1].last().unwrap().1;
        assert_eq!(top_gold, 500.0);
        // 经验：蓝 1 号 8000 - 红 6 号 7800 = 200。
        let top_xp = model.xp[1].last().unwrap().1;
        assert_eq!(top_xp, 200.0);
        let counts = event_counts(&model.events);
        assert_eq!(counts, [1, 1, 1, 1, 1, 1]);
        let MatchRpIndexModel::Ready { players, .. } = &model.rp else {
            panic!("no RP score")
        };
        let score = players
            .iter()
            .find(|p| p.participant_id == 6)
            .unwrap()
            .final_score;
        assert_eq!(
            home_rp_score(&detail, "fixture-6", Some(&payload)),
            Some((score * 10.).round() / 10.)
        );
        assert_eq!(
            home_rp_score(&detail, "another-account", Some(&payload)),
            None
        );
        assert_eq!(home_rp_score(&detail, "fixture-6", None), None);
    }
}
