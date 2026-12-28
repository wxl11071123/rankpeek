//! 海斗榜单页：本地自采数据包的真实榜单（强化榜 / 英雄榜）。
//!
//! 数据由 [`crate::arena`] 在后台线程从本地 `<dataRoot>/hextech/aramgg/` 读取并查询，
//! 本页只做展示、搜索、排序与分页，不联网、不访问 LCU。

use eframe::egui::{self, RichText};
use rp_business::hextech::parse_fraction;

use super::{Action, PageCtx};
use crate::arena::{
    augment_rows, champion_rows, format_percent, format_rank_change, format_rate, rarity_color,
    rarity_label, short_iso, stale_reason, ArenaData, ArenaLoad, ArenaTab, ArenaUiState,
    AugmentSort, ChampionSort,
};
use crate::i18n::{tr, Lang};
use crate::theme::{self, Palette};

/// 榜单页每次展示的最大行数步长。
const PAGE_STEP: usize = 100;

pub fn render(ctx: &mut PageCtx<'_>) -> Vec<Action> {
    let lang = ctx.lang;
    let palette = ctx.palette;
    let mut actions = Vec::new();
    let ui = &mut *ctx.ui;
    let ArenaUiState {
        summary: _,
        full: load,
        tab,
        augment_sort,
        champion_sort,
        augment_search,
        champion_search,
        limit,
        selected_champion,
    } = &mut *ctx.arena;

    match load {
        ArenaLoad::Loading => loading_card(ui, lang, &palette),
        ArenaLoad::Failed(error) => failed_card(ui, lang, &palette, error, &mut actions),
        ArenaLoad::Ready(data) => {
            header(ui, lang, &palette, data, &mut actions);
            ui.add_space(12.0);
            if !data.is_available() {
                empty_card(ui, lang, &palette, data, &mut actions);
                return actions;
            }
            tabs(ui, lang, &palette, tab);
            ui.add_space(8.0);
            match tab {
                ArenaTab::Augments => augment_board(
                    ui,
                    lang,
                    &palette,
                    data,
                    augment_sort,
                    augment_search,
                    limit,
                ),
                ArenaTab::Champions => champion_board(
                    ui,
                    lang,
                    &palette,
                    data,
                    champion_sort,
                    champion_search,
                    limit,
                    selected_champion,
                ),
            }
        }
    }
    actions
}

fn loading_card(ui: &mut egui::Ui, lang: Lang, palette: &Palette) {
    theme::card(ui, palette, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "正在读取本地海斗数据包…",
                "Loading the local arena data bundle…",
            ))
            .size(15.0)
            .strong()
            .color(palette.text),
        );
        ui.label(
            RichText::new(tr(
                lang,
                "首次进入会解析 definitions/global-stats/champions 与英雄矩阵，通常在一秒内完成。",
                "The first visit parses definitions, global stats, champions and champion matrices; usually under a second.",
            ))
            .size(12.5)
            .color(palette.text_secondary),
        );
    });
}

fn failed_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    error: &str,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        ui.label(
            RichText::new(tr(lang, "海斗数据加载失败", "Arena data failed to load"))
                .size(15.0)
                .strong()
                .color(palette.error),
        );
        ui.label(
            RichText::new(error)
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.add_space(8.0);
        if ui.button(tr(lang, "重新加载", "Reload")).clicked() {
            actions.push(Action::ReloadArena);
        }
    });
}

