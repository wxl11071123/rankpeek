//! AI 分析页（RP 1.6.1）：AI 报告中心 + 历史报告。
//!
//! 与旧版的有意差异（用户 2026-12-01 人工验收指令）：**本页不展示“本地成本”整块**
//! （旧版有今日/本月/上月成本、AI 总消费三卡与成本配置）。成本事件仍由 rp-business 记录
//! 用于日志/诊断；页面不读取、不展示，也不会因 cost 文件/路径异常影响页面。
//!
//! - 历史报告：来自 rp-business ReportStore（app 启动时读取，真实数据），时间按本地时区显示。
//! - 视觉参数对齐旧版 AiAnalysisView.vue：hero 32/16、tab 高 34 内边距 11、
//!   历史卡 18 内边距/18 标题/12 元信息、空态 17/13；宽度严格用 CentralPanel 可用宽度。

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2,
};
use rp_business::reports::{ReportKind, ReportMatchContext, ReportSummary};

use crate::reports::ReportsLoad;
use crate::theme::{self, Palette};

use super::Action;

/// 历史报告筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AiReportFilter {
    #[default]
    All,
    Pregame,
    Postgame,
    Other,
    CoachSummary,
}

impl AiReportFilter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Pregame => "赛前分析",
            Self::Postgame => "赛后复盘",
            Self::Other => "夸夸机",
            Self::CoachSummary => "电子教练",
        }
    }

    fn kind(self) -> Option<ReportKind> {
        match self {
            Self::All => None,
            Self::Pregame => Some(ReportKind::Pregame),
            Self::Postgame => Some(ReportKind::Postgame),
            Self::Other => Some(ReportKind::Other),
            Self::CoachSummary => Some(ReportKind::CoachSummary),
        }
    }
}

/// AI 分析页跨帧状态。
#[derive(Debug, Default)]
pub struct AiAnalysisUiState {
    pub filter: AiReportFilter,
    pub selected: Option<String>,
    /// 删除确认对话框（旧版 AI 分析页「删除」；默认关闭，选项默认全不选）。
    pub delete_dialog_open: bool,
    pub delete_coach: bool,
    pub delete_postgame: bool,
    pub delete_praise: bool,
    /// 删除失败原因（对话框内展示）。
    pub delete_error: Option<String>,
}

/// 渲染 AI 分析页。
///
/// 注意：按用户人工验收指令（与旧版有意差异），本页**不展示 AI 成本**（旧版有成本卡）；
/// 成本事件仍由 rp-business 记录用于日志/诊断，页面不读取、不展示，也不会因成本文件异常报错。
pub fn render(ctx: &mut super::PageCtx<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let p = *ctx.p;
    let ui = &mut *ctx.ui;
    let snapshot = ctx.snapshot;
    let reports = ctx.reports;
    let state = &mut *ctx.ai_analysis;
    let account_name = masked_account_name(snapshot);
    // 严格按 CentralPanel/ScrollArea 的实际可用宽度布局（不引入视口宽/固定 1180，避免右侧超限）。
    let width = ui.available_width();
    ui.set_max_width(width);
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.vertical(|ui| {
        ui.set_max_width(width);
        header(ui, &p, snapshot, ctx.avatar, reports);
        ui.add_space(24.0);
        section_label(ui, &p, "历史报告");
        ui.add_space(12.0);
        history(ui, &p, reports, &account_name, state, &mut actions);
    });
    if state.delete_dialog_open {
        delete_dialog(ui, &p, state, &mut actions);
    }
    actions
}

fn header(
    ui: &mut Ui,
    p: &Palette,
    snapshot: &rp_core::client::ClientSnapshot,
    avatar: Option<&egui::TextureHandle>,
    reports: &ReportsLoad,
) {
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(24, 24));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("AI 报告中心")
                        .font(theme::bold(32.0))
                        .color(p.text),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new("所有报告都会按账号保存在这里。")
                        .font(theme::font(16.0))
                        .color(p.text_secondary),
                );
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.0, p.success);
                    ui.add_space(6.0);
                    let status = match reports {
                        ReportsLoad::Ready(_) => "本地数据检查完成。",
                        ReportsLoad::Loading => "正在读取本地报告…",
                        ReportsLoad::Failed(_) => "本地报告读取失败。",
                    };
                    ui.label(RichText::new(status).font(theme::font(13.0)).color(
                        if matches!(reports, ReportsLoad::Failed(_)) {
                            p.error
                        } else {
                            p.text_secondary
                        },
                    ));
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(18, 20))
                    .show(ui, |ui| {
                        ui.set_min_width(320.0);
                        ui.set_max_width(320.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("未启用")
                                    .font(theme::bold(12.0))
                                    .color(p.warning),
                            );
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if let Some(texture) = avatar {
                                    ui.add(
                                        egui::Image::new(texture)
                                            .fit_to_exact_size(Vec2::splat(26.0))
                                            .corner_radius(CornerRadius::same(6)),
                                    );
                                }
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(
                                        snapshot
                                            .summoner
                                            .as_ref()
                                            .map(|summoner| {
                                                crate::privacy::mask_display(
                                                    &summoner.display_name,
                                                    Some(&summoner.puuid),
                                                )
                                            })
                                            .unwrap_or_else(|| "未识别到账号".to_owned()),
                                    )
                                    .font(theme::bold(15.0))
                                    .color(p.text),
                                );
                            });
                        });
                    });
            });
        });
    });
}

fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::bold(13.0))
            .color(p.text_secondary),
    );
}

fn history(
    ui: &mut Ui,
    p: &Palette,
    reports: &ReportsLoad,
    account_name: &str,
    state: &mut AiAnalysisUiState,
    actions: &mut Vec<Action>,
) {
    let items: &[ReportSummary] = match reports {
        ReportsLoad::Ready(data) => &data.items,
        _ => &[],
    };
    let counts = |kind: Option<ReportKind>| {
        items
            .iter()
            .filter(|item| kind.map(|kind| item.kind == kind).unwrap_or(true))
            .count()
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for filter in [
            AiReportFilter::All,
            AiReportFilter::Pregame,
            AiReportFilter::Postgame,
            AiReportFilter::Other,
            AiReportFilter::CoachSummary,
        ] {
            if filter_chip(
                ui,
                p,
                filter.label(),
                counts(filter.kind()),
                state.filter == filter,
            )
            .clicked()
            {
                state.filter = filter;
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if delete_button(ui, p).clicked() {
                state.delete_dialog_open = true;
                state.delete_error = None;
            }
        });
    });
    ui.add_space(14.0);
    let filtered: Vec<&ReportSummary> = items
        .iter()
        .filter(|item| {
            state
                .filter
                .kind()
                .map(|kind| item.kind == kind)
                .unwrap_or(true)
        })
        .collect();
    if filtered.is_empty() {
        // 旧版区分「账号下暂无任何报告」与「当前筛选类型暂无报告」（zh-CN 600-603）。
        let (empty_title, message) = if items.is_empty() {
            match reports {
                ReportsLoad::Loading => ("暂无 AI 报告", "正在读取本地报告…"),
                ReportsLoad::Failed(error) => ("暂无 AI 报告", error.as_str()),
                _ => (
                    "暂无 AI 报告",
                    "生成过的赛前分析、赛后复盘、夸夸机和电子教练报告会按账号保存在这里。",
                ),
            }
        } else {
            (
                "当前类型暂无报告",
                "切换到“全部”可以查看当前账号下的其他 AI 报告。",
            )
        };
        egui::Frame::new()
            .fill(p.card)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(22))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(empty_title)
                        .font(theme::bold(17.0))
                        .color(p.text),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(message)
                        .font(theme::font(13.0))
                        .color(p.text_secondary),
                );
            });
        return;
    }
    for item in filtered {
        let selected = state.selected.as_deref() == Some(item.id.as_str());
        let fill = if selected {
            theme::tint(p.accent, 24)
        } else {
            p.card
        };
        let response = egui::Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // 旧版 .report-title: overflow-wrap:anywhere，长标题在卡内换行、不横向溢出；
                // 标题区宽度 = 卡内容宽 - 右侧 meta 预留，避免长标题压到时间/类型 pill。
                let header_width = ui.available_width();
                let title_width = (header_width - 250.0).max(120.0);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(title_width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_max_width(title_width);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.title)
                                        .font(theme::bold(18.0))
                                        .color(p.text),
                                )
                                .wrap(),
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        kind_pill(ui, p, kind_label(item.kind));
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format_report_time(item.created_at_ms))
                                .font(theme::font(12.0))
                                .color(p.text_tertiary),
                        );
                    });
                });
                // 旧版 .report-context：账号｜胜负·队列·位置｜英雄｜KDA；无对局上下文时降级为账号+报告范围。
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    context_chip(ui, p, account_name.to_owned(), false);
                    match item.match_context.as_ref() {
                        Some(context) => {
                            context_chip(ui, p, match_meta_text(context), true);
                            if let Some(champion) = champion_text(context) {
                                context_chip(ui, p, champion, true);
                            }
                            if let Some(kda) = kda_text(context) {
                                context_chip(ui, p, kda, true);
                            }
                        }
                        None => context_chip(
                            ui,
                            p,
                            if item.match_id.is_some() {
                                "单局报告".to_owned()
                            } else {
                                "账号报告".to_owned()
                            },
                            false,
                        ),
                    }
                });
            })
            .response
            .interact(Sense::click());
        if response.clicked() {
            state.selected = Some(item.id.clone());
            actions.push(Action::OpenReport(item.id.clone()));
        }
        ui.add_space(12.0);
    }
}

