//! 报告页：本机 <dataRoot>/reports/ 的报告列表/详情/删除（F 段最小可用）。
//!
//! 数据由 crate::reports 通过 rp-business::reports::ReportStore 读取；正文按 markdown 纯文本渲染
//! （标题/列表/代码块做轻量样式，不引入富文本依赖）。

use eframe::egui::{self, RichText};
use rp_business::reports::ReportKind;

use super::{Action, PageCtx};
use crate::i18n::{relative_time, tr, Lang};
use crate::reports::{
    champion_label, filter_and_sort, format_time, kind_label, ReportDetail, ReportSort,
    ReportsData, ReportsLoad, ReportsUiState,
};
use crate::theme::{self, Palette};

pub fn render(ctx: &mut PageCtx<'_>) -> Vec<Action> {
    let lang = ctx.lang;
    let palette = ctx.palette;
    let mut actions = Vec::new();
    let ui = &mut *ctx.ui;
    let ReportsUiState {
        load,
        detail,
        selected_id,
        search,
        kind_filter,
        sort,
        confirm_delete,
    } = &mut *ctx.reports;

    header(ui, lang, &palette, load, &mut actions);
    ui.add_space(12.0);

    match load {
        ReportsLoad::Loading => {
            theme::card(ui, &palette, |ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "正在读取本机报告目录…",
                        "Reading the local reports directory…",
                    ))
                    .size(13.0)
                    .color(palette.text_secondary),
                );
            });
        }
        ReportsLoad::Failed(error) => {
            theme::card(ui, &palette, |ui| {
                ui.label(
                    RichText::new(tr(lang, "报告列表加载失败", "Failed to load reports"))
                        .size(14.0)
                        .strong()
                        .color(palette.error),
                );
                ui.label(
                    RichText::new(error.as_str())
                        .size(12.0)
                        .color(palette.text_secondary),
                );
                ui.add_space(8.0);
                if ui.button(tr(lang, "重新加载", "Reload")).clicked() {
                    actions.push(Action::ReloadReports);
                }
            });
        }
        ReportsLoad::Ready(data) => {
            if let Some(id) = confirm_delete.clone() {
                confirm_delete_card(ui, lang, &palette, data, &id, &mut actions);
                ui.add_space(12.0);
            }
            toolbar(ui, lang, &palette, search, kind_filter, sort, &mut actions);
            ui.add_space(8.0);

            let rows = filter_and_sort(&data.items, search, *kind_filter, *sort);
            if rows.is_empty() {
                empty_card(ui, lang, &palette, data, &mut actions);
            } else {
                list(ui, lang, &palette, data, &rows, selected_id, &mut actions);
            }

            if let Some(detail) = detail.as_ref() {
                ui.add_space(12.0);
                match detail {
                    Ok(detail) => detail_card(ui, lang, &palette, detail, &mut actions),
                    Err(error) => {
                        theme::card(ui, &palette, |ui| {
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "报告详情加载失败",
                                    "Failed to load the report",
                                ))
                                .size(13.0)
                                .color(palette.error),
                            );
                            ui.label(
                                RichText::new(error)
                                    .size(11.5)
                                    .color(palette.text_secondary),
                            );
                            ui.horizontal(|ui| {
                                if let Some(id) = selected_id.clone() {
                                    if ui.button(tr(lang, "重试", "Retry")).clicked() {
                                        actions.push(Action::OpenReport(id));
                                    }
                                }
                                if ui.button(tr(lang, "关闭", "Close")).clicked() {
                                    actions.push(Action::CloseReport);
                                }
                            });
                        });
                    }
                }
            }
        }
    }

    actions
}

fn header(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    load: &ReportsLoad,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, "报告", "Reports"))
                    .size(16.0)
                    .strong()
                    .color(palette.text),
            );
            if let ReportsLoad::Ready(data) = load {
                ui.label(
                    RichText::new(format!("{} {}", tr(lang, "共", "Total"), data.total))
                        .size(12.0)
                        .color(palette.text_secondary),
                );
                if data.dir.is_dir() {
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            tr(lang, "目录", "Directory"),
                            data.dir.display()
                        ))
                        .size(11.0)
                        .color(palette.text_tertiary),
                    );
                }
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        tr(lang, "载入于", "Loaded"),
                        relative_time(
                            lang,
                            rp_core::now_unix_ms().saturating_sub(data.loaded_at_unix_ms)
                        )
                    ))
                    .size(11.0)
                    .color(palette.text_tertiary),
                );
            } else {
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        tr(lang, "目录", "Directory"),
                        crate::reports::reports_dir().display()
                    ))
                    .size(11.0)
                    .color(palette.text_tertiary),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(tr(lang, "打开目录", "Open folder"))
                    .on_hover_text(tr(
                        lang,
                        "在资源管理器中打开报告目录",
                        "Open the reports directory in Explorer",
                    ))
                    .clicked()
                {
                    actions.push(Action::OpenReportsDir);
                }
                if ui.button(tr(lang, "刷新", "Refresh")).clicked() {
                    actions.push(Action::ReloadReports);
                }
            });
        });
        ui.label(
            RichText::new(tr(
                lang,
                "本机报告（局前分析/局后复盘/教练总结）保存在数据目录 reports/ 下；当前版本不发起 AI 请求。",
                "Local reports (pregame/postgame/coach summary) live under the data directory's reports/ folder; this build does not call any AI service.",
            ))
            .size(11.0)
            .color(palette.text_tertiary),
        );
        if let ReportsLoad::Ready(data) = load {
            for warning in data.warnings.iter().take(2) {
                ui.label(
                    RichText::new(format!("! {warning}"))
                        .size(10.5)
                        .color(palette.warning),
                );
            }
        }
    });
}