fn header(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ArenaData,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "海斗自采数据（本地离线）",
                    "Arena self-collected data (local, offline)",
                ))
                .size(16.0)
                .strong()
                .color(palette.text),
            );
            badge(
                ui,
                &format!(
                    "v{}",
                    if data.version.is_empty() {
                        "?"
                    } else {
                        &data.version
                    }
                ),
                palette.accent,
            );
            badge(ui, tr(lang, "离线", "Offline"), palette.disconnected);
            if data.stale {
                badge(ui, tr(lang, "可能过期", "Possibly stale"), palette.warning);
            }
            if !data.is_available() {
                badge(ui, tr(lang, "无数据", "No data"), palette.error);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(tr(lang, "重新加载", "Reload"))
                    .on_hover_text(tr(
                        lang,
                        "重新读取本地数据包（不联网）",
                        "Re-read the local bundle (no network)",
                    ))
                    .clicked()
                {
                    actions.push(Action::ReloadArena);
                }
            });
        });

        let champion_count = data
            .query
            .bundle()
            .map(|bundle| bundle.champion_stats.len())
            .unwrap_or(0);
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "{} {} · {} {} · {} {} · {} {}",
                tr(lang, "定义", "Definitions"),
                data.counts.definitions,
                tr(lang, "全局榜", "Global rows"),
                data.counts.global_stats,
                tr(lang, "英雄榜", "Champions"),
                champion_count,
                tr(lang, "矩阵", "Matrices"),
                data.counts.matrices,
            ))
            .size(12.5)
            .color(palette.text_secondary),
        );

        let mut meta = Vec::new();
        if let Some(date) = data.stats_date.as_ref() {
            meta.push(format!("{} {date}", tr(lang, "数据日期", "Data date")));
        }
        if let Some(updated) = data.state.updated_at.as_ref() {
            meta.push(format!(
                "{} {}",
                tr(lang, "更新于", "Updated"),
                short_iso(updated)
            ));
        }
        if let Some(checked) = data.state.checked_at.as_ref() {
            meta.push(format!(
                "{} {}",
                tr(lang, "上次检查", "Last checked"),
                short_iso(checked)
            ));
        }
        let elapsed = rp_core::now_unix_ms().saturating_sub(data.loaded_at_unix_ms);
        meta.push(format!(
            "{} {}",
            tr(lang, "载入于", "Loaded"),
            crate::i18n::relative_time(lang, elapsed)
        ));
        meta.push(format!(
            "{} {}",
            tr(lang, "数据根", "Data root"),
            data.data_root.display()
        ));
        ui.label(
            RichText::new(meta.join(" · "))
                .size(11.5)
                .color(palette.text_tertiary),
        );

        if let Some(reason) = stale_reason(lang, data) {
            ui.label(
                RichText::new(format!("! {reason}"))
                    .size(11.5)
                    .color(palette.warning),
            );
        }
        for warning in data.warnings.iter().take(2) {
            ui.label(
                RichText::new(format!("! {warning}"))
                    .size(11.0)
                    .color(palette.text_tertiary),
            );
        }
    });
}

fn empty_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ArenaData,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "未找到本地海斗数据包",
                "No local arena data bundle found",
            ))
            .size(15.0)
            .strong()
            .color(palette.warning),
        );
        ui.label(
            RichText::new(format!(
                "{} {}",
                tr(lang, "数据根", "Data root"),
                data.data_root.display()
            ))
            .size(12.5)
            .color(palette.text_secondary),
        );
        ui.label(
            RichText::new(tr(
                lang,
                "需要 hextech/aramgg/ 下的 data-version.txt、definitions.json、global-stats.json、champions.json 与 matrix/*.json；准备好后点“重新加载”。",
                "Expected data-version.txt, definitions.json, global-stats.json, champions.json and matrix/*.json under hextech/aramgg/; click Reload after preparing them.",
            ))
            .size(12.0)
            .color(palette.text_tertiary),
        );
        ui.add_space(8.0);
        if ui.button(tr(lang, "重新加载", "Reload")).clicked() {
            actions.push(Action::ReloadArena);
        }
    });
}

fn tabs(ui: &mut egui::Ui, lang: Lang, palette: &Palette, tab: &mut ArenaTab) {
    ui.horizontal(|ui| {
        ui.selectable_value(tab, ArenaTab::Augments, tr(lang, "强化榜", "Augments"));
        ui.selectable_value(tab, ArenaTab::Champions, tr(lang, "英雄榜", "Champions"));
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr(
                lang,
                "数据来自本地自采包，样本不足的胜率显示为 —（不当 0）",
                "Local self-collected bundle; missing win rates show — (not 0)",
            ))
            .size(11.0)
            .color(palette.text_tertiary),
        );
    });
}

fn augment_board(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ArenaData,
    sort: &mut AugmentSort,
    search: &mut String,
    limit: &mut usize,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(lang, "搜索强化", "Search augment"))
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.add(
            egui::TextEdit::singleline(search)
                .hint_text(tr(lang, "名称 / id", "name / id"))
                .desired_width(220.0),
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr(lang, "排序", "Sort"))
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.selectable_value(sort, AugmentSort::WinRate, tr(lang, "胜率", "Win rate"));
        ui.selectable_value(sort, AugmentSort::PickRate, tr(lang, "选取率", "Pick rate"));
        ui.selectable_value(sort, AugmentSort::WinRank, tr(lang, "名次", "Rank"));
    });
    ui.add_space(8.0);

    let rows = augment_rows(data, search, *sort);
    if rows.is_empty() {
        ui.label(
            RichText::new(tr(
                lang,
                "没有匹配的强化（试试清空搜索词）。",
                "No augments match (try clearing the search).",
            ))
            .size(12.5)
            .color(palette.text_secondary),
        );
        return;
    }
    let shown = rows.len().min(*limit);
    table_header(
        ui,
        palette,
        &[
            tr(lang, "名次", "Rank"),
            tr(lang, "强化", "Augment"),
            tr(lang, "胜率", "Win rate"),
            tr(lang, "选取率", "Pick rate"),
            tr(lang, "变化", "Change"),
        ],
    );
    egui::Grid::new("arena_augment_grid")
        .num_columns(5)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for row in rows.iter().take(shown) {
                ui.label(
                    RichText::new(format!("#{}", row.win_rank))
                        .size(12.0)
                        .color(palette.text_tertiary),
                );
                ui.horizontal(|ui| {
                    let color = rarity_color(palette, row.rarity);
                    theme::status_dot(ui, color);
                    let name = ui.label(RichText::new(&row.name).size(13.0).color(palette.text));
                    if let Some(description) = row.description.as_ref() {
                        name.on_hover_text(description);
                    }
                    ui.label(
                        RichText::new(rarity_label(lang, row.rarity))
                            .size(10.5)
                            .color(color),
                    );
                });
                ui.label(
                    RichText::new(format_percent(Some(row.win_rate)))
                        .size(12.5)
                        .color(palette.success),
                );
                ui.label(
                    RichText::new(format_percent(Some(row.pick_rate)))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.label(
                    RichText::new(format_rank_change(row.win_rank_change))
                        .size(11.5)
                        .color(palette.text_tertiary),
                );
                ui.end_row();
            }
        });
    pager(ui, lang, palette, shown, rows.len(), limit);
}

