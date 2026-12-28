//! 抓屏帧数据契约：RGBA8 缓冲、裁剪、像素格式转换。
//!
//! 对识别方的固定格式（见 crate 文档）：
//! 紧密排列的 RGBA8、行优先、自上而下，`stride == width * 4`。

use rp_core::capture::ScreenRegion;
use serde::Serialize;

/// 来源像素格式。抓屏输出一律转换成 RGBA8；该枚举只描述 WGC 回读缓冲的来源格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PixelFormat {
    /// R8G8B8A8_UNORM（默认，无需 CPU 交换）。
    Rgba8,
    /// B8G8R8A8_UNORM（回退路径，需要 CPU 交换 R/B 通道）。
    Bgra8,
}

impl PixelFormat {
    /// 每像素字节数（两种格式都是 4）。
    pub const fn bytes_per_pixel(self) -> u32 {
        4
    }
}

/// 一帧已转成 RGBA8 的抓屏结果。识别方只依赖这个类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFrame {
    /// 帧宽（物理像素）。
    pub width: u32,
    /// 帧高（物理像素）。
    pub height: u32,
    /// 行字节数。RGBA8 紧密排列时等于 `width * 4`。
    pub stride: u32,
    /// 紧密排列的 RGBA8 像素，行优先、自上而下，长度 = `stride * height`。
    pub data: Vec<u8>,
    /// 该帧在原始抓屏画面中的区域（帧内坐标，物理像素）。
    pub region: ScreenRegion,
    /// 帧到达本机时的 Unix 毫秒时间戳。
    pub captured_unix_ms: u64,
    /// WGC 提供的帧时间戳（SystemRelativeTime，100ns 单位）。
    pub qpc_100ns: i64,
    /// 会话内交付序号（从 0 开始，只统计成功拷贝的帧）。
    pub frame_index: u64,
    /// D3D11 staging 缓冲的原始行字节数（可能含对齐 padding，仅诊断用）。
    pub source_row_pitch: u32,
    /// 本帧回读 + 格式转换耗时（微秒）。
    pub copy_micros: u32,
}

impl CapturedFrame {
    /// 取一个像素的 RGBA 值；越界返回 `None`。
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = (y * self.stride + x * 4) as usize;
        let slice = self.data.get(offset..offset + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }

    /// 判断是否整帧全黑（用于验证不是黑屏）。
    pub fn is_fully_black(&self) -> bool {
        self.data.iter().all(|&b| b == 0)
    }

    /// 平均亮度（0..=255，只算 RGB 三通道），用于诊断黑屏/花屏。
    pub fn mean_luma(&self) -> f64 {
        if self.data.is_empty() {
            return 0.0;
        }
        let sum: u64 = self
            .data
            .chunks_exact(4)
            .map(|px| u64::from(px[0]) + u64::from(px[1]) + u64::from(px[2]))
            .sum();
        sum as f64 / (self.width as f64 * self.height as f64 * 3.0)
    }

    /// 按帧内坐标裁剪出一个子帧；区域会被夹紧到帧边界。
    ///
    /// 返回 `None` 表示区域完全落在帧外或为空。
    #[must_use]
    pub fn crop(&self, region: ScreenRegion) -> Option<Self> {
        let clamped = clamp_region(region, self.width, self.height)?;
        let data = copy_region(&self.data, self.width, self.height, self.stride, clamped);
        Some(Self {
            width: clamped.width,
            height: clamped.height,
            stride: clamped.width * 4,
            data,
            region: clamped,
            captured_unix_ms: self.captured_unix_ms,
            qpc_100ns: self.qpc_100ns,
            frame_index: self.frame_index,
            source_row_pitch: self.stride,
            copy_micros: 0,
        })
    }

