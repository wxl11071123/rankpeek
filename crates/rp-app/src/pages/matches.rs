//! 战绩页：只读展示旧版 `rankpeek.db` 里的本地战绩缓存（最近 20 局摘要）。
//!
//! 首版范围（FEATURES B01/B09 的只读部分）：
//! - 数据源：旧版 SQLite 用户库副本（rp-store 只读 API），**不是实时对局数据**；
//! - 列表：时间/英雄/胜负/KDA/队列/时长；
//! - 状态：加载中、空态（无库/无账号/无对局）、错误态（缺失/被占用/查询失败）、刷新；
//! - 来源标识：“数据来自旧版本地缓存（只读）”。

use eframe::egui::{self, RichText};

use super::{Action, PageCtx};
use crate::champions;
use crate::i18n::{self, tr, Lang};
use crate::legacy_matches::{
    duration_label, game_time_label, kda_label, queue_label, MatchesData, MatchesErrorKind,
    MatchesLoad,
};
use crate::theme::{self, Palette};

pub fn render(ctx: &mut PageCtx<'_>) -> Vec<Action> {
    let lang = ctx.lang;
    let palette = ctx.palette;
    let mut actions = Vec::new();
    let ui = &mut *ctx.ui;
    let state = &mut *ctx.matches;
    match &state.load {
        MatchesLoad::Loading => loading_card(ui, lang, &palette),
        MatchesLoad::Failed(error) => {
            error_card(ui, lang, &palette, error, &mut actions);
        }
        MatchesLoad::Ready(data) => {
            header(ui, lang, &palette, data, &mut actions);
            ui.add_space(12.0);
            if data.matches.is_empty() {
                empty_card(ui, lang, &palette, data, &mut actions);
            } else {
                table(ui, lang, &palette, data);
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
                "正在读取旧版本地战绩缓存…",
                "Loading the legacy local match cache…",
            ))
            .size(15.0)
            .strong()
            .color(palette.text),
        );
        ui.label(
            RichText::new(tr(
                lang,
                "只读打开旧版 rankpeek.db 的副本，不会修改旧数据。",
                "Opening a read-only copy of the legacy rankpeek.db; the original data is never modified.",
            ))
            .size(12.5)
            .color(palette.text_secondary),
        );
    });
}

fn error_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    error: &crate::legacy_matches::MatchesError,
    actions: &mut Vec<Action>,
) {
    let zh = lang == Lang::Zh;
    theme::card(ui, palette, |ui| {
        ui.label(
            RichText::new(error.kind.title(zh))
                .size(15.0)
                .strong()
                .color(palette.error),
        );
        ui.label(
            RichText::new(&error.message)
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.label(
            RichText::new(format!(
                "{} {}",
                tr(lang, "旧库路径", "Legacy DB path"),
                error.source_path.display()
            ))
            .size(11.5)
            .color(palette.text_tertiary),
        );
        if error.kind == MatchesErrorKind::MissingDatabase {
            ui.label(
                RichText::new(tr(
                    lang,
                    "旧版 RankPeek 启动并同步过一次战绩后才会生成本地缓存；也可用环境变量 RANKPEEK_LEGACY_DB 指向副本后重试。",
                    "The cache is created after the legacy RankPeek runs once and syncs matches; you can also point RANKPEEK_LEGACY_DB to a copy and retry.",
                ))
                .size(11.5)
                .color(palette.text_tertiary),
            );
        }
        ui.add_space(8.0);
        if ui.button(tr(lang, "重新读取", "Reload")).clicked() {
            actions.push(Action::ReloadMatches);
        }
    });
}

fn empty_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &MatchesData,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        let (title, hint) = if data.account.is_none() {
            (
                tr(
                    lang,
                    "旧版缓存里没有账号记录",
                    "No account rows in the legacy cache",
                ),
                tr(
                    lang,
                    "用旧版 RankPeek 登录一次后重试。",
                    "Log in once with the legacy RankPeek, then retry.",
                ),
            )
        } else {
            (
                tr(
                    lang,
                    "该账号的本地战绩缓存为空",
                    "No cached matches for this account",
                ),
                tr(
                    lang,
                    "旧版 RankPeek 同步战绩后，这里会显示最近 20 局摘要。",
                    "Recent matches appear here after the legacy RankPeek syncs match history.",
                ),
            )
        };
        ui.label(
            RichText::new(title)
                .size(15.0)
                .strong()
                .color(palette.warning),
        );
        ui.label(RichText::new(hint).size(12.5).color(palette.text_secondary));
        ui.label(
            RichText::new(format!(
                "{} {}",
                tr(lang, "旧库路径", "Legacy DB path"),
                data.source_path.display()
            ))
            .size(11.5)
            .color(palette.text_tertiary),
        );
        ui.add_space(8.0);
        if ui.button(tr(lang, "重新读取", "Reload")).clicked() {
            actions.push(Action::ReloadMatches);
        }
    });
}

