//! 主题 token 与字体（对齐旧版 RP 1.6.1 的 main.css，系统字体回退）。
//!
//! 旧版未随包字体：拉丁实际回退 Segoe UI，中文微软雅黑；本模块从系统字体目录加载
//! segoeui / segoeuib / msyh / msyhbd（TTC 用 index 0），注册 regular / bold / mono 字族。
//! 深/浅色 token 取自旧版 main.css 的 CSS 变量；旧版无应用级缩放，只使用系统 DPI。

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    RichText, Stroke, Vec2,
};

/// 主题选择（旧版深色/浅色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeChoice {
    /// 深色（旧版默认）。
    #[default]
    Dark,
    /// 浅色。
    Light,
}

impl ThemeChoice {
    /// 持久化代码。
    pub fn code(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// 从持久化代码解析（旧版 system 按默认深色处理）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "dark" | "system" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }
}

/// 旧版设计 token 调色板。
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub elevated: Color32,
    pub hover: Color32,
    pub active: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub text_tertiary: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub gold: Color32,
    pub nav_icon: Color32,
    pub nav_icon_hover: Color32,
    pub nav_icon_active: Color32,
    pub success: Color32,
    pub success_bg: Color32,
    pub warning: Color32,
    pub warning_bg: Color32,
    pub error: Color32,
    pub error_bg: Color32,
    pub disconnected: Color32,
    pub reconnecting: Color32,
}

/// 深色 token。
pub fn dark_palette() -> Palette {
    Palette {
        bg: Color32::from_rgb(0x00, 0x00, 0x00),
        panel: Color32::from_rgb(0x1d, 0x1d, 0x1f),
        card: Color32::from_rgb(0x1d, 0x1d, 0x1f),
        elevated: Color32::from_rgb(0x27, 0x27, 0x29),
        hover: Color32::from_rgb(0x2a, 0x2a, 0x2d),
        active: Color32::from_rgb(0x33, 0x33, 0x36),
        // 旧版卡片描边实测为实色 #343436（黑底上叠加 10% 白的效果），用实色避免边缘混黑。
        border: Color32::from_rgb(0x34, 0x34, 0x36),
        border_subtle: Color32::from_rgba_unmultiplied(255, 255, 255, 15),
        text: Color32::from_rgb(0xf5, 0xf5, 0xf7),
        text_secondary: Color32::from_rgba_unmultiplied(255, 255, 255, 204),
        text_tertiary: Color32::from_rgba_unmultiplied(255, 255, 255, 122),
        accent: Color32::from_rgb(0x29, 0x97, 0xff),
        accent_hover: Color32::from_rgb(0x5e, 0xb5, 0xff),
        gold: Color32::from_rgb(0xd4, 0xa7, 0x2c),
        nav_icon: Color32::from_rgb(0xd8, 0xb9, 0x78),
        nav_icon_hover: Color32::from_rgb(0x8b, 0xd7, 0xe8),
        nav_icon_active: Color32::from_rgb(0x10, 0x2a, 0x3d),
        success: Color32::from_rgb(0x30, 0xd1, 0x58),
        success_bg: Color32::from_rgba_unmultiplied(48, 209, 88, 38),
        warning: Color32::from_rgb(0xff, 0x9f, 0x0a),
        warning_bg: Color32::from_rgba_unmultiplied(255, 159, 10, 38),
        error: Color32::from_rgb(0xff, 0x45, 0x3a),
        error_bg: Color32::from_rgba_unmultiplied(255, 69, 58, 38),
        disconnected: Color32::from_rgba_unmultiplied(255, 255, 255, 122),
        reconnecting: Color32::from_rgb(0xff, 0x9f, 0x0a),
    }
}

