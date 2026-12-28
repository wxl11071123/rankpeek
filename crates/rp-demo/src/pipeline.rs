//! 抓帧几何 -> canonical 标题条裁剪 -> rp-ocr 识别 -> combo 推荐。
//!
//! 几何公式与旧版 `shared/captureGeom.ts`（及 rp-ocr `SlotLayout::canonical_title_strip`）
//! 一致：以屏幕高度 1080 为基准缩放、水平居中；三卡槽宽 250/249/250、标题条 978x43，
//! 四卡标题条 1354x43；局内标题条裁掉顶部 22 行（canonical 像素），闸门参考高度仍为 65。

use std::path::Path;

use rp_core::capture::ScreenRegion;
use rp_core::recognize::RecognitionResult;
use rp_core::recommend::RecommendationList;
use rp_ocr::combo::{ComboSnapshot, ItemRecommendation};
use rp_ocr::ocr::frame::{RgbaFrame, SlotLayout};
use rp_ocr::Recognizer;

/// 1080p 标定下的三槽边界（相对屏幕中心，canonical 像素）。
const SLOT_BOUNDARY_OFFSETS_1080: [f64; 6] = [-488.0, -238.0, -119.0, 130.4, 240.2, 490.0];
/// 四卡标题中心偏移（2560x1440 实机归一后，canonical 像素）。
const FOUR_CARD_CENTERS_1080: [f64; 4] = [-552.0, -184.0, 184.0, 552.0];
/// 局内标题条裁掉顶部 22 行（canonical 像素）。
const TITLE_TOP_CROP_CANONICAL: f64 = 22.0;
/// 闸门参考高度（1080p 标定）。
const GATE_REFERENCE_HEIGHT_1080: u32 = 65;

/// 标题条几何（帧内坐标，物理像素）。
#[derive(Debug, Clone)]
pub struct StripGeometry {
    /// 整条标题条在帧内的区域。
    pub region: ScreenRegion,
    /// 每个卡位在标题条内的 x 区间（局部坐标）。
    pub regions: Vec<(u32, u32)>,
    /// 闸门 relBand 的分母（未裁剪的卡位标定高度，按帧缩放）。
    pub gate_reference_height: u32,
}

/// 按帧尺寸与卡位数计算 canonical 标题条几何（旧版 geomForScreen + geomForTitleCapture 等价）。
///
/// 返回 `None` 表示帧太小/参数非法。
#[must_use]
pub fn canonical_strip_geometry(
    frame_width: u32,
    frame_height: u32,
    cards: u8,
) -> Option<StripGeometry> {
    if cards != 3 && cards != 4 {
        return None;
    }
    if frame_width < 200 || frame_height < 60 {
        return None;
    }
    let scale = f64::from(frame_height) / 1080.0;
    let bounds: Vec<i32> = SLOT_BOUNDARY_OFFSETS_1080
        .iter()
        .map(|offset| (f64::from(frame_width) / 2.0 + offset * scale).round() as i32)
        .collect();
    let strip_x = bounds[0];
    let strip_right = (bounds[0] + 8).max(bounds[5]);
    let strip_width = strip_right - strip_x;
    let strip_y = (0.370 * f64::from(frame_height)).round() as i32;
    let strip_h = ((0.060 * f64::from(frame_height)).round() as i32).max(8);
    let title_top = (TITLE_TOP_CROP_CANONICAL * scale).round() as i32;
    let title_y = strip_y + title_top;
    let title_h = (strip_h - title_top).max(4);

    let (raw_x, raw_width, regions, raw_y, raw_h) = if cards == 4 {
        let lefts: Vec<i32> = FOUR_CARD_CENTERS_1080
            .iter()
            .map(|offset| {
                (f64::from(frame_width) / 2.0 + offset * scale - 125.0 * scale).round() as i32
            })
            .collect();
        let slot_width = (250.0 * scale).round() as i32;
        let x = lefts[0];
        let width = lefts[3] + slot_width - x;
        let regions = lefts
            .iter()
            .map(|left| {
                let x0 = (left - x).max(0);
                let x1 = (left - x + slot_width).max(x0);
                (x0 as u32, x1 as u32)
            })
            .collect();
        (x, width, regions, title_y, title_h)
    } else {
        let to_local = |left: i32, right: i32| -> (u32, u32) {
            let l = (left - strip_x).clamp(0, strip_width);
            let r = (right - strip_x).clamp(l, strip_width);
            (l as u32, r as u32)
        };
        let regions = vec![
            to_local(bounds[0], bounds[1]),
            to_local(bounds[2], bounds[3]),
            to_local(bounds[4], bounds[5]),
        ];
        (strip_x, strip_width, regions, title_y, title_h)
    };

    // 夹紧到帧内（窗口小于 canonical 几何时避免越界）。
    let x = raw_x.max(0).min(frame_width as i32 - 1);
    let y = raw_y.max(0).min(frame_height as i32 - 1);
    let width = raw_width.min(frame_width as i32 - x).max(0) as u32;
    let height = raw_h.min(frame_height as i32 - y).max(0) as u32;
    if width < 16 || height < 4 {
        return None;
    }
    Some(StripGeometry {
        region: ScreenRegion::new(x, y, width, height),
        regions,
        gate_reference_height: strip_h.max(8) as u32,
    })
}