#[allow(clippy::too_many_arguments)]
fn champion_board(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ArenaData,
    sort: &mut ChampionSort,
    search: &mut String,
    limit: &mut usize,
    selected: &mut Option<u64>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(lang, "搜索英雄", "Search champion"))
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.add(
            egui::TextEdit::singleline(search)
                .hint_text(tr(lang, "名称 / 称号 / id", "name / title / id"))
                .desired_width(220.0),
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr(lang, "排序", "Sort"))
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.selectable_value(sort, ChampionSort::Rank, tr(lang, "名次", "Rank"));
        ui.selectable_value(sort, ChampionSort::WinRate, tr(lang, "胜率", "Win rate"));
        ui.selectable_value(
            sort,
            ChampionSort::PickRate,
            tr(lang, "选取率", "Pick rate"),
        );
    });
    ui.add_space(8.0);

    let rows = champion_rows(data, search, *sort);
    if rows.is_empty() {
        ui.label(
            RichText::new(tr(
                lang,
                "没有匹配的英雄（试试清空搜索词）。",
                "No champions match (try clearing the search).",
            ))
            .size(12.5)
            .color(palette.text_secondary),
        );
        return;
    }
    let shown = rows.len().min(*limit);
    table_header(
        ui,
        palette,
        &[
            tr(lang, "名次", "Rank"),
            tr(lang, "英雄", "Champion"),
            tr(lang, "胜率", "Win rate"),
            tr(lang, "选取率", "Pick rate"),
            tr(lang, "常见强化", "Top augments"),
            tr(lang, "详情", "Detail"),
        ],
    );
    egui::Grid::new("arena_champion_grid")
        .num_columns(6)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for row in rows.iter().take(shown) {
                let rank = if row.win_rank > 0 {
                    format!("#{}", row.win_rank)
                } else {
                    "—".to_owned()
                };
                ui.label(RichText::new(rank).size(12.0).color(palette.text_tertiary));
                let name = ui.label(
                    RichText::new(data.champion_name(row.champion_id))
                        .size(13.0)
                        .color(palette.text),
                );
                if let Some(title) = data.champion_title(row.champion_id) {
                    name.on_hover_text(title);
                }
                ui.label(
                    RichText::new(format_rate(row.win_rate))
                        .size(12.5)
                        .color(palette.success),
                );
                ui.label(
                    RichText::new(format_rate(row.pick_rate))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                let top: Vec<&str> = row
                    .top_augments
                    .iter()
                    .take(3)
                    .map(|augment| augment.name.as_str())
                    .collect();
                ui.label(
                    RichText::new(if top.is_empty() {
                        "—".to_owned()
                    } else {
                        top.join(" · ")
                    })
                    .size(12.0)
                    .color(palette.text_secondary),
                );
                let is_selected = *selected == Some(row.champion_id);
                let label = if is_selected {
                    tr(lang, "收起", "Hide")
                } else {
                    tr(lang, "详情", "Open")
                };
                if ui.small_button(label).clicked() {
                    *selected = if is_selected {
                        None
                    } else {
                        Some(row.champion_id)
                    };
                }
                ui.end_row();
            }
        });
    pager(ui, lang, palette, shown, rows.len(), limit);
    if let Some(champion_id) = *selected {
        ui.add_space(12.0);
        champion_detail_card(ui, lang, palette, data, champion_id, selected);
    }
}

