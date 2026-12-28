//! 关于页：版本、许可、运行环境、字体与中英混排/DPI 自检样本。
//!
//! 这里同时承担首版验收的“证据页”：显示当前 pixels_per_point、缩放、字体来源，
//! 并用不同字号展示中英文混排，便于截图确认不截断、不出现方块。

use eframe::egui::{self, RichText};

use super::{section_card, Action, PageCtx};
use crate::i18n::{self, tr, Lang};
use crate::theme::Palette;

pub fn render(ctx: &mut PageCtx<'_>) -> Vec<Action> {
    let lang = ctx.lang;
    let palette = ctx.palette;
    let font_report = *ctx.font_report;
    let settings_path = ctx.settings_path;
    let font_label = match font_report.loaded {
        Some(path) => path.to_owned(),
        None => format!(
            "{} ({} {})",
            tr(lang, "未加载系统 CJK 字体", "No system CJK font loaded"),
            font_report.tried,
            tr(lang, "个候选", "candidates")
        ),
    };
    let source_kind = ctx.source_kind;
    let actions = Vec::new();
    let ui = &mut *ctx.ui;

    brand_card(ui, lang, &palette);
    ui.add_space(12.0);
    runtime_card(ui, lang, &palette, &font_label, source_kind, settings_path);
    ui.add_space(12.0);
    font_sample_card(ui, lang, &palette);
    ui.add_space(12.0);
    attribution_card(ui, lang, &palette);
    ui.add_space(12.0);
    shortcuts_card(ui, lang, &palette);
    actions
}

fn brand_card(ui: &mut egui::Ui, lang: Lang, palette: &Palette) {
    crate::theme::card(ui, palette, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(12), palette.accent);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "RP",
                egui::FontId::new(17.0, egui::FontFamily::Proportional),
                egui::Color32::WHITE,
            );
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("RankPeek").size(19.0).strong());
                ui.label(
                    RichText::new(tr(
                        lang,
                        "英雄联盟对局侦察工具 · Rust 原生桌面版",
                        "League of Legends match scout · Rust native desktop",
                    ))
                    .size(12.5)
                    .color(palette.text_secondary),
                );
            });
        });
    });
}

fn runtime_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    font: &str,
    source_kind: crate::data::SourceKind,
    settings_path: &str,
) {
    section_card(
        ui,
        palette,
        tr(lang, "运行环境 / RUNTIME", "RUNTIME"),
        |ui| {
            let ctx = ui.ctx().clone();
            egui::Grid::new("about_runtime_grid")
                .num_columns(2)
                .spacing([18.0, 8.0])
                .show(ui, |ui| {
                    row(
                        ui,
                        palette,
                        tr(lang, "版本", "Version"),
                        env!("CARGO_PKG_VERSION"),
                    );
                    row(
                        ui,
                        palette,
                        tr(lang, "许可", "License"),
                        "AGPL-3.0-or-later",
                    );
                    row(
                        ui,
                        palette,
                        tr(lang, "构建", "Build"),
                        &format!(
                            "{} · {} · {}",
                            if cfg!(debug_assertions) {
                                "debug"
                            } else {
                                "release"
                            },
                            std::env::consts::OS,
                            std::env::consts::ARCH
                        ),
                    );
                    row(
                        ui,
                        palette,
                        tr(lang, "数据源", "Data source"),
                        i18n::source_label(lang, source_kind),
                    );
                    row(ui, palette, tr(lang, "字体", "Font"), font);
                    row(
                        ui,
                        palette,
                        tr(lang, "像素比 / 缩放", "pixels_per_point / zoom"),
                        &format!(
                            "{:.2} / {:.0}%",
                            ctx.pixels_per_point(),
                            ctx.zoom_factor() * 100.0
                        ),
                    );
                    row(ui, palette, tr(lang, "语言", "Language"), lang.code());
                    row(
                        ui,
                        palette,
                        tr(lang, "设置文件", "Settings file"),
                        settings_path,
                    );
                });
        },
    );
}