/// 从 RGBA 帧裁出一个区域（紧密 RGBA8，行优先）。
pub fn crop_frame(
    frame: &RgbaFrame,
    region: ScreenRegion,
    gate_reference_height: u32,
) -> Result<RgbaFrame, String> {
    let x = region.x.max(0) as u32;
    let y = region.y.max(0) as u32;
    if x + region.width > frame.width || y + region.height > frame.height {
        return Err(format!(
            "裁剪区域 {:?} 超出帧 {}x{}",
            region, frame.width, frame.height
        ));
    }
    let mut pixels = Vec::with_capacity((region.width * region.height * 4) as usize);
    for row in 0..region.height {
        let start = (((y + row) * frame.width + x) * 4) as usize;
        let end = start + (region.width * 4) as usize;
        pixels.extend_from_slice(&frame.pixels[start..end]);
    }
    RgbaFrame::with_metadata(
        region.width,
        region.height,
        pixels,
        Some(gate_reference_height),
        frame.captured_at_unix_ms,
    )
    .map_err(|err| format!("裁剪帧失败：{err}"))
}

/// 标题条输入（高度很小、宽高比很大）判定。
fn is_title_strip_like(width: u32, height: u32) -> bool {
    height > 0 && height <= 120 && width >= 400 && width / height >= 8
}

/// 为标题条帧选择布局：978/1354 canonical 宽度直接用 canonical 布局；
/// 其它宽度按等宽切分；接近 canonical 宽高比的缩放条按比例缩放 canonical 布局。
fn layout_for_strip(
    width: u32,
    height: u32,
    cards: u8,
) -> Result<(SlotLayout, &'static str), String> {
    let canonical = SlotLayout::canonical_title_strip(1920, cards)
        .map_err(|err| format!("canonical 布局失败：{err}"))?;
    if width == canonical.1.width && height == canonical.1.height {
        return Ok((canonical.0, "canonical-1080p"));
    }
    let expected_ratio = f64::from(canonical.1.width) / f64::from(canonical.1.height);
    let ratio = f64::from(width) / f64::from(height);
    if (ratio - expected_ratio).abs() <= 0.8 {
        // 缩放后的标题条：按宽度比例缩放卡位区间与闸门参考高度。
        let scale = f64::from(width) / f64::from(canonical.1.width);
        let regions: Vec<(u32, u32)> = canonical
            .0
            .x_ranges
            .iter()
            .map(|(x0, x1)| {
                (
                    (f64::from(*x0) * scale).round() as u32,
                    (f64::from(*x1) * scale).round() as u32,
                )
            })
            .collect();
        let gate = (f64::from(GATE_REFERENCE_HEIGHT_1080) * scale).round() as u32;
        let layout = SlotLayout::from_x_ranges(regions, gate.max(1))
            .map_err(|err| format!("缩放 canonical 布局失败：{err}"))?;
        return Ok((layout, "canonical-scaled"));
    }
    let layout = SlotLayout::equal(width, cards, GATE_REFERENCE_HEIGHT_1080)
        .map_err(|err| format!("等宽布局失败：{err}"))?;
    Ok((layout, "equal"))
}

/// 一帧的分析结果。
#[derive(Debug, Clone)]
pub struct StripInfo {
    pub kind: &'static str,
    pub width: u32,
    pub height: u32,
    pub cards: u8,
    pub strip_region: Option<ScreenRegion>,
    pub layout: &'static str,
}

#[derive(Clone)]
pub struct Analyzed {
    pub recognition: RecognitionResult,
    pub info: StripInfo,
}