fn filter_chip(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    count: usize,
    active: bool,
) -> egui::Response {
    let fill = if active {
        theme::tint(p.accent, 26)
    } else {
        p.card
    };
    let stroke = if active {
        Stroke::new(1.0, theme::tint(p.accent, 120))
    } else {
        Stroke::new(1.0, p.border)
    };
    let response = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(11, 0))
        .show(ui, |ui| {
            ui.set_min_height(34.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new(label)
                        .font(theme::bold(13.0))
                        .color(if active { p.text } else { p.text_secondary }),
                );
                ui.label(
                    RichText::new(count.to_string())
                        .font(theme::bold(12.0))
                        .color(if active { p.accent } else { p.text_tertiary }),
                );
            });
        })
        .response;
    response.interact(Sense::click())
}

/// 旧版 createdAtLabel：Intl.DateTimeFormat('zh-CN', {year,month,day,hour,minute})
/// 输出如「2026/12/02 01:54」（斜杠分隔）；与 format_local_datetime 的「-」分隔区分。
fn format_report_time(epoch_ms: i64) -> String {
    rp_business::time::format_local_datetime(epoch_ms, 8 * 60).replacen('-', "/", 2)
}

/// 当前账号显示名（旧版 currentSummonerName；隐私模式开启时脱敏）。
fn masked_account_name(snapshot: &rp_core::client::ClientSnapshot) -> String {
    snapshot
        .summoner
        .as_ref()
        .map(|summoner| crate::privacy::mask_display(&summoner.display_name, Some(&summoner.puuid)))
        .unwrap_or_else(|| "当前账号".to_owned())
}

/// 旧版 .report-context 的 chip（24 高/9 内边距/12 号/圆角 4；对局 chip 带描边）。
fn context_chip(ui: &mut Ui, p: &Palette, text: String, bordered: bool) {
    let mut frame = egui::Frame::new()
        .fill(theme::tint(p.text_secondary, 14))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(9, 0));
    if bordered {
        frame = frame.stroke(Stroke::new(1.0, p.border));
    }
    frame.show(ui, |ui| {
        ui.set_min_height(24.0);
        ui.horizontal_centered(|ui| {
            ui.label(
                RichText::new(text)
                    .font(theme::bold(12.0))
                    .color(p.text_secondary),
            );
        });
    });
}

fn format_win(win: Option<bool>) -> &'static str {
    match win {
        Some(true) => "胜利",
        Some(false) => "失败",
        None => "未知胜负",
    }
}

fn format_queue(context: &ReportMatchContext) -> String {
    if let Some(name) = context
        .queue_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        return name.to_owned();
    }
    match context.queue_id {
        Some(420) => "单双排".to_owned(),
        Some(440) => "灵活组排".to_owned(),
        Some(450) => "极地大乱斗".to_owned(),
        Some(id) => format!("队列 {id}"),
        None => "未知模式".to_owned(),
    }
}

fn format_position(position: Option<&str>) -> Option<&'static str> {
    let position = position?.trim().to_ascii_uppercase();
    match position.as_str() {
        "TOP" => Some("上路"),
        "JUNGLE" => Some("打野"),
        "MIDDLE" | "MID" => Some("中路"),
        "BOTTOM" | "BOT" => Some("下路"),
        "UTILITY" | "SUPPORT" => Some("辅助"),
        "" | "INVALID" | "NONE" | "UNKNOWN" => None,
        _ => None,
    }
}

/// 旧版 getPostgameMatchMetaText：胜利/失败 · 队列 · 位置（空项省略）。
fn match_meta_text(context: &ReportMatchContext) -> String {
    let mut parts = vec![format_win(context.win).to_owned(), format_queue(context)];
    if let Some(position) = format_position(context.position.as_deref()) {
        parts.push(position.to_owned());
    }
    parts.join(" · ")
}

fn champion_text(context: &ReportMatchContext) -> Option<String> {
    if let Some(name) = context
        .champion_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        return Some(name.to_owned());
    }
    context
        .champion_id
        .map(crate::champions::display_name)
        .filter(|name| !name.is_empty())
}