/// 单英雄详情：矩阵里的强化按自算名次展示（旧版 0.6×胜率 + 0.4×选取率 口径）。
fn champion_detail_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ArenaData,
    champion_id: u64,
    selected: &mut Option<u64>,
) {
    let Some(detail) = data.query.champion_detail(champion_id) else {
        theme::card(ui, palette, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "该英雄暂无矩阵数据（数据包未包含该英雄）。",
                        "No matrix data for this champion in the bundle.",
                    ))
                    .size(13.0)
                    .color(palette.warning),
                );
                if ui.small_button(tr(lang, "收起", "Hide")).clicked() {
                    *selected = None;
                }
            });
        });
        return;
    };
    theme::card(ui, palette, |ui| {
        ui.horizontal(|ui| {
            let title = data.champion_title(champion_id).unwrap_or_default();
            ui.label(
                RichText::new(format!("{} · {}", data.champion_name(champion_id), title))
                    .size(15.0)
                    .strong()
                    .color(palette.text),
            );
            if let Some(rank) = detail.win_rank {
                badge(ui, &format!("#{rank}"), palette.accent);
            }
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    tr(lang, "胜率", "Win"),
                    format_percent(detail.win_rate)
                ))
                .size(12.5)
                .color(palette.success),
            );
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    tr(lang, "选取率", "Pick"),
                    format_percent(detail.pick_rate)
                ))
                .size(12.5)
                .color(palette.text_secondary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(tr(lang, "收起", "Hide")).clicked() {
                    *selected = None;
                }
            });
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "tier 为自算口径（0.6×胜率百分位 + 0.4×选取率百分位）；样本不足的胜率显示 —（不当 0）。",
                "Tier is self-computed (0.6×win percentile + 0.4×pick percentile); missing win rates show — (not 0).",
            ))
            .size(11.0)
            .color(palette.text_tertiary),
        );
        ui.add_space(6.0);
        table_header(
            ui,
            palette,
            &[
                tr(lang, "名次", "Rank"),
                tr(lang, "强化", "Augment"),
                tr(lang, "梯队", "Tier"),
                tr(lang, "胜率", "Win rate"),
                tr(lang, "选取率", "Pick rate"),
                tr(lang, "样本", "Games"),
            ],
        );
        egui::Grid::new(format!("arena_detail_grid_{champion_id}"))
            .num_columns(6)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for augment in detail.augments.iter().take(20) {
                    let rank = augment
                        .rank
                        .as_deref()
                        .map(|rank| format!("#{rank}"))
                        .unwrap_or_else(|| "—".to_owned());
                    ui.label(RichText::new(rank).size(12.0).color(palette.text_tertiary));
                    ui.horizontal(|ui| {
                        let color = rarity_color(palette, augment.rarity);
                        theme::status_dot(ui, color);
                        ui.label(RichText::new(&augment.name).size(13.0).color(palette.text));
                    });
                    let tier = augment.tier.as_deref().unwrap_or("—");
                    let tier_color = match tier {
                        "1" => palette.success,
                        "2" => palette.accent,
                        "3" => palette.text_secondary,
                        _ => palette.text_tertiary,
                    };
                    ui.label(RichText::new(tier).size(12.0).color(tier_color));
                    ui.label(
                        RichText::new(format_percent(parse_fraction(augment.win_rate.as_deref())))
                            .size(12.5)
                            .color(palette.success),
                    );
                    ui.label(
                        RichText::new(format_percent(parse_fraction(augment.pick_rate.as_deref())))
                            .size(12.5)
                            .color(palette.text_secondary),
                    );
                    ui.label(
                        RichText::new(augment.num_games.as_deref().unwrap_or("—"))
                            .size(11.5)
                            .color(palette.text_tertiary),
                    );
                    ui.end_row();
                }
            });
        if detail.augments.len() > 20 {
            ui.label(
                RichText::new(format!(
                    "{} 20 / {}",
                    tr(lang, "显示前", "Showing first"),
                    detail.augments.len()
                ))
                .size(11.0)
                .color(palette.text_tertiary),
            );
        }
    });
}

fn table_header(ui: &mut egui::Ui, palette: &Palette, columns: &[&str]) {
    ui.horizontal(|ui| {
        for column in columns {
            ui.label(
                RichText::new(*column)
                    .size(11.0)
                    .color(palette.text_tertiary),
            );
        }
    });
    ui.add_space(2.0);
}

fn pager(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    shown: usize,
    total: usize,
    limit: &mut usize,
) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{} {shown} / {total}", tr(lang, "显示", "Showing")))
                .size(11.5)
                .color(palette.text_tertiary),
        );
        if shown < total && ui.small_button(tr(lang, "显示更多", "Show more")).clicked() {
            *limit += PAGE_STEP;
        }
    });
}

fn badge(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::new()
        .fill(theme::tint(color, 34))
        .stroke(egui::Stroke::new(1.0, theme::tint(color, 90)))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(color));
        });
}
