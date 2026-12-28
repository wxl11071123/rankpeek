//! 识别输入帧与卡位切分（对应旧版 shared/captureGeom.ts + pipeline.SlotImage）。
//!
//! 工位4（抓屏）把标题条按帧交过来；本模块只负责：校验 RGBA 帧、按 SlotLayout 切成卡位、
//! 取第一通道得到灰度（白字三通道都满，旧版 toGray 同样任取一个通道）。

use crate::error::{OcrError, Result};

/// 一帧 RGBA8 图像（行优先，物理像素）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    /// 长度必须为 width * height * 4。
    pub pixels: Vec<u8>,
    /// 原卡位标定高度（闸门 relBand 的分母；None = 本帧高度）。
    pub gate_reference_height: Option<u32>,
    /// 抓帧时间（Unix 毫秒），写进 RecognitionResult。
    pub captured_at_unix_ms: u64,
}

impl RgbaFrame {
    /// 构造并校验。
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self> {
        Self::with_metadata(width, height, pixels, None, 0)
    }

    /// 构造并校验（带闸门参考高度与抓帧时间）。
    pub fn with_metadata(
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        gate_reference_height: Option<u32>,
        captured_at_unix_ms: u64,
    ) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(OcrError::BadRequest("帧宽高不能为 0".into()));
        }
        let expected = width as usize * height as usize * 4;
        if pixels.len() != expected {
            return Err(OcrError::BadRequest(format!(
                "RGBA 帧长度 {} != {}x{}x4",
                pixels.len(),
                width,
                height
            )));
        }
        Ok(Self {
            width,
            height,
            pixels,
            gate_reference_height,
            captured_at_unix_ms,
        })
    }

    /// 从灰度图构造（测试/合成帧用）：三通道都填同一个值，A=255。
    pub fn from_gray(width: u32, height: u32, gray: &[u8]) -> Result<Self> {
        let mut pixels = Vec::with_capacity(gray.len() * 4);
        for value in gray {
            pixels.extend_from_slice(&[*value, *value, *value, 255]);
        }
        Self::new(width, height, pixels)
    }

    /// 按布局切出卡位灰度图。
    pub fn slice_slots(&self, layout: &SlotLayout) -> Result<Vec<SlotImage>> {
        if layout.x_ranges.len() != layout.card_count as usize {
            return Err(OcrError::BadRequest(format!(
                "布局槽数 {} != card_count {}",
                layout.x_ranges.len(),
                layout.card_count
            )));
        }
        let mut out = Vec::with_capacity(layout.x_ranges.len());
        for (x0, x1) in &layout.x_ranges {
            if x1 <= x0 || *x1 > self.width {
                return Err(OcrError::BadRequest(format!(
                    "卡位 x 区间非法：{x0}..{x1}（帧宽 {}）",
                    self.width
                )));
            }
            let w = (x1 - x0) as usize;
            let h = self.height as usize;
            let mut gray = vec![0u8; w * h];
            for y in 0..h {
                for x in 0..w {
                    let src = (y * self.width as usize + *x0 as usize + x) * 4;
                    gray[y * w + x] = self.pixels[src];
                }
            }
            out.push(SlotImage {
                width: w as u32,
                height: self.height,
                gray,
                gate_reference_height: layout.gate_reference_height,
            });
        }
        Ok(out)
    }
}

/// 一个卡位的灰度图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotImage {
    pub width: u32,
    pub height: u32,
    /// 单通道灰度，长度 width * height。
    pub gray: Vec<u8>,
    /// 闸门 relBand 的分母（原卡位标定高度）。
    pub gate_reference_height: u32,
}

impl SlotImage {
    /// 构造并校验。
    pub fn new(width: u32, height: u32, gray: Vec<u8>, gate_reference_height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(OcrError::BadRequest("卡位宽高不能为 0".into()));
        }
        if gray.len() != width as usize * height as usize {
            return Err(OcrError::BadRequest(format!(
                "卡位灰度长度 {} != {}x{}",
                gray.len(),
                width,
                height
            )));
        }
        Ok(Self {
            width,
            height,
            gray,
            gate_reference_height: if gate_reference_height == 0 {
                height
            } else {
                gate_reference_height
            },
        })
    }
}

/// 标题条几何（canonical 坐标系，物理像素）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// 1080p 标定下的三槽边界（相对屏幕中心；由中心 [-363,+6,+365] 与槽宽 250 换算）。
const SLOT_BOUNDARY_OFFSETS_1080: [f64; 6] = [-488.0, -238.0, -119.0, 130.4, 240.2, 490.0];
/// 局内标题条裁掉顶部 22 行。
const TITLE_TOP_CROP: i32 = 22;