    /// 按面积平均（box filter）缩放到目标尺寸，只支持缩小。
    ///
    /// 用于 4K/高分辨率下降低 OCR 输入成本（本层默认不缩放，是否缩放由识别方决定）。
    /// 返回帧的 `width/height/stride` 是目标尺寸，`region` 仍记录**原始帧**中的区域
    /// （缩放后区域尺寸与 width/height 不再相等，识别方不要用 region 推断像素尺寸）。
    /// 目标尺寸为 0 或大于原尺寸时返回 `None`。
    #[must_use]
    pub fn downscale_box(&self, target_width: u32, target_height: u32) -> Option<Self> {
        if target_width == 0 || target_height == 0 {
            return None;
        }
        if target_width > self.width || target_height > self.height {
            return None;
        }
        if target_width == self.width && target_height == self.height {
            return Some(self.clone());
        }
        let target_width_usize = target_width as usize;
        let mut xs = Vec::with_capacity(target_width_usize + 1);
        for step in 0..=target_width {
            xs.push((u64::from(step) * u64::from(self.width) / u64::from(target_width)) as u32);
        }
        let mut ys = Vec::with_capacity(target_height as usize + 1);
        for step in 0..=target_height {
            ys.push((u64::from(step) * u64::from(self.height) / u64::from(target_height)) as u32);
        }
        let mut data = vec![0u8; target_width_usize * target_height as usize * 4];
        for dy in 0..target_height as usize {
            let y0 = ys[dy];
            let y1 = ys[dy + 1].max(y0 + 1).min(self.height);
            for dx in 0..target_width_usize {
                let x0 = xs[dx];
                let x1 = xs[dx + 1].max(x0 + 1).min(self.width);
                let mut red = 0u64;
                let mut green = 0u64;
                let mut blue = 0u64;
                let mut count = 0u64;
                for sy in y0..y1 {
                    let row_start = sy as usize * self.stride as usize;
                    for sx in x0..x1 {
                        let offset = row_start + sx as usize * 4;
                        red += u64::from(self.data[offset]);
                        green += u64::from(self.data[offset + 1]);
                        blue += u64::from(self.data[offset + 2]);
                        count += 1;
                    }
                }
                let offset = (dy * target_width_usize + dx) * 4;
                data[offset] = red.checked_div(count).unwrap_or(0) as u8;
                data[offset + 1] = green.checked_div(count).unwrap_or(0) as u8;
                data[offset + 2] = blue.checked_div(count).unwrap_or(0) as u8;
                data[offset + 3] = 255;
            }
        }
        Some(Self {
            width: target_width,
            height: target_height,
            stride: target_width * 4,
            data,
            region: self.region,
            captured_unix_ms: self.captured_unix_ms,
            qpc_100ns: self.qpc_100ns,
            frame_index: self.frame_index,
            source_row_pitch: self.stride,
            copy_micros: 0,
        })
    }

    /// 由紧凑 RGBA8 数据构造一帧（测试/夹具用）。
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        if data.len() != (width as usize) * (height as usize) * 4 {
            return None;
        }
        Some(Self {
            width,
            height,
            stride: width * 4,
            data,
            region: ScreenRegion::new(0, 0, width, height),
            captured_unix_ms: 0,
            qpc_100ns: 0,
            frame_index: 0,
            source_row_pitch: width * 4,
            copy_micros: 0,
        })
    }
}

/// 把来源缓冲（可能带行 padding、可能是 BGRA）转换成紧密 RGBA8。
///
/// - `row_pitch` 是来源缓冲的行字节数；
/// - `format` 是来源像素格式；
/// - 越界行会被安全跳过（防御性处理，正常不会发生）。
pub fn copy_rgba8(
    src: &[u8],
    width: u32,
    height: u32,
    row_pitch: u32,
    format: PixelFormat,
) -> Vec<u8> {
    let row_len = width as usize * 4;
    let pitch = row_pitch as usize;
    let mut out = Vec::with_capacity(row_len * height as usize);
    for y in 0..height as usize {
        let start = y * pitch;
        let Some(row) = src.get(start..start + row_len) else {
            break;
        };
        out.extend_from_slice(row);
    }
    if format == PixelFormat::Bgra8 {
        for px in out.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }
    // 归一化 alpha：WGC 的 alpha 通道可能携带窗口透明度（实测 Win11 新记事本的
    // Mica 窗口会出现 alpha != 255），识别方契约固定为 RGBA8 且 alpha 恒 255。
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    out
}

/// 把区域夹紧到 `[0, width) x [0, height)`；空区域返回 `None`。
#[must_use]
pub fn clamp_region(region: ScreenRegion, width: u32, height: u32) -> Option<ScreenRegion> {
    let left = region.x.max(0);
    let top = region.y.max(0);
    let right = region.right().min(width as i32);
    let bottom = region.bottom().min(height as i32);
    if right <= left || bottom <= top {
        return None;
    }
    Some(ScreenRegion::new(
        left,
        top,
        (right - left) as u32,
        (bottom - top) as u32,
    ))
}