/// 浅色 token。
pub fn light_palette() -> Palette {
    Palette {
        bg: Color32::from_rgb(0xf5, 0xf5, 0xf7),
        panel: Color32::from_rgb(0xff, 0xff, 0xff),
        card: Color32::from_rgb(0xff, 0xff, 0xff),
        elevated: Color32::from_rgb(0xfa, 0xfa, 0xfc),
        hover: Color32::from_rgb(0xed, 0xed, 0xf2),
        active: Color32::from_rgb(0xe5, 0xe5, 0xea),
        border: Color32::from_rgb(0xf0, 0xf0, 0xf0),
        border_subtle: Color32::from_rgba_unmultiplied(0, 0, 0, 15),
        text: Color32::from_rgb(0x1d, 0x1d, 0x1f),
        text_secondary: Color32::from_rgba_unmultiplied(0, 0, 0, 204),
        text_tertiary: Color32::from_rgba_unmultiplied(0, 0, 0, 122),
        accent: Color32::from_rgb(0x00, 0x71, 0xe3),
        accent_hover: Color32::from_rgb(0x29, 0x97, 0xff),
        gold: Color32::from_rgb(0xa6, 0x85, 0x20),
        nav_icon: Color32::from_rgb(0x31, 0x5f, 0x7f),
        nav_icon_hover: Color32::from_rgb(0x9a, 0x6b, 0x1f),
        nav_icon_active: Color32::from_rgb(0x09, 0x22, 0x38),
        success: Color32::from_rgb(0x28, 0xa7, 0x45),
        success_bg: Color32::from_rgba_unmultiplied(40, 167, 69, 26),
        warning: Color32::from_rgb(0xd6, 0x89, 0x10),
        warning_bg: Color32::from_rgba_unmultiplied(214, 137, 16, 26),
        error: Color32::from_rgb(0xc0, 0x39, 0x2b),
        error_bg: Color32::from_rgba_unmultiplied(192, 57, 43, 26),
        disconnected: Color32::from_rgba_unmultiplied(0, 0, 0, 122),
        reconnecting: Color32::from_rgb(0xd6, 0x89, 0x10),
    }
}

/// 取调色板。
pub fn palette_for(theme: ThemeChoice) -> Palette {
    match theme {
        ThemeChoice::Dark => dark_palette(),
        ThemeChoice::Light => light_palette(),
    }
}

/// 粗体字族名。
pub const BOLD_FAMILY: &str = "rp-bold";
/// 超粗字族名（旧 SVG 轴标签 font-weight 800 的等价字重）。
pub const BLACK_FAMILY: &str = "rp-black";
/// 旧版衬线字体族（Windows Chromium 回退宋体 SimSun）。
pub const SERIF_FAMILY: &str = "rp-serif";
/// 拉丁衬线段落（旧 rank-division 用 Times New Roman）。
pub const SERIF_LATIN_FAMILY: &str = "rp-serif-latin";

/// 常规 FontId。
pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// 粗体 FontId。
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(BOLD_FAMILY)))
}

/// 超粗 FontId（旧 SVG 轴标签 font-weight 800，Chromium 合成粗体宽度）。
pub fn black(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(BLACK_FAMILY)))
}

/// 衬线 FontId（中文宋体优先，旧 record-title / 抽签 slot）。
pub fn serif(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(SERIF_FAMILY)))
}

/// 拉丁衬线 FontId（旧 rank-division 的 Times New Roman）。
pub fn serif_latin(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(SERIF_LATIN_FAMILY)))
}