fn toolbar(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    search: &mut String,
    kind_filter: &mut Option<ReportKind>,
    sort: &mut ReportSort,
    actions: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(lang, "搜索", "Search"))
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.add(
            egui::TextEdit::singleline(search)
                .hint_text(tr(lang, "标题 / 英雄 / id", "title / champion / id"))
                .desired_width(220.0),
        );
        ui.add_space(8.0);
        if ui
            .selectable_label(kind_filter.is_none(), tr(lang, "全部", "All"))
            .clicked()
        {
            actions.push(Action::SetReportKind(None));
        }
        for kind in [
            ReportKind::Pregame,
            ReportKind::Postgame,
            ReportKind::CoachSummary,
            ReportKind::Other,
        ] {
            if ui
                .selectable_label(
                    *kind_filter == Some(kind),
                    kind_label(kind, lang == Lang::Zh),
                )
                .clicked()
            {
                actions.push(Action::SetReportKind(Some(kind)));
            }
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr(lang, "排序", "Sort"))
                .size(12.5)
                .color(palette.text_secondary),
        );
        ui.selectable_value(sort, ReportSort::TimeDesc, tr(lang, "时间", "Time"));
        ui.selectable_value(sort, ReportSort::TitleAsc, tr(lang, "标题", "Title"));
        ui.selectable_value(sort, ReportSort::Kind, tr(lang, "类型", "Type"));
    });
}

fn confirm_delete_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ReportsData,
    id: &str,
    actions: &mut Vec<Action>,
) {
    let title = data
        .items
        .iter()
        .find(|item| item.id == id)
        .map(|item| item.title.clone())
        .unwrap_or_else(|| id.to_owned());
    egui::Frame::new()
        .fill(theme::tint(palette.error, 22))
        .stroke(egui::Stroke::new(1.0, theme::tint(palette.error, 90)))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!(
                    "{}《{}》？{}",
                    tr(lang, "确认删除报告", "Delete report"),
                    title,
                    tr(lang, "此操作不可撤销。", "This cannot be undone.")
                ))
                .size(13.0)
                .color(palette.error),
            );
            ui.horizontal(|ui| {
                if ui.button(tr(lang, "确认删除", "Delete")).clicked() {
                    actions.push(Action::DeleteReport(id.to_owned()));
                }
                if ui.button(tr(lang, "取消", "Cancel")).clicked() {
                    actions.push(Action::CancelDeleteReport);
                }
            });
        });
}

fn empty_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ReportsData,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        let title = if data.items.is_empty() {
            tr(
                lang,
                "报告目录暂无报告",
                "No reports in the reports directory",
            )
        } else {
            tr(
                lang,
                "没有匹配的报告（试试清空搜索/筛选）",
                "No reports match the current search/filter",
            )
        };
        ui.label(
            RichText::new(title)
                .size(14.0)
                .strong()
                .color(palette.warning),
        );
        ui.label(
            RichText::new(format!(
                "{} {}",
                tr(lang, "报告目录", "Reports directory"),
                data.dir.display()
            ))
            .size(11.5)
            .color(palette.text_tertiary),
        );
        ui.label(
            RichText::new(tr(
                lang,
                "AI 局前/局后分析生成后会保存到该目录（当前版本不发起 AI 请求，可用 rp-business 的报告 API 写入后在此查看）。",
                "AI pregame/postgame analyses are saved to this directory (this build does not call AI; reports written via rp-business will appear here).",
            ))
            .size(11.0)
            .color(palette.text_tertiary),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(tr(lang, "刷新", "Refresh")).clicked() {
                actions.push(Action::ReloadReports);
            }
            if ui.button(tr(lang, "打开目录", "Open folder")).clicked() {
                actions.push(Action::OpenReportsDir);
            }
        });
    });
}