fn header(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &MatchesData,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "我的战绩 · 旧版本地缓存",
                    "My matches · legacy local cache",
                ))
                .size(16.0)
                .strong()
                .color(palette.text),
            );
            badge(ui, tr(lang, "只读缓存", "Read-only cache"), palette.accent);
            if data.wal_bytes > 0 {
                badge(ui, tr(lang, "含 WAL", "WAL present"), palette.text_tertiary);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(tr(lang, "刷新", "Refresh"))
                    .on_hover_text(tr(
                        lang,
                        "重新复制并只读读取旧库（不写旧数据）",
                        "Copy and read the legacy DB again (never writes it)",
                    ))
                    .clicked()
                {
                    actions.push(Action::ReloadMatches);
                }
            });
        });

        // 账号与统计
        if let Some(account) = data.account.as_ref() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        data.account_display()
                            .unwrap_or_else(|| account.puuid.chars().take(8).collect()),
                    )
                    .size(14.0)
                    .strong()
                    .color(palette.text),
                );
                if let Some(level) = account.summoner_level {
                    ui.label(
                        RichText::new(format!("{} {level}", tr(lang, "等级", "Level")))
                            .size(12.0)
                            .color(palette.text_secondary),
                    );
                }
                ui.label(
                    RichText::new(format!("{} {}", tr(lang, "区服", "Region"), account.region))
                        .size(12.0)
                        .color(palette.text_secondary),
                );
                if data.accounts.len() > 1 {
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            tr(lang, "本地账号数", "Local accounts"),
                            data.accounts.len()
                        ))
                        .size(11.5)
                        .color(palette.text_tertiary),
                    );
                }
            });
        }

        ui.add_space(4.0);
        let mut stats = Vec::new();
        stats.push(format!(
            "{} {} / {}",
            tr(lang, "最近 20 局", "Recent 20"),
            data.recent_wins(),
            data.matches.len().saturating_sub(data.recent_wins())
        ));
        if let Some(rate) = data.recent_win_rate() {
            stats.push(format!(
                "{} {:.0}%",
                tr(lang, "胜率", "Win rate"),
                rate * 100.0
            ));
        }
        stats.push(format!(
            "{} {}",
            tr(lang, "缓存总场次", "Cached rows"),
            data.total_rows
        ));
        if let Some(latest) = data.latest_game_creation() {
            stats.push(format!(
                "{} {}",
                tr(lang, "最近一局", "Latest"),
                game_time_label(Some(latest))
            ));
        }
        ui.label(
            RichText::new(stats.join(" · "))
                .size(12.5)
                .color(palette.text_secondary),
        );

        let mut meta = vec![format!(
            "{} {}",
            tr(lang, "旧库", "Legacy DB"),
            data.source_path.display()
        )];
        meta.push(format!(
            "{} {:.1} MB",
            tr(lang, "大小", "Size"),
            data.db_bytes as f64 / (1024.0 * 1024.0)
        ));
        meta.push(format!(
            "{} {}",
            tr(lang, "载入于", "Loaded"),
            i18n::relative_time(
                lang,
                rp_core::now_unix_ms().saturating_sub(data.loaded_at_unix_ms)
            )
        ));
        ui.label(
            RichText::new(meta.join(" · "))
                .size(11.0)
                .color(palette.text_tertiary),
        );
        ui.label(
            RichText::new(format!(
                "{} {}",
                tr(lang, "只读副本", "Read-only copy"),
                data.copy_path.display()
            ))
            .size(11.0)
            .color(palette.text_tertiary),
        );
        for warning in &data.warnings {
            ui.label(
                RichText::new(format!("! {warning}"))
                    .size(11.0)
                    .color(palette.warning),
            );
        }
        ui.label(
            RichText::new(tr(
                lang,
                "数据来自旧版本地缓存（只读），不是实时对局；实时战绩待 rp-client/业务工位接入。",
                "Data comes from the legacy local cache (read-only), not live matches; live history will come with rp-client/business integration.",
            ))
            .size(11.0)
            .color(palette.text_tertiary),
        );
    });
}

fn table(ui: &mut egui::Ui, lang: Lang, palette: &Palette, data: &MatchesData) {
    table_header(
        ui,
        palette,
        &[
            tr(lang, "时间 (UTC)", "Time (UTC)"),
            tr(lang, "英雄", "Champion"),
            tr(lang, "结果", "Result"),
            tr(lang, "KDA", "KDA"),
            tr(lang, "队列", "Queue"),
            tr(lang, "时长", "Duration"),
        ],
    );
    egui::Grid::new("legacy_matches_grid")
        .num_columns(6)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for record in &data.matches {
                let time = game_time_label(record.game_creation)
                    .trim_end_matches(" UTC")
                    .to_owned();
                ui.label(RichText::new(time).size(11.5).color(palette.text_tertiary));
                let champion_id = record.champion_id.unwrap_or(0);
                let champion_name = if champion_id > 0 {
                    champions::display_name(champion_id as u64)
                } else {
                    "—".to_owned()
                };
                let champion =
                    ui.label(RichText::new(champion_name).size(13.0).color(palette.text));
                if let Some(title) = champions::title(champion_id as u64) {
                    champion.on_hover_text(title);
                }
                match record.win {
                    Some(1) => ui.label(
                        RichText::new(tr(lang, "胜", "Win"))
                            .size(12.5)
                            .strong()
                            .color(palette.success),
                    ),
                    Some(0) => ui.label(
                        RichText::new(tr(lang, "负", "Loss"))
                            .size(12.5)
                            .strong()
                            .color(palette.error),
                    ),
                    _ => ui.label(RichText::new("—").size(12.5).color(palette.text_tertiary)),
                };
                ui.label(
                    RichText::new(kda_label(record))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
                ui.label(
                    RichText::new(queue_label(record))
                        .size(12.0)
                        .color(palette.text_secondary),
                );
                ui.label(
                    RichText::new(duration_label(record.game_duration))
                        .size(12.0)
                        .color(palette.text_tertiary),
                );
                ui.end_row();
            }
        });
    ui.add_space(6.0);
    ui.label(
        RichText::new(format!(
            "{} {} / {}",
            tr(lang, "显示最近", "Showing recent"),
            data.matches.len(),
            data.total_rows
        ))
        .size(11.0)
        .color(palette.text_tertiary),
    );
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