/// 等宽 FontId。
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// 安装系统字体（Segoe UI / 微软雅黑 / Consolas / Segoe UI Symbol）。
pub fn install_fonts(ctx: &egui::Context) {
    let mut definitions = FontDefinitions::default();
    let mut regular: Vec<String> = Vec::new();
    let mut bold: Vec<String> = Vec::new();
    let mut mono: Vec<String> = Vec::new();
    add_font(&mut definitions, "rp-segoe", "segoeui.ttf", &mut regular);
    add_font(&mut definitions, "rp-segoe-bold", "segoeuib.ttf", &mut bold);
    add_font(&mut definitions, "rp-msyh", "msyh.ttc", &mut regular);
    // 产品默认与旧版一致：加载 16.9MB 的 msyhbd 中文粗体（egui 不做合成粗体）；
    // RANKPEEK_FONT_MODE=light 作为省内存调试选项（中文粗体回退 msyh 常规）。
    let light_fonts = std::env::var("RANKPEEK_FONT_MODE")
        .map(|mode| mode == "light")
        .unwrap_or(false);
    if !light_fonts {
        add_font(&mut definitions, "rp-msyh-bold", "msyhbd.ttc", &mut bold);
    }
    // 旧版 serif：宋体（TTC index 0）+ Times New Roman（rank-division）。
    add_font_indexed(
        &mut definitions,
        "rp-simsun",
        "simsun.ttc",
        0,
        &mut Vec::new(),
    );
    add_font(&mut definitions, "rp-times", "times.ttf", &mut Vec::new());
    // 旧图表轴标签 font-weight:800（Chromium 合成粗体）；Segoe UI Black 提供等价宽度。
    add_font(
        &mut definitions,
        "rp-segoe-black",
        "seguibl.ttf",
        &mut Vec::new(),
    );
    add_font(&mut definitions, "rp-consola", "consola.ttf", &mut mono);
    add_font(&mut definitions, "rp-symbol", "seguisym.ttf", &mut regular);
    if regular.is_empty() {
        return;
    }
    // 把符号字体也挂到粗体/等宽末尾，避免缺字。
    if let Some(last) = regular.last() {
        bold.push(last.clone());
        mono.push(last.clone());
    }
    definitions
        .families
        .insert(FontFamily::Proportional, regular.clone());
    definitions.families.insert(
        FontFamily::Name(Arc::from(BOLD_FAMILY)),
        if bold.is_empty() {
            regular.clone()
        } else {
            bold.clone()
        },
    );
    // serif 字体族：中文宋体优先；拉丁族 Times 优先。
    let mut serif_names: Vec<String> = Vec::new();
    let mut serif_latin_names: Vec<String> = Vec::new();
    if definitions.font_data.contains_key("rp-times") {
        serif_latin_names.push("rp-times".to_owned());
    }
    if definitions.font_data.contains_key("rp-simsun") {
        serif_names.push("rp-simsun".to_owned());
        serif_latin_names.push("rp-simsun".to_owned());
    }
    if definitions.font_data.contains_key("rp-times") {
        serif_names.push("rp-times".to_owned());
    }
    for name in &regular {
        if !serif_names.contains(name) {
            serif_names.push(name.clone());
        }
        if !serif_latin_names.contains(name) {
            serif_latin_names.push(name.clone());
        }
    }
    definitions
        .families
        .insert(FontFamily::Name(Arc::from(SERIF_FAMILY)), serif_names);
    definitions.families.insert(
        FontFamily::Name(Arc::from(SERIF_LATIN_FAMILY)),
        serif_latin_names,
    );
    // 超粗族：Segoe UI Black + 粗体/常规兜底。
    let mut black_names: Vec<String> = Vec::new();
    if definitions.font_data.contains_key("rp-segoe-black") {
        black_names.push("rp-segoe-black".to_owned());
    }
    for name in &bold {
        if !black_names.contains(name) {
            black_names.push(name.clone());
        }
    }
    for name in &regular {
        if !black_names.contains(name) {
            black_names.push(name.clone());
        }
    }
    definitions
        .families
        .insert(FontFamily::Name(Arc::from(BLACK_FAMILY)), black_names);
    definitions.families.insert(
        FontFamily::Monospace,
        if mono.is_empty() { regular } else { mono },
    );
    ctx.set_fonts(definitions);
}

fn add_font(definitions: &mut FontDefinitions, name: &str, file: &str, family: &mut Vec<String>) {
    if let Some(bytes) = read_system_font(file) {
        definitions
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        family.push(name.to_owned());
    }
}

fn add_font_indexed(
    definitions: &mut FontDefinitions,
    name: &str,
    file: &str,
    index: u32,
    family: &mut Vec<String>,
) {
    if let Some(bytes) = read_system_font(file) {
        definitions.font_data.insert(
            name.to_owned(),
            Arc::new(FontData::from_blob(Arc::new(bytes), index)),
        );
        family.push(name.to_owned());
    }
}

fn read_system_font(file: &str) -> Option<Vec<u8>> {
    let root = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"));
    std::fs::read(root.join("Fonts").join(file)).ok()
}

/// 安装字体 + 全局样式（启动时调用一次）。
pub fn install(ctx: &egui::Context, theme: ThemeChoice) {
    install_fonts(ctx);
    apply(ctx, theme);
}

