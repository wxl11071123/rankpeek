//! 旧版 UI 素材：PNG 解码为 egui 纹理（侧栏 logo / 导航图标 / 公告铃铛）。
//!
//! 素材来自旧版 RP 1.6.1 安装包（AGPL-3.0-or-later，署名见 assets/ATTRIBUTION.md）；
//! 导航 SVG 已用 3x 离屏渲染成 PNG（白色描边），界面用 tint 上色。

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

/// 导航图标（与旧版顺序一致：首页/对战信息/战绩查询/我的战绩/AI 分析/海斗/设置）。
const NAV_ICONS: [(&str, &[u8]); 7] = [
    (
        "home",
        include_bytes!("../assets/old-ui/nav-icons/home@3x.png"),
    ),
    (
        "gaming",
        include_bytes!("../assets/old-ui/nav-icons/gaming@3x.png"),
    ),
    (
        "summoner",
        include_bytes!("../assets/old-ui/nav-icons/summoner@3x.png"),
    ),
    (
        "match-history",
        include_bytes!("../assets/old-ui/nav-icons/match-history@3x.png"),
    ),
    (
        "ai-analysis",
        include_bytes!("../assets/old-ui/nav-icons/ai-analysis@3x.png"),
    ),
    (
        "hextech",
        include_bytes!("../assets/old-ui/nav-icons/hextech@3x.png"),
    ),
    (
        "settings",
        include_bytes!("../assets/old-ui/nav-icons/settings@3x.png"),
    ),
];

/// 段位图标（旧版 rank/*.png，顺序与 tier 名称一致）。
const RANK_ICONS: [(&str, &[u8]); 11] = [
    ("IRON", include_bytes!("../assets/old-ui/rank/iron.png")),
    ("BRONZE", include_bytes!("../assets/old-ui/rank/bronze.png")),
    ("SILVER", include_bytes!("../assets/old-ui/rank/silver.png")),
    ("GOLD", include_bytes!("../assets/old-ui/rank/gold.png")),
    (
        "PLATINUM",
        include_bytes!("../assets/old-ui/rank/platinum.png"),
    ),
    (
        "EMERALD",
        include_bytes!("../assets/old-ui/rank/emerald.png"),
    ),
    (
        "DIAMOND",
        include_bytes!("../assets/old-ui/rank/diamond.png"),
    ),
    ("MASTER", include_bytes!("../assets/old-ui/rank/master.png")),
    (
        "GRANDMASTER",
        include_bytes!("../assets/old-ui/rank/grandmaster.png"),
    ),
    (
        "CHALLENGER",
        include_bytes!("../assets/old-ui/rank/challenger.png"),
    ),
    (
        "UNRANKED",
        include_bytes!("../assets/old-ui/rank/unranked.png"),
    ),
];

/// 界面素材纹理集。
pub struct UiAssets {
    /// 侧栏品牌 logo（36×36 显示，圆角 8）。
    pub logo: TextureHandle,
    /// 7 个导航图标（白色，使用时按状态 tint）。
    pub nav_icons: [TextureHandle; 7],
    /// 标题栏公告铃铛。
    pub bell: TextureHandle,
    /// 段位图标（IRON..CHALLENGER, UNRANKED）。
    pub rank_icons: [TextureHandle; 11],
    /// 支付宝赞赏二维码。
    pub qr_alipay: TextureHandle,
    /// 微信赞赏二维码。
    pub qr_wechat: TextureHandle,
    /// 关于卡深色艺术字。
    pub about_art_dark: TextureHandle,
    /// 关于卡浅色艺术字。
    pub about_art_light: TextureHandle,
}

