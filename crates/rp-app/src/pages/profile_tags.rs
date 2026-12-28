//! Ranked profile tags shared by own history and Riot ID lookup.
use super::gaming::tags::{evaluate_user_tags, ScoutGame, TagChip};
use crate::{
    match_history_data::{
        OVERVIEW_LOOKBACK, RANKED_OVERVIEW_SAMPLE_LIMIT, REMAKE_DURATION_THRESHOLD_SECONDS,
    },
    theme::{self, Palette},
};
use egui::{RichText, Stroke, Ui};
use rp_store::{legacy_sqlite::MatchRecordRow, MatchDetail};
use std::collections::HashMap;

pub(super) fn tags<'a>(
    mut history: Vec<&MatchRecordRow>,
    puuid: &str,
    detail: impl Fn(i64) -> Option<&'a MatchDetail>,
) -> Summary {
    if puuid.is_empty() {
        return Summary::default();
    }
    history.retain(|r| r.account_puuid == puuid);
    history.sort_by_key(|r| std::cmp::Reverse(r.game_creation));
    history.truncate(OVERVIEW_LOOKBACK);
    if !history.is_empty()
        && history.iter().all(|r| {
            r.queue_id
                .is_some_and(|id| id > 0 && !matches!(id, 420 | 440))
        })
    {
        return Summary {
            chips: vec![TagChip {
                name: "娱乐玩家".into(),
                good: Some(true),
                desc: "最近 50 场记录中没有单双排或灵活组排。".into(),
            }],
            peers: vec![],
        };
    }
    let sample: Vec<_> = history
        .into_iter()
        .filter_map(|r| {
            if !matches!(r.queue_id, Some(420 | 440))
                || r.game_duration
                    .is_some_and(|n| n > 0 && n < REMAKE_DURATION_THRESHOLD_SECONDS)
            {
                return None;
            }
            Some(ScoutGame {
                game_id: r.match_id.parse().ok()?,
                queue_id: r.queue_id? as i32,
                champion_id: r.champion_id?.try_into().ok()?,
                win: r.win? != 0,
                kills: r.kills?,
                deaths: r.deaths?,
                assists: r.assists?,
                gold: r.gold_earned.unwrap_or(0),
                damage: r.total_damage_dealt_to_champions.unwrap_or(0),
            })
        })
        .take(RANKED_OVERVIEW_SAMPLE_LIMIT)
        .collect();
    if sample.is_empty() {
        return Summary::default();
    }
    let mut tags = evaluate_user_tags(&sample, None);
    let mut peers = HashMap::new();
    for game in &sample {
        let Some(d) = detail(game.game_id) else {
            continue;
        };
        let Some(me) = d
            .participants
            .iter()
            .find(|q| q.puuid.as_deref() == Some(puuid))
        else {
            continue;
        };
        if !matches!(me.team_id, 100 | 200) {
            continue;
        }
        for q in &d.participants {
            if !matches!(q.team_id, 100 | 200) {
                continue;
            }
            if let Some(id) = q
                .puuid
                .as_deref()
                .filter(|id| !id.is_empty() && *id != puuid)
            {
                let item = peers.entry(id).or_insert_with(|| Peer {
                    puuid: id.into(),
                    ..Default::default()
                });
                if item.name.is_empty() {
                    item.name = q
                        .game_name
                        .as_ref()
                        .or(q.full_name.as_ref())
                        .cloned()
                        .unwrap_or_default();
                }
                if item.icon == 0 {
                    item.icon = q.profile_icon_id.unwrap_or(0);
                }
                let same = me.team_id == q.team_id;
                item.record(same, q.win.unwrap_or(same == game.win));
            }
        }
    }
    let mut peers: Vec<_> = peers
        .into_values()
        .filter(|q| q.stats().is_some())
        .collect();
    peers.sort_by(|a, b| {
        (b.together + b.opposed)
            .cmp(&(a.together + a.opposed))
            .then_with(|| a.puuid.cmp(&b.puuid))
    });
    if peers.iter().any(|q| q.opposed == 0) {
        tags.push(TagChip {
            name: "开黑".into(),
            good: None,
            desc: "最近排位中有同一名队友出现至少 3 次，且没有成为对手。".into(),
        });
    }
    let count = |hero| sample.iter().filter(|g| g.champion_id == hero).count();
    if let Some(g) = sample.iter().find(|g| {
        g.champion_id > 0 && count(g.champion_id) >= 4 && count(g.champion_id) * 2 >= sample.len()
    }) {
        tags.push(TagChip {
            name: format!("{}绝活哥", crate::champions::display_name(g.champion_id)),
            good: Some(true),
            desc: format!(
                "最近 {} 场有效排位中使用了 {} 次。",
                sample.len(),
                count(g.champion_id)
            ),
        });
    }
    tags.sort_by_key(|t| match t.name.as_str() {
        n if n.ends_with("连胜") => 0,
        n if n.ends_with("连败") => 1,
        "高胜率" => 2,
        "低迷" => 3,
        "稳定C" => 4,
        "高伤" => 5,
        "娱乐" => 8,
        "开黑" => 9,
        n if n.ends_with("绝活哥") => 10,
        "小火龙" => 11,
        _ => 99,
    });
    Summary { chips: tags, peers }
}