/// 卡位布局：每个卡位在帧里的 x 区间 + 闸门参考高度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotLayout {
    /// 3 或 4。
    pub card_count: u8,
    /// 每个卡位的 [x0, x1) 区间（帧内像素）。
    pub x_ranges: Vec<(u32, u32)>,
    /// 闸门 relBand 的分母（1080p 标定为 65）。
    pub gate_reference_height: u32,
}

impl SlotLayout {
    /// 等宽切分（夹具/合成帧用）。真实链路请用 from_x_ranges 传抓屏几何。
    pub fn equal(frame_width: u32, card_count: u8, gate_reference_height: u32) -> Result<Self> {
        if card_count != 3 && card_count != 4 {
            return Err(OcrError::BadRequest(format!(
                "卡位数必须是 3 或 4，实际 {card_count}"
            )));
        }
        let count = card_count as u32;
        if frame_width < count {
            return Err(OcrError::BadRequest(format!(
                "帧宽 {frame_width} 不足以切 {count} 个卡位"
            )));
        }
        let mut x_ranges = Vec::with_capacity(count as usize);
        for i in 0..count {
            let x0 = (i * frame_width + count / 2) / count;
            let x1 = ((i + 1) * frame_width + count / 2) / count;
            x_ranges.push((x0, x1));
        }
        Ok(Self {
            card_count,
            x_ranges,
            gate_reference_height: if gate_reference_height == 0 {
                0
            } else {
                gate_reference_height
            },
        })
    }

    /// 主显示器 -> canonical 抓帧坐标系宽度（高度固定 1080）。
    ///
    /// 对应旧版 captureGeom.canonicalWidthForScreen：Wc = round(W x 1080 / H)。
    pub fn canonical_width_for_screen(screen_width: u32, screen_height: u32) -> u32 {
        if screen_width == 0 || screen_height == 0 {
            return 1920;
        }
        ((screen_width as f64 * 1080.0 / screen_height as f64).round()) as u32
    }

    /// 旧版 captureGeom.geomForTitleCapture 的等价实现：
    /// canonical 宽度（高度 1080）-> 标题条布局 + 卡位 x 区间 + 标题条几何。
    ///
    /// 三卡：槽宽 250/249/250、标题条 978x43；四卡：2560x1440 实机归一到高 1080 后
    /// 标题中心偏移 -552/-184/+184/+552，标题条 1354x43。闸门参考高度恒为 65（原卡位高）。
    pub fn canonical_title_strip(
        canonical_width: u32,
        card_count: u8,
    ) -> Result<(Self, StripGeometry)> {
        if card_count != 3 && card_count != 4 {
            return Err(OcrError::BadRequest(format!(
                "卡位数必须是 3 或 4，实际 {card_count}"
            )));
        }
        let w = canonical_width as f64;
        // geomForScreen(canonical_width, 1080)：scale = 1080/1080 = 1。
        let bounds: Vec<i32> = SLOT_BOUNDARY_OFFSETS_1080
            .iter()
            .map(|offset| (w / 2.0 + offset).round() as i32)
            .collect();
        let strip_x = bounds[0];
        let strip_right = (bounds[0] + 8).max(bounds[5]);
        let strip_width = strip_right - strip_x;
        let strip_y = (0.370f64 * 1080.0).round() as i32;
        let strip_h = (0.060f64 * 1080.0).round().max(8.0) as u32;
        let gate_reference_height = strip_h;
        let to_local = |left: i32, right: i32| -> (u32, u32) {
            let l = (left - strip_x).clamp(0, strip_width);
            let r = (right - strip_x).clamp(l, strip_width);
            (l as u32, r as u32)
        };
        if card_count == 4 {
            let lefts: Vec<i32> = [-552.0f64, -184.0, 184.0, 552.0]
                .iter()
                .map(|offset| (w / 2.0 + offset - 125.0).round() as i32)
                .collect();
            let width = 250i32;
            let x = lefts[0];
            let regions: Vec<(u32, u32)> = lefts
                .iter()
                .map(|left| ((left - x) as u32, (left - x + width) as u32))
                .collect();
            let strip = StripGeometry {
                x,
                y: strip_y + TITLE_TOP_CROP,
                width: (lefts[3] + width - x) as u32,
                height: strip_h - TITLE_TOP_CROP as u32,
            };
            Ok((
                Self {
                    card_count: 4,
                    x_ranges: regions,
                    gate_reference_height,
                },
                strip,
            ))
        } else {
            let regions = vec![
                to_local(bounds[0], bounds[1]),
                to_local(bounds[2], bounds[3]),
                to_local(bounds[4], bounds[5]),
            ];
            let strip = StripGeometry {
                x: strip_x,
                y: strip_y + TITLE_TOP_CROP,
                width: strip_width as u32,
                height: strip_h - TITLE_TOP_CROP as u32,
            };
            Ok((
                Self {
                    card_count: 3,
                    x_ranges: regions,
                    gate_reference_height,
                },
                strip,
            ))
        }
    }