fn copy_region(src: &[u8], width: u32, height: u32, stride: u32, region: ScreenRegion) -> Vec<u8> {
    let row_len = region.width as usize * 4;
    let mut out = Vec::with_capacity(row_len * region.height as usize);
    let src_stride = stride as usize;
    for row in 0..region.height {
        let y = region.y as u32 + row;
        if y >= height {
            break;
        }
        let start = y as usize * src_stride + region.x as usize * 4;
        let Some(slice) = src.get(start..start + row_len) else {
            break;
        };
        out.extend_from_slice(slice);
    }
    let _ = width;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        rgba.iter()
            .copied()
            .cycle()
            .take((width * height * 4) as usize)
            .collect()
    }

    #[test]
    fn copy_strips_row_padding() {
        // 2x2 RGBA，来源行 pitch = 12（2*4 + 4 padding）。
        let mut src = vec![0u8; 12 * 2];
        src[0..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        src[12..20].copy_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16]);
        let out = copy_rgba8(&src, 2, 2, 12, PixelFormat::Rgba8);
        // alpha 统一归一化为 255
        assert_eq!(
            out,
            vec![1, 2, 3, 255, 5, 6, 7, 255, 9, 10, 11, 255, 13, 14, 15, 255]
        );
    }

    #[test]
    fn copy_swizzles_bgra_to_rgba() {
        let src = vec![10, 20, 30, 255, 40, 50, 60, 128];
        let out = copy_rgba8(&src, 2, 1, 8, PixelFormat::Bgra8);
        // R/B 交换 + alpha 归一化
        assert_eq!(out, vec![30, 20, 10, 255, 60, 50, 40, 255]);
    }

    #[test]
    fn crop_clamps_and_records_region() {
        let frame = CapturedFrame::from_rgba(4, 4, solid(4, 4, [1, 2, 3, 255])).unwrap();
        let sub = frame.crop(ScreenRegion::new(2, 2, 10, 10)).unwrap();
        assert_eq!(sub.width, 2);
        assert_eq!(sub.height, 2);
        assert_eq!(sub.stride, 8);
        assert_eq!(sub.region, ScreenRegion::new(2, 2, 2, 2));
        assert_eq!(sub.data.len(), 16);
        assert!(frame.crop(ScreenRegion::new(9, 9, 2, 2)).is_none());
        assert!(frame.crop(ScreenRegion::new(0, 0, 0, 0)).is_none());
    }

    #[test]
    fn crop_keeps_pixel_values() {
        let mut data = solid(3, 2, [0, 0, 0, 255]);
        data[0..4].copy_from_slice(&[9, 9, 9, 255]);
        let frame = CapturedFrame::from_rgba(3, 2, data).unwrap();
        let sub = frame.crop(ScreenRegion::new(0, 0, 1, 1)).unwrap();
        assert_eq!(sub.pixel(0, 0), Some([9, 9, 9, 255]));
        assert_eq!(sub.pixel(1, 0), None);
    }

    #[test]
    fn copy_short_source_returns_short_buffer_for_handler_validation() {
        // 防御性行为：来源缓冲不足时不会越界读，返回的 Vec 会短于期望长度，
        // session 的 copy_frame 会用长度校验拒绝该帧（不会把坏帧交给识别方）。
        let short = vec![0u8; 8];
        let out = copy_rgba8(&short, 2, 2, 8, PixelFormat::Rgba8);
        assert!(out.len() < 2 * 2 * 4);
    }

    #[test]
    fn downscale_box_averages_2x2_blocks() {
        let mut data = Vec::with_capacity(4 * 2 * 4);
        for rgba in [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
            [0, 0, 0, 255],
            [255, 255, 255, 255],
            [10, 20, 30, 255],
            [40, 50, 60, 255],
        ] {
            data.extend_from_slice(&rgba);
        }
        let frame = CapturedFrame::from_rgba(4, 2, data).unwrap();
        let scaled = frame.downscale_box(2, 1).unwrap();
        assert_eq!(scaled.width, 2);
        assert_eq!(scaled.height, 1);
        assert_eq!(scaled.stride, 8);
        assert_eq!(scaled.region, frame.region);
        assert_eq!(scaled.pixel(0, 0), Some([127, 127, 63, 255]));
        assert_eq!(scaled.pixel(1, 0), Some([76, 81, 86, 255]));
    }

    #[test]
    fn downscale_box_rejects_upscale_and_zero() {
        let frame = CapturedFrame::from_rgba(2, 2, solid(2, 2, [9, 9, 9, 255])).unwrap();
        assert!(frame.downscale_box(3, 2).is_none());
        assert!(frame.downscale_box(2, 3).is_none());
        assert!(frame.downscale_box(0, 2).is_none());
        assert!(frame.downscale_box(2, 0).is_none());
        // 同尺寸是恒等变换
        let same = frame.downscale_box(2, 2).unwrap();
        assert_eq!(same.data, frame.data);
        assert_eq!(same.region, frame.region);
    }

    #[test]
    fn downscale_box_keeps_crop_region() {
        let frame = CapturedFrame::from_rgba(8, 8, solid(8, 8, [100, 110, 120, 255])).unwrap();
        let cropped = frame.crop(ScreenRegion::new(2, 2, 4, 4)).unwrap();
        let scaled = cropped.downscale_box(2, 2).unwrap();
        assert_eq!(scaled.width, 2);
        assert_eq!(scaled.height, 2);
        // region 仍记录原始帧坐标
        assert_eq!(scaled.region, ScreenRegion::new(2, 2, 4, 4));
        assert_eq!(scaled.pixel(0, 0), Some([100, 110, 120, 255]));
    }

    #[test]
    fn mean_luma_and_black_detection() {
        let black = CapturedFrame::from_rgba(2, 2, vec![0; 16]).unwrap();
        assert!(black.is_fully_black());
        assert_eq!(black.mean_luma(), 0.0);
        let white = CapturedFrame::from_rgba(2, 2, solid(2, 2, [255, 255, 255, 255])).unwrap();
        assert!(!white.is_fully_black());
        assert!((white.mean_luma() - 255.0).abs() < 1e-9);
    }
}