/// 应用主题（切换深浅色时调用）。
pub fn apply(ctx: &egui::Context, theme: ThemeChoice) {
    let p = palette_for(theme);
    ctx.all_styles_mut(|style| {
        let mut visuals = match theme {
            ThemeChoice::Dark => egui::Visuals::dark(),
            ThemeChoice::Light => egui::Visuals::light(),
        };
        visuals.panel_fill = p.panel;
        // 旧版滚动容器无边缘渐隐；关闭 egui ScrollArea fade，避免首页底部 20px 渐变。
        style.spacing.scroll.fade.strength = 0.0;
        style.spacing.scroll.fade.size = 0.0;
        visuals.window_fill = p.card;
        visuals.extreme_bg_color = p.elevated;
        visuals.faint_bg_color = p.elevated;
        visuals.selection.bg_fill = p.accent;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.noninteractive.bg_fill = p.card;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        visuals.widgets.inactive.bg_fill = p.card;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_secondary);
        visuals.widgets.hovered.bg_fill = p.hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
        visuals.widgets.active.bg_fill = p.active;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
        visuals.widgets.open.bg_fill = p.elevated;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.border);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
        visuals.window_corner_radius = CornerRadius::same(12);
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.text_styles.insert(
            egui::TextStyle::Body,
            FontId::new(14.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        );
    });
}
/// 旧版卡片样式：圆角 12、1px 边框、padding 18×20。
pub fn card_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(20, 18))
}

/// 画一张自定义内边距的卡片（保留 hover 径向泛光）。
pub fn card_with_margin(
    ui: &mut egui::Ui,
    p: &Palette,
    margin: Margin,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let response = card_frame(p).inner_margin(margin).show(ui, add_contents);
    if response.response.hovered() {
        let rect = response.response.rect;
        for (expand, alpha) in [(2.0, 30), (5.0, 16), (9.0, 8)] {
            ui.painter().rect_stroke(
                rect.expand(expand),
                CornerRadius::same(12),
                Stroke::new(1.0, tint(p.accent, alpha)),
                egui::StrokeKind::Outside,
            );
        }
    }
    response.response
}

/// 画一张卡片。
pub fn card(
    ui: &mut egui::Ui,
    p: &Palette,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let response = card_frame(p).show(ui, add_contents);
    // 旧版 hover 为径向泛光：用三层外扩描边近似（仅 hovered 时绘制，静态无额外重绘）。
    if response.response.hovered() {
        let rect = response.response.rect;
        for (expand, alpha) in [(2.0, 30), (5.0, 16), (9.0, 8)] {
            ui.painter().rect_stroke(
                rect.expand(expand),
                CornerRadius::same(12),
                Stroke::new(1.0, tint(p.accent, alpha)),
                egui::StrokeKind::Outside,
            );
        }
    }
    response.response
}

/// 在 base 上按 alpha 混合 accent（0-255，用于队伍/胜负 tint）。
pub fn blend(base: Color32, accent: Color32, alpha: u8) -> Color32 {
    let alpha = u16::from(alpha);
    let mix = |a: u8, b: u8| -> u8 {
        ((u16::from(a) * (255 - alpha) + u16::from(b) * alpha) / 255) as u8
    };
    Color32::from_rgb(
        mix(base.r(), accent.r()),
        mix(base.g(), accent.g()),
        mix(base.b(), accent.b()),
    )
}

/// 叠加透明度。
pub fn tint(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// 旧版主按钮：42 高、圆角 10、15px 粗体。
pub fn primary_button(
    text: impl Into<String>,
    p: &Palette,
    enabled: bool,
) -> egui::Button<'static> {
    let color = if enabled { p.text } else { tint(p.text, 130) };
    egui::Button::new(RichText::new(text.into()).font(bold(15.0)).color(color))
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .min_size(Vec2::new(0.0, 42.0))
}

/// 次级按钮（tab/下拉等）。
pub fn ghost_button(text: impl Into<String>, p: &Palette, active: bool) -> egui::Button<'static> {
    let fill = if active {
        p.accent
    } else {
        Color32::TRANSPARENT
    };
    let color = if active {
        Color32::WHITE
    } else {
        p.text_secondary
    };
    egui::Button::new(RichText::new(text.into()).font(bold(14.0)).color(color))
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 34.0))
}

/// 圆角 pill 容器。
pub fn pill_frame(fill: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(10, 3))
}