impl UiAssets {
    /// 加载全部纹理（解码失败时退化为透明 1×1，不阻塞启动）。
    pub fn load(ctx: &egui::Context) -> Self {
        let logo = ctx.load_texture(
            "rp-ui/sidebar-logo",
            decode_png(include_bytes!("../assets/old-ui/brand/sidebar-logo.png")),
            TextureOptions::LINEAR,
        );
        let nav_icons = NAV_ICONS.map(|(name, bytes)| {
            ctx.load_texture(
                format!("rp-ui/nav-{name}"),
                decode_png(bytes),
                TextureOptions::LINEAR,
            )
        });
        let bell = ctx.load_texture(
            "rp-ui/bell",
            decode_png(include_bytes!("../assets/old-ui/nav-icons/bell@3x.png")),
            TextureOptions::LINEAR,
        );
        let rank_icons = RANK_ICONS.map(|(name, bytes)| {
            ctx.load_texture(
                format!("rp-ui/rank-{name}"),
                decode_png(bytes),
                TextureOptions::LINEAR,
            )
        });
        let qr_alipay = ctx.load_texture(
            "rp-ui/qr-alipay",
            decode_png(include_bytes!("../assets/old-ui/brand/alipay-qr.png")),
            TextureOptions::LINEAR,
        );
        let qr_wechat = ctx.load_texture(
            "rp-ui/qr-wechat",
            decode_png(include_bytes!("../assets/old-ui/brand/wechat-qr.png")),
            TextureOptions::LINEAR,
        );
        let about_art_dark = ctx.load_texture(
            "rp-ui/about-art-dark",
            decode_png(include_bytes!(
                "../assets/old-ui/brand/rankpeek-eye-white.png"
            )),
            TextureOptions::LINEAR,
        );
        let about_art_light = ctx.load_texture(
            "rp-ui/about-art-light",
            decode_png(include_bytes!(
                "../assets/old-ui/brand/rankpeek-eye-black.png"
            )),
            TextureOptions::LINEAR,
        );
        Self {
            logo,
            nav_icons,
            bell,
            rank_icons,
            qr_alipay,
            qr_wechat,
            about_art_dark,
            about_art_light,
        }
    }

    /// 按 tier 名称取段位图标；未知/未定级返回 unranked。
    pub fn rank_icon(&self, tier: &str) -> &TextureHandle {
        let tier = tier.trim().to_ascii_uppercase();
        let index = RANK_ICONS
            .iter()
            .position(|(name, _)| *name == tier)
            .unwrap_or(RANK_ICONS.len() - 1);
        &self.rank_icons[index]
    }

    /// 按导航顺序取图标纹理。
    pub fn nav_icon(&self, index: usize) -> &TextureHandle {
        &self.nav_icons[index.min(self.nav_icons.len() - 1)]
    }
}

/// 解 PNG 为 egui 的 RGBA 图像；失败返回 1×1 透明图（素材在仓库内，正常不会失败）。
fn decode_png(bytes: &[u8]) -> ColorImage {
    match try_decode_png(bytes) {
        Ok(image) => image,
        Err(_) => ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]),
    }
}

fn try_decode_png(bytes: &[u8]) -> Result<ColorImage, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| "png too large".to_owned())?;
    let mut buffer = vec![0u8; size];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|error| error.to_string())?;
    let pixels = (info.width as usize) * (info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            let mut out = buffer[..pixels * 4].to_vec();
            out.chunks_exact_mut(4).for_each(|px| {
                let alpha = px[3] as u16;
                px[0] = (px[0] as u16 * alpha / 255) as u8;
                px[1] = (px[1] as u16 * alpha / 255) as u8;
                px[2] = (px[2] as u16 * alpha / 255) as u8;
            });
            out
        }
        png::ColorType::Rgb => buffer[..pixels * 3]
            .chunks_exact(3)
            .flat_map(|px| [px[0], px[1], px[2], 0xff])
            .collect(),
        png::ColorType::GrayscaleAlpha => buffer[..pixels * 2]
            .chunks_exact(2)
            .flat_map(|px| [px[0], px[0], px[0], px[1]])
            .collect(),
        png::ColorType::Grayscale => buffer[..pixels]
            .iter()
            .flat_map(|&value| [value, value, value, 0xff])
            .collect(),
        png::ColorType::Indexed => {
            return Err("indexed PNG not supported".to_owned());
        }
    };
    Ok(ColorImage::from_rgba_unmultiplied(
        [info.width as usize, info.height as usize],
        &rgba,
    ))
}

/// 解码 LCU 头像（JPEG，也兼容 PNG）为 egui 图像；失败返回 None。
pub fn decode_avatar(bytes: &[u8]) -> Option<egui::ColorImage> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    Some(ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        image.as_raw(),
    ))
}