/// 旧版 formatPostgameKda：k/d/a（三字段都缺失时不显示，不伪造 0/0/0）。
fn kda_text(context: &ReportMatchContext) -> Option<String> {
    match (context.kills, context.deaths, context.assists) {
        (Some(kills), Some(deaths), Some(assists)) => Some(format!("{kills}/{deaths}/{assists}")),
        _ => None,
    }
}

/// 删除确认对话框（旧版：类型多选 + 全选 + 确认/取消；仅删除所选类型，成功后刷新列表）。
#[allow(deprecated)]
fn delete_dialog(
    ui: &mut Ui,
    p: &Palette,
    state: &mut AiAnalysisUiState,
    actions: &mut Vec<Action>,
) {
    let ctx = ui.ctx().clone();
    let mut close = false;
    let mut confirm = false;
    egui::Area::new(egui::Id::new("ai-delete-dialog"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(&ctx, |ui| {
            egui::Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(22, 18))
                .show(ui, |ui| {
                    ui.set_width(430.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("删除").font(theme::bold(20.0)).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("×").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("此操作会删除你的AI分析记录，请选择你要删除的类型：")
                            .font(theme::font(13.0))
                            .color(p.text_secondary),
                    );
                    ui.add_space(10.0);
                    ui.checkbox(&mut state.delete_coach, "电子教练");
                    ui.checkbox(&mut state.delete_postgame, "赛后分析");
                    ui.checkbox(&mut state.delete_praise, "夸夸机");
                    let all_selected =
                        state.delete_coach && state.delete_postgame && state.delete_praise;
                    let mut select_all = all_selected;
                    if ui.checkbox(&mut select_all, "全选").changed() {
                        state.delete_coach = select_all;
                        state.delete_postgame = select_all;
                        state.delete_praise = select_all;
                    }
                    if let Some(error) = state.delete_error.as_deref() {
                        ui.add_space(6.0);
                        ui.label(RichText::new(error).font(theme::font(12.0)).color(p.error));
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let can_delete =
                            state.delete_coach || state.delete_postgame || state.delete_praise;
                        let confirm_button = egui::Button::new(
                            RichText::new("删除")
                                .font(theme::bold(13.0))
                                .color(Color32::WHITE),
                        )
                        .fill(p.error)
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(88.0, 32.0));
                        if ui.add_enabled(can_delete, confirm_button).clicked() {
                            confirm = true;
                        }
                        if ui
                            .add(
                                egui::Button::new("取消")
                                    .corner_radius(CornerRadius::same(8))
                                    .min_size(Vec2::new(88.0, 32.0)),
                            )
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
        });
    if close {
        state.delete_dialog_open = false;
        state.delete_error = None;
    }
    if confirm {
        let mut kinds: Vec<ReportKind> = Vec::new();
        if state.delete_coach {
            kinds.push(ReportKind::CoachSummary);
        }
        if state.delete_postgame {
            kinds.push(ReportKind::Postgame);
        }
        if state.delete_praise {
            kinds.push(ReportKind::Other);
        }
        match crate::reports::delete_reports_by_kinds(&crate::reports::reports_dir(), &kinds) {
            Ok(_deleted) => {
                state.delete_dialog_open = false;
                state.delete_error = None;
                state.delete_coach = false;
                state.delete_postgame = false;
                state.delete_praise = false;
                actions.push(Action::RefreshReports);
                actions.push(Action::ShowToast("AI 分析记录已删除".to_owned()));
            }
            Err(error) => state.delete_error = Some(format!("删除失败：{error}")),
        }
    }
}

fn delete_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    let response = egui::Frame::new()
        .fill(theme::tint(p.error, 20))
        .stroke(Stroke::new(1.0, theme::tint(p.error, 130)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 0))
        .show(ui, |ui| {
            ui.set_min_height(34.0);
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new("删除").font(theme::bold(13.0)).color(p.error));
            });
        })
        .response;
    response.interact(Sense::click())
}

fn kind_pill(ui: &mut Ui, p: &Palette, label: &str) {
    egui::Frame::new()
        .fill(theme::tint(p.accent, 20))
        .stroke(Stroke::new(1.0, theme::tint(p.accent, 50)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(9, 0))
        .show(ui, |ui| {
            ui.set_min_height(24.0);
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new(label).font(theme::bold(12.0)).color(p.accent));
            });
        });
}

fn kind_label(kind: ReportKind) -> &'static str {
    match kind {
        ReportKind::Pregame => "赛前分析",
        ReportKind::Postgame => "赛后复盘",
        ReportKind::CoachSummary => "电子教练",
        ReportKind::Other => "夸夸机",
    }
}