fn list(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    data: &ReportsData,
    rows: &[rp_business::reports::ReportSummary],
    selected_id: &Option<String>,
    actions: &mut Vec<Action>,
) {
    table_header(
        ui,
        palette,
        &[
            tr(lang, "标题", "Title"),
            tr(lang, "类型", "Type"),
            tr(lang, "英雄", "Champion"),
            tr(lang, "时间 (UTC)", "Time (UTC)"),
            tr(lang, "字数", "Chars"),
            tr(lang, "操作", "Actions"),
        ],
    );
    egui::Grid::new("reports_grid")
        .num_columns(6)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for item in rows {
                let selected = selected_id.as_deref() == Some(item.id.as_str());
                if ui
                    .selectable_label(selected, RichText::new(&item.title).size(13.0))
                    .clicked()
                {
                    actions.push(Action::OpenReport(item.id.clone()));
                }
                ui.label(
                    RichText::new(kind_label(item.kind, lang == Lang::Zh))
                        .size(11.5)
                        .color(palette.accent),
                );
                ui.label(
                    RichText::new(
                        champion_label(item.champion_id).unwrap_or_else(|| "—".to_owned()),
                    )
                    .size(12.0)
                    .color(palette.text_secondary),
                );
                ui.label(
                    RichText::new(format_time(item.created_at_ms))
                        .size(11.0)
                        .color(palette.text_tertiary),
                );
                ui.label(
                    RichText::new(format!("{}", item.content_chars))
                        .size(11.0)
                        .color(palette.text_tertiary),
                );
                ui.horizontal(|ui| {
                    if ui.small_button(tr(lang, "查看", "Open")).clicked() {
                        actions.push(Action::OpenReport(item.id.clone()));
                    }
                    if ui.small_button(tr(lang, "删除", "Delete")).clicked() {
                        actions.push(Action::RequestDeleteReport(item.id.clone()));
                    }
                });
                ui.end_row();
            }
        });
    ui.add_space(6.0);
    ui.label(
        RichText::new(format!(
            "{} {} / {}",
            tr(lang, "显示", "Showing"),
            rows.len(),
            data.total
        ))
        .size(11.0)
        .color(palette.text_tertiary),
    );
}

fn detail_card(
    ui: &mut egui::Ui,
    lang: Lang,
    palette: &Palette,
    detail: &ReportDetail,
    actions: &mut Vec<Action>,
) {
    theme::card(ui, palette, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(&detail.record.title)
                    .size(16.0)
                    .strong()
                    .color(palette.text),
            );
            ui.label(
                RichText::new(kind_label(detail.record.kind, lang == Lang::Zh))
                    .size(11.5)
                    .color(palette.accent),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(tr(lang, "关闭", "Close")).clicked() {
                    actions.push(Action::CloseReport);
                }
            });
        });
        let mut meta = Vec::new();
        if let Some(champion) = champion_label(detail.record.champion_id) {
            meta.push(format!("{} {champion}", tr(lang, "英雄", "Champion")));
        }
        meta.push(format!(
            "{} {}",
            tr(lang, "时间", "Time"),
            format_time(detail.record.created_at_ms)
        ));
        meta.push(format!(
            "{} {}",
            tr(lang, "字数", "Chars"),
            detail.record.content.chars().count()
        ));
        if let Some(provider) = detail.record.provider.as_ref() {
            meta.push(format!("{} {provider}", tr(lang, "提供方", "Provider")));
        }
        if let Some(model) = detail.record.model.as_ref() {
            meta.push(format!("{} {model}", tr(lang, "模型", "Model")));
        }
        meta.push(format!(
            "{} {}",
            tr(lang, "文件", "File"),
            detail.path.display()
        ));
        ui.label(
            RichText::new(meta.join(" · "))
                .size(11.0)
                .color(palette.text_tertiary),
        );
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        render_markdown(ui, palette, &detail.record.content);
    });
}

/// markdown 纯文本渲染：标题/列表/引用/代码块做轻量样式，其余原样显示。
fn render_markdown(ui: &mut egui::Ui, palette: &Palette, content: &str) {
    let mut in_code = false;
    for line in content.lines().take(3000) {
        let trimmed = line.trim_end();
        let indent_trimmed = trimmed.trim_start();
        if indent_trimmed.starts_with("```") {
            in_code = !in_code;
            ui.label(
                RichText::new("```")
                    .monospace()
                    .size(10.5)
                    .color(palette.text_tertiary),
            );
            continue;
        }
        if in_code {
            ui.label(
                RichText::new(trimmed)
                    .monospace()
                    .size(12.0)
                    .color(palette.text_secondary),
            );
            continue;
        }
        if let Some(rest) = indent_trimmed.strip_prefix("### ") {
            ui.label(RichText::new(rest).size(14.5).strong().color(palette.text));
        } else if let Some(rest) = indent_trimmed.strip_prefix("## ") {
            ui.label(RichText::new(rest).size(16.0).strong().color(palette.text));
        } else if let Some(rest) = indent_trimmed.strip_prefix("# ") {
            ui.label(RichText::new(rest).size(18.0).strong().color(palette.text));
        } else if indent_trimmed.starts_with("- ") || indent_trimmed.starts_with("* ") {
            ui.label(
                RichText::new(format!("• {}", &indent_trimmed[2..]))
                    .size(12.5)
                    .color(palette.text_secondary),
            );
        } else if let Some(rest) = indent_trimmed.strip_prefix("> ") {
            ui.label(
                RichText::new(rest)
                    .italics()
                    .size(12.5)
                    .color(palette.text_tertiary),
            );
        } else if indent_trimmed.is_empty() {
            ui.add_space(3.0);
        } else {
            ui.label(
                RichText::new(trimmed)
                    .size(12.5)
                    .color(palette.text_secondary),
            );
        }
    }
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