fn font_sample_card(ui: &mut egui::Ui, lang: Lang, palette: &Palette) {
    section_card(
        ui,
        palette,
        tr(lang, "字体与混排自检 / TYPE SAMPLE", "TYPE SAMPLE"),
        |ui| {
            ui.label(
                RichText::new("RankPeek 原生界面 · Native UI")
                    .size(22.0)
                    .strong(),
            );
            ui.label(
                RichText::new(tr(
                    lang,
                    "中英混排：已连接 Connected / 未连接 Disconnected / 重连中 Reconnecting",
                    "Mixed CJK & Latin: 已连接 Connected / 未连接 Disconnected / 重连中 Reconnecting",
                ))
                .size(14.5)
                .color(palette.text),
            );
            ui.label(
                RichText::new("0123456789 · +−×÷ · 阶段 选人中 ChampSelect · 海斗榜单 Arena Board")
                    .size(13.0)
                    .color(palette.text_secondary),
            );
            ui.label(
                RichText::new(tr(
                    lang,
                    "小号字 12pt：客户端未开或连接较慢时，界面保持可读可用。",
                    "Small 12pt: the UI stays readable and usable when the client is closed or slow.",
                ))
                .size(12.0)
                .color(palette.text_tertiary),
            );
            ui.label(
                RichText::new("Monospace 13pt: rankpeek.exe · target/release · 1280x800 @ 1.25x")
                    .monospace()
                    .color(palette.text_secondary),
            );
            ui.label(
                RichText::new(tr(
                    lang,
                    "换行测试：The quick brown fox jumps over the lazy dog — 这一行混合中文与长英文，用于确认不同字号与窗口宽度下不会被截断。",
                    "Wrapping test: The quick brown fox jumps over the lazy dog — this line mixes Chinese and long Latin text to verify no clipping at different font sizes and window widths.",
                ))
                .size(13.0)
                .color(palette.text_secondary),
            );
        },
    );
}

fn attribution_card(ui: &mut egui::Ui, lang: Lang, palette: &Palette) {
    section_card(
        ui,
        palette,
        tr(lang, "署名与许可 / ATTRIBUTION", "ATTRIBUTION"),
        |ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "窗口图标与品牌素材复用自已安装的 RankPeek 1.6.1（AGPL-3.0-or-later），源文件 D:\\RankPeek\\resources\\public\\icon.png；本项目沿用同一许可并保留署名。",
                    "Window icon and brand assets are reused from the installed RankPeek 1.6.1 (AGPL-3.0-or-later), source D:\\RankPeek\\resources\\public\\icon.png. This project keeps the same license and attribution.",
                ))
                .size(12.5)
                .color(palette.text_secondary),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "eframe/egui 0.37 (MIT/Apache-2.0) · 中文字体使用本机已安装的 SimHei/DengXian，不随包分发。",
                )
                .size(11.5)
                .color(palette.text_tertiary),
            );
        },
    );
}

fn shortcuts_card(ui: &mut egui::Ui, lang: Lang, palette: &Palette) {
    section_card(
        ui,
        palette,
        tr(lang, "快捷键 / SHORTCUTS", "SHORTCUTS"),
        |ui| {
            for (zh, en) in [
                (
                    "Ctrl + / Ctrl -：放大 / 缩小界面",
                    "Ctrl + / Ctrl -: zoom in / out",
                ),
                ("Ctrl 0：重置界面缩放", "Ctrl 0: reset zoom"),
                ("左侧导航：切换页面", "Sidebar: switch pages"),
            ] {
                ui.label(
                    RichText::new(format!("· {}", tr(lang, zh, en)))
                        .size(12.5)
                        .color(palette.text_secondary),
                );
            }
        },
    );
}

fn row(ui: &mut egui::Ui, palette: &Palette, label: &str, value: &str) {
    ui.label(
        RichText::new(label)
            .size(12.5)
            .color(palette.text_secondary),
    );
    ui.label(RichText::new(value).size(12.5).color(palette.text));
    ui.end_row();
}