/// 分析一帧：标题条输入直接识别；整帧输入按 canonical 几何裁标题条后识别。
pub fn analyze_frame(model_dir: &Path, frame: RgbaFrame, cards: u8) -> Result<Analyzed, String> {
    if is_title_strip_like(frame.width, frame.height) {
        let (layout, layout_desc) = layout_for_strip(frame.width, frame.height, cards)?;
        let recognition = recognize(model_dir, layout, &frame)?;
        return Ok(Analyzed {
            recognition,
            info: StripInfo {
                kind: "title-strip",
                width: frame.width,
                height: frame.height,
                cards,
                strip_region: None,
                layout: layout_desc,
            },
        });
    }
    let geometry = canonical_strip_geometry(frame.width, frame.height, cards).ok_or_else(|| {
        format!(
            "帧 {}x{} 太小，无法计算 canonical 标题条几何",
            frame.width, frame.height
        )
    })?;
    let strip = crop_frame(&frame, geometry.region, geometry.gate_reference_height)?;
    let layout =
        SlotLayout::from_x_ranges(geometry.regions.clone(), geometry.gate_reference_height)
            .map_err(|err| format!("标题条布局失败：{err}"))?;
    let recognition = recognize(model_dir, layout, &strip)?;
    Ok(Analyzed {
        recognition,
        info: StripInfo {
            kind: "full-frame-crop",
            width: strip.width,
            height: strip.height,
            cards,
            strip_region: Some(geometry.region),
            layout: "canonical(scaled)",
        },
    })
}

fn recognize(
    model_dir: &Path,
    layout: SlotLayout,
    frame: &RgbaFrame,
) -> Result<RecognitionResult, String> {
    let recognizer =
        Recognizer::load(model_dir, layout).map_err(|err| format!("加载识别模型失败：{err}"))?;
    recognizer
        .try_recognize(frame)
        .map_err(|err| format!("识别失败：{err}"))
}

/// 推荐结果。
pub struct RecommendationOutcome {
    pub list: Option<RecommendationList>,
    pub items: Vec<ItemRecommendation>,
    pub champion: Option<u32>,
    pub note: String,
}

/// 加载 combo 快照；文件不存在返回 `Ok(None)`（demo 仍输出识别结果）。
pub fn load_combo(path: &Path) -> Result<Option<ComboSnapshot>, String> {
    if !path.exists() {
        return Ok(None);
    }
    ComboSnapshot::load(path)
        .map(Some)
        .map_err(|err| format!("combo 快照加载失败：{err}"))
}

/// 用识别出的强化名 + augmentId 作为候选，按 combo 收缩估计排序，并给出装备推荐。
#[must_use]
pub fn build_recommendations(
    combo: Option<&ComboSnapshot>,
    recognition: &RecognitionResult,
    champion_override: Option<u32>,
    picked: &[u32],
) -> RecommendationOutcome {
    let Some(combo) = combo else {
        return RecommendationOutcome {
            list: None,
            items: Vec::new(),
            champion: champion_override,
            note: "combo 快照不存在，已跳过推荐（见 docs/research/ocr-pipeline.md `8）".to_string(),
        };
    };
    let offered: Vec<(u32, String)> = recognition
        .cards
        .iter()
        .filter_map(|card| {
            let id = card.augment_id.as_deref()?.parse::<u32>().ok()?;
            Some((
                id,
                card.name.clone().unwrap_or_else(|| format!("augment-{id}")),
            ))
        })
        .collect();
    if offered.is_empty() {
        return RecommendationOutcome {
            list: None,
            items: Vec::new(),
            champion: champion_override,
            note: "未识别到强化卡牌，跳过 combo 推荐".to_string(),
        };
    }
    let champion = champion_override.or_else(|| combo.champion_ids().first().copied());
    let Some(champion) = champion else {
        return RecommendationOutcome {
            list: None,
            items: Vec::new(),
            champion: None,
            note: "combo 快照里没有英雄，已跳过推荐".to_string(),
        };
    };
    let list = combo.recommendation_list(champion, picked, &offered);
    let items = combo.recommend_items_default(champion, picked, 6);
    let note = format!(
        "combo 快照：{} 个英雄 / patch={}",
        combo.champion_ids().len(),
        combo.latest_patch().unwrap_or_else(|| "-".to_string())
    );
    RecommendationOutcome {
        list: Some(list),
        items,
        champion: Some(champion),
        note,
    }
}