pub(super) fn show(ui: &mut Ui, p: &Palette, tags: &[TagChip]) {
    if tags.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        for (i, t) in tags.iter().enumerate() {
            let color = match t.good {
                Some(true) => p.success,
                Some(false) => p.error,
                None => p.text_secondary,
            };
            let font = theme::bold(11.);
            let w = ui
                .painter()
                .layout_no_wrap(t.name.clone(), font.clone(), color)
                .size()
                .x
                + 18.;
            if w + if i + 1 < tags.len() { 36. } else { 0. } > ui.available_width() {
                ui.label(
                    RichText::new(format!("+{}", tags.len() - i))
                        .font(font)
                        .color(p.text_secondary),
                )
                .on_hover_text(
                    tags[i..]
                        .iter()
                        .map(|t| format!("{}  {}", t.name, t.desc))
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
                break;
            }
            egui::Frame::new()
                .stroke(Stroke::new(1., p.border_subtle))
                .corner_radius(255)
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(RichText::new(&t.name).font(font).color(color));
                })
                .response
                .on_hover_text(&t.desc);
        }
    });
}

pub(super) fn copy_name(
    ui: &mut Ui,
    p: &Palette,
    display: String,
    id: Option<String>,
    actions: &mut Vec<super::Action>,
) {
    let label = RichText::new(display).font(theme::bold(19.)).color(p.text);
    if let Some(id) = id.filter(|v| !crate::privacy::enabled() && !v.ends_with('#')) {
        if ui
            .add(egui::Label::new(label).sense(egui::Sense::click()))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("点击复制完整 Riot ID")
            .clicked()
        {
            ui.ctx().copy_text(id);
            actions.push(super::Action::ShowToast("已复制 Riot ID".into()));
        }
    } else {
        ui.label(label);
    }
}

#[derive(Default)]
pub(super) struct Summary {
    pub chips: Vec<TagChip>,
    peers: Vec<Peer>,
}

#[derive(Default)]
struct Peer {
    puuid: String,
    name: String,
    icon: u32,
    together: usize,
    shared_wins: usize,
    opposed: usize,
    enemy_wins: usize,
}
impl Peer {
    fn record(&mut self, teammate: bool, peer_win: bool) {
        if teammate {
            self.together += 1;
            self.shared_wins += peer_win as usize;
        } else {
            self.opposed += 1;
            self.enemy_wins += peer_win as usize;
        }
    }
    // Old UserTagService counts all meetings for eligibility. A mixed record
    // uses only games on opposite teams and the other player's win rate.
    fn stats(&self) -> Option<(bool, usize, usize)> {
        if self.together + self.opposed < 3 {
            None
        } else if self.opposed > 0 {
            Some((false, self.enemy_wins, self.opposed))
        } else {
            Some((true, self.shared_wins, self.together))
        }
    }
}
impl Summary {
    pub(super) fn relationships(
        &self,
        ui: &mut Ui,
        p: &Palette,
        cache: &mut crate::asset_cache::AssetCache,
    ) {
        for (ally, title, color) in [(true, "最佳队友", p.success), (false, "棘手对手", p.error)]
        {
            let mut shown = self
                .peers
                .iter()
                .filter_map(|q| {
                    let (same, wins, n) = q.stats()?;
                    (same == ally && !q.name.is_empty()).then_some((q, wins, n))
                })
                .take(3)
                .peekable();
            if shown.peek().is_none() {
                continue;
            }
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                ui.label(RichText::new(title).font(theme::bold(12.)).color(color));
                for (peer, wins, n) in shown {
                    let name = crate::privacy::mask_display(&peer.name, Some(&peer.puuid));
                    let short = name.split('#').next().unwrap_or(&name);
                    let tip = if ally {
                        format!("共同排位 {n} 场，获胜 {wins} 场")
                    } else {
                        format!("交手 {n} 场，对方获胜 {wins} 场")
                    };
                    let icon = super::summoner::profile_icon(ui, cache, peer.icon);
                    let label =
                        ui.painter()
                            .layout_no_wrap(short.to_owned(), theme::bold(12.), p.text);
                    let rate = ui.painter().layout_no_wrap(
                        format!("{}%", wins * 100 / n),
                        theme::bold(12.),
                        p.text_secondary,
                    );
                    let (r, resp) = ui.allocate_exact_size(
                        egui::vec2(40. + label.size().x + rate.size().x, 26.),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(r, 6, p.elevated);
                    let avatar = egui::Rect::from_center_size(
                        r.left_center() + egui::vec2(13., 0.),
                        egui::vec2(18., 18.),
                    );
                    if let Some(image) = icon {
                        egui::Image::new(&image)
                            .corner_radius(9)
                            .paint_at(ui, avatar);
                    } else {
                        ui.painter().circle_filled(avatar.center(), 9., p.border);
                        ui.painter().text(
                            avatar.center(),
                            egui::Align2::CENTER_CENTER,
                            short.chars().next().unwrap_or('·'),
                            theme::bold(10.),
                            p.text,
                        );
                    }
                    ui.painter().galley(
                        r.left_center() + egui::vec2(27., -label.size().y / 2.),
                        label,
                        p.text,
                    );
                    ui.painter().galley(
                        r.right_center() - egui::vec2(7. + rate.size().x, rate.size().y / 2.),
                        rate,
                        p.text_secondary,
                    );
                    resp.on_hover_text(tip);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_peer_stats_do_not_mix_teammate_and_enemy_wins() {
        let mut p = Peer::default();
        p.record(true, true);
        p.record(true, true);
        assert_eq!(p.stats(), None);
        p.record(true, false);
        assert_eq!(p.stats(), Some((true, 2, 3)));
        p.record(false, false);
        assert_eq!(p.stats(), Some((false, 0, 1)));
        p.record(false, true);
        assert_eq!(p.stats(), Some((false, 1, 2)));
    }
}