    /// 显式 x 区间（来自抓屏几何，例如 1080p 三槽 250/249/250）。
    pub fn from_x_ranges(x_ranges: Vec<(u32, u32)>, gate_reference_height: u32) -> Result<Self> {
        if x_ranges.len() != 3 && x_ranges.len() != 4 {
            return Err(OcrError::BadRequest(format!(
                "卡位数必须是 3 或 4，实际 {}",
                x_ranges.len()
            )));
        }
        for (x0, x1) in &x_ranges {
            if x1 <= x0 {
                return Err(OcrError::BadRequest(format!("卡位 x 区间非法：{x0}..{x1}")));
            }
        }
        Ok(Self {
            card_count: x_ranges.len() as u8,
            x_ranges,
            gate_reference_height,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 参考值由旧版 captureGeom.geomForTitleCapture 在 Node 24 下生成。
    #[test]
    #[allow(clippy::type_complexity)]
    fn canonical_title_strip_matches_old_capture_geom() {
        type Case = (u32, u8, StripGeometry, &'static [(u32, u32)]);
        let cases: &[Case] = &[
            (
                1728,
                3,
                StripGeometry {
                    x: 376,
                    y: 422,
                    width: 978,
                    height: 43,
                },
                &[(0, 250), (369, 618), (728, 978)],
            ),
            (
                1920,
                3,
                StripGeometry {
                    x: 472,
                    y: 422,
                    width: 978,
                    height: 43,
                },
                &[(0, 250), (369, 618), (728, 978)],
            ),
            (
                2560,
                3,
                StripGeometry {
                    x: 792,
                    y: 422,
                    width: 978,
                    height: 43,
                },
                &[(0, 250), (369, 618), (728, 978)],
            ),
            (
                2580,
                3,
                StripGeometry {
                    x: 802,
                    y: 422,
                    width: 978,
                    height: 43,
                },
                &[(0, 250), (369, 618), (728, 978)],
            ),
            (
                1728,
                4,
                StripGeometry {
                    x: 187,
                    y: 422,
                    width: 1354,
                    height: 43,
                },
                &[(0, 250), (368, 618), (736, 986), (1104, 1354)],
            ),
            (
                1920,
                4,
                StripGeometry {
                    x: 283,
                    y: 422,
                    width: 1354,
                    height: 43,
                },
                &[(0, 250), (368, 618), (736, 986), (1104, 1354)],
            ),
            (
                2560,
                4,
                StripGeometry {
                    x: 603,
                    y: 422,
                    width: 1354,
                    height: 43,
                },
                &[(0, 250), (368, 618), (736, 986), (1104, 1354)],
            ),
            (
                2580,
                4,
                StripGeometry {
                    x: 613,
                    y: 422,
                    width: 1354,
                    height: 43,
                },
                &[(0, 250), (368, 618), (736, 986), (1104, 1354)],
            ),
        ];
        for (canonical_width, card_count, want_strip, want_regions) in cases {
            let (layout, strip) =
                SlotLayout::canonical_title_strip(*canonical_width, *card_count).expect("layout");
            assert_eq!(
                &strip, want_strip,
                "canonical={canonical_width} cards={card_count}"
            );
            assert_eq!(layout.x_ranges, want_regions.to_vec());
            assert_eq!(layout.gate_reference_height, 65);
            assert_eq!(layout.card_count, *card_count);
        }
        assert!(SlotLayout::canonical_title_strip(1920, 5).is_err());
    }

    #[test]
    fn canonical_width_for_screen_matches_old() {
        assert_eq!(SlotLayout::canonical_width_for_screen(1920, 1080), 1920);
        assert_eq!(SlotLayout::canonical_width_for_screen(2560, 1440), 1920);
        assert_eq!(SlotLayout::canonical_width_for_screen(3440, 1440), 2580);
        assert_eq!(SlotLayout::canonical_width_for_screen(2560, 1600), 1728);
        assert_eq!(SlotLayout::canonical_width_for_screen(0, 0), 1920);
    }

    #[test]
    fn rgba_frame_slices_slots() {
        // 3x1 RGBA，切成三个 1 列卡位。
        let pixels = vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255];
        let frame = RgbaFrame::with_metadata(3, 1, pixels, Some(65), 7).expect("frame");
        let layout = SlotLayout::from_x_ranges(vec![(0, 1), (1, 2), (2, 3)], 65).expect("layout");
        let slots = frame.slice_slots(&layout).expect("slice");
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0].gray, vec![1]);
        assert_eq!(slots[1].gray, vec![4]);
        assert_eq!(slots[2].gray, vec![7]);
        assert_eq!(slots[0].gate_reference_height, 65);
        assert_eq!(frame.captured_at_unix_ms, 7);
    }
}
