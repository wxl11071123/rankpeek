//! 标题条 -> 三张/四张强化名：闸门 -> 切字 -> 分类 -> 官方名字表约束解码。
//!
//! 对应旧版 rankpeek-frontend/src/main/hextech/pipeline.ts，逐函数移植。设计要点：
//! 1. 闸门先行：真卡标题区是「深色卡底 + 少量白字」，普通对局那片区域是明亮游戏画面；
//!    三槽都要像卡、且亮度接近，才继续往下算。
//! 2. 约束解码：不给模型自由输出，而是拿候选名字表逐个算「模型对该名字的对数概率和」取最高，
//!    单字误认会被整串纠正。
//! 3. 模糊对齐：切分位数与名字字数对不上时用带 gap 的 DP 救回。

use std::collections::HashMap;

use crate::error::{OcrError, Result};
use crate::ocr::frame::SlotImage;
use crate::ocr::fuzzy::{is_skip_char, score_fuzzy};
use crate::ocr::model::OcrModel;

/// 墨迹二值门槛。
pub const THRESH: u8 = 160;
/// 边框/墨迹框门槛（金框灰度落在 60~160，必须用更低的阈值才看得见）。
pub const INK_THRESH: u8 = 60;
/// 高置信：直接收。
pub const NAME_SCORE: f64 = -3.0;
/// 绝对下限：再差就不收。
pub const LOOSE_SCORE: f64 = -7.0;
/// 相对领先：跟第二名比领先这么多就算明显更匹配。
pub const MARGIN: f64 = 1.0;
/// 三槽卡面背景亮度必须接近。
pub const BG_UNIFORM: f64 = 25.0;
/// 每字步进 / 字高（随包模板实测中位 1.079，取 1.05）。
pub const PITCH_RATIO: f64 = 1.05;
/// 字模画布边长。
pub const CELL: usize = 24;
/// 字模内区边长（四周留 2px）。
pub const CELL_INNER: usize = 20;
/// 模糊对齐允许的最大 gap 数。
pub const FUZZY_MAX_GAPS: u32 = 2;
/// 每个 gap 的惩罚（负值，越大越保守）。
pub const FUZZY_GAP_PENALTY: f64 = -5.0;
/// 卡框竖直边判定：一列 >=90% 行有墨即视为边框。
const FRAME_COVER: f64 = 0.9;

/// 一个卡位的闸门特征。
#[derive(Debug, Clone, PartialEq)]
pub struct GateInfo {
    pub bg: f64,
    pub ink: f64,
    pub rel: f64,
    pub pass: bool,
    pub uniform: bool,
}

/// 单卡位识别结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlotResult {
    pub name: Option<String>,
    pub score: Option<f64>,
    pub second: Option<f64>,
    pub reason: Option<String>,
    pub chars: Option<usize>,
    pub best_guess: Option<String>,
    pub raw_text: Option<String>,
    pub gate: Option<GateInfo>,
}

/// 一整条（3/4 卡）识别结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StripResult {
    pub slots: Vec<SlotResult>,
    pub filled: usize,
    pub full: bool,
}

/// 标题带（连续有墨行里墨量最大的一段，行号闭区间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Band {
    y0: usize,
    y1: usize,
    ink: i64,
}

/// 墨迹外框（闭区间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BBox {
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
}

#[derive(Debug, Clone, Copy)]
struct SlotFeature {
    bg_mean: f64,
    ink_ratio: f64,
    /// 标题带高度（保留给诊断；旧版 SlotFeature 同名字段）。
    #[allow(dead_code)]
    band_h: usize,
    rel_band: f64,
    band: Option<Band>,
    gate: bool,
}

#[derive(Debug, Clone, Copy)]
struct Grid {
    pitch: f64,
    n: usize,
    start: i64,
}

#[derive(Debug, Clone, PartialEq)]
struct Scored {
    name: String,
    avg: f64,
    second: f64,
    n: usize,
    raw: String,
}

/// 卡框竖直边的列掩码（贯穿整列高度的发光边框）。
fn frame_columns(g: &[u8], w: usize, h: usize) -> Option<Vec<bool>> {
    let need = (h as f64 * FRAME_COVER).ceil() as usize;
    let mut mask = vec![false; w];
    let mut any = false;
    for x in 0..w {
        let mut count = 0usize;
        for y in 0..h {
            if g[y * w + x] > INK_THRESH {
                count += 1;
            }
        }
        if count >= need {
            mask[x] = true;
            any = true;
        }
    }
    if any {
        Some(mask)
    } else {
        None
    }
}

/// 把掩码列清零（边框不是卡面内容）。
fn drop_columns(g: &[u8], w: usize, h: usize, mask: &[bool]) -> Vec<u8> {
    let mut out = g.to_vec();
    for (x, masked) in mask.iter().enumerate() {
        if !masked {
            continue;
        }
        for y in 0..h {
            out[y * w + x] = 0;
        }
    }
    out
}

/// 找标题带：连续有墨行（>THRESH）里墨量最大的一段。
fn title_band(g: &[u8], w: usize, h: usize) -> Option<Band> {
    let mut rows = vec![0i64; h];
    for (y, row) in rows.iter_mut().enumerate() {
        let mut count = 0i64;
        let base = y * w;
        for x in 0..w {
            if g[base + x] > THRESH {
                count += 1;
            }
        }
        *row = count;
    }
    let mut best: Option<Band> = None;
    let mut start: Option<usize> = None;
    for y in 0..=h {
        let v = if y < h { rows[y] } else { 0 };
        if v > 0 && start.is_none() {
            start = Some(y);
        } else if v == 0 {
            if let Some(s) = start {
                let ink: i64 = rows[s..y].iter().sum();
                if best.is_none_or(|b| ink > b.ink) {
                    best = Some(Band {
                        y0: s,
                        y1: y - 1,
                        ink,
                    });
                }
                start = None;
            }
        }
    }
    best
}

/// 墨迹外框（在给定行区间内、列区间 [x0,x1] 上找 >thr 的像素）。
///
/// 入参区间会被**裁剪到图像内**：真实抓屏帧可能是任意 UI（非强化面板），切字路径估出的
/// 格子可能越过图像边界；旧版 JS 越界读 undefined 不报错，Rust 必须显式裁剪，否则 panic。
fn ink_bounds(
    g: &[u8],
    w: usize,
    y0: usize,
    y1: usize,
    x0: usize,
    x1: usize,
    thr: u8,
) -> Option<BBox> {
    if w == 0 || g.is_empty() {
        return None;
    }
    let h = g.len() / w;
    if h == 0 {
        return None;
    }
    let y0 = y0.min(h - 1);
    let y1 = y1.min(h - 1);
    let x0 = x0.min(w - 1);
    let x1 = x1.min(w - 1);
    if y0 > y1 || x0 > x1 {
        return None;
    }
    let mut bx0 = usize::MAX;
    let mut bx1 = 0usize;
    let mut by0 = usize::MAX;
    let mut by1 = 0usize;
    let mut found = false;
    for y in y0..=y1 {
        let base = y * w;
        for x in x0..=x1 {
            if g[base + x] > thr {
                found = true;
                bx0 = bx0.min(x);
                bx1 = bx1.max(x);
                by0 = by0.min(y);
                by1 = by1.max(y);
            }
        }
    }
    if !found {
        return None;
    }
    Some(BBox {
        x0: bx0,
        x1: bx1,
        y0: by0,
        y1: by1,
    })
}

/// 把一个字框降采样到 24x24 画布的内区 20x20（面积平均，归一化到 0..1）。
fn norm_cell(g: &[u8], w: usize, bbox: &BBox, out: &mut [f32]) {
    out.fill(0.0);
    let sw = bbox.x1 - bbox.x0 + 1;
    let sh = bbox.y1 - bbox.y0 + 1;
    for dy in 0..CELL_INNER {
        let sy0 = bbox.y0 + (dy * sh) / CELL_INNER;
        let sy1 = (bbox.y0 + ((dy + 1) * sh) / CELL_INNER).max(sy0 + 1);
        for dx in 0..CELL_INNER {
            let sx0 = bbox.x0 + (dx * sw) / CELL_INNER;
            let sx1 = (bbox.x0 + ((dx + 1) * sw) / CELL_INNER).max(sx0 + 1);
            let mut acc = 0u64;
            let mut cnt = 0u64;
            for y in sy0..sy1 {
                let base = y * w;
                for x in sx0..sx1 {
                    acc += g[base + x] as u64;
                    cnt += 1;
                }
            }
            out[(dy + 2) * CELL + (dx + 2)] = (acc as f64 / cnt.max(1) as f64 / 255.0) as f32;
        }
    }
}

/// 计算一个卡位的闸门特征。
fn slot_features(g: &[u8], w: usize, h: usize, reference_height: usize) -> SlotFeature {
    let mut ink_n = 0usize;
    let mut sum_no_ink = 0u64;
    let mut n_no_ink = 0usize;
    for value in g {
        if *value > THRESH {
            ink_n += 1;
        } else {
            sum_no_ink += *value as u64;
            n_no_ink += 1;
        }
    }
    let reference = if reference_height == 0 {
        h
    } else {
        reference_height
    };
    let ink_ratio = ink_n as f64 / (w * reference) as f64;
    let bg_mean = if n_no_ink > 0 {
        sum_no_ink as f64 / n_no_ink as f64
    } else {
        0.0
    };
    let band = title_band(g, w, h);
    let band_h = band.map_or(0, |b| b.y1 - b.y0 + 1);
    let rel_band = if reference > 0 {
        band_h as f64 / reference as f64
    } else {
        0.0
    };
    let gate =
        bg_mean < 70.0 && (0.005..=0.25).contains(&ink_ratio) && (0.20..=0.40).contains(&rel_band);
    SlotFeature {
        bg_mean,
        ink_ratio,
        band_h,
        rel_band,
        band,
        gate,
    }
}

/// 按列空隙把标题切成字块（汉字之间天然有缝，标点也各占一块）。
fn column_groups(g: &[u8], w: usize, y0: usize, y1: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for x in 0..w {
        let mut any = false;
        for y in y0..=y1 {
            if g[y * w + x] > THRESH {
                any = true;
                break;
            }
        }
        if any {
            if start.is_none() {
                start = Some(x);
            }
        } else if let Some(s) = start {
            out.push((s, x - 1));
            start = None;
        }
    }
    if let Some(s) = start {
        out.push((s, w - 1));
    }
    out
}

/// 从字块起点反推「单字步进」和「字数」。
fn estimate_grid(groups: &[(usize, usize)]) -> Option<Grid> {
    if groups.len() < 2 {
        return None;
    }
    let starts: Vec<i64> = groups.iter().map(|gr| gr.0 as i64).collect();
    let diffs: Vec<i64> = starts.windows(2).map(|w| w[1] - w[0]).collect();
    let max_diff = *diffs.iter().max()?;
    let threshold = (max_diff as f64 * 0.55).max(8.0);
    let mut big: Vec<i64> = diffs
        .iter()
        .copied()
        .filter(|d| *d as f64 >= threshold)
        .collect();
    if big.is_empty() {
        return None;
    }
    big.sort_unstable();
    let pitch0 = big[big.len() / 2] as f64;
    if pitch0 < 6.0 {
        return None;
    }
    let lo = pitch0 * 0.8;
    let hi = pitch0 * 1.25;
    let step_p = (pitch0 * 0.01).max(0.2);
    let mut best: Option<(f64, i64, f64)> = None;
    let mut start = starts[0] - 3;
    while start <= starts[0] + 3 {
        let mut p = lo;
        while p <= hi {
            let mut err = 0.0f64;
            for s in &starts {
                let k = ((*s - start) as f64 / p).round();
                err += ((*s - start) as f64 - k * p).abs();
            }
            if best.is_none_or(|b| err < b.2) {
                best = Some((p, start, err));
            }
            p += step_p;
        }
        start += 1;
    }
    let (pitch, start, _) = best?;
    let last = *starts.last()?;
    let n = (((last - start) as f64 + pitch) / pitch).round() as i64;
    if !(1..=12).contains(&n) {
        return None;
    }
    Some(Grid {
        pitch,
        n: n as usize,
        start,
    })
}

fn even_cells(left: i64, pitch: f64, count: usize) -> Vec<Option<(usize, usize)>> {
    (0..count)
        .map(|i| {
            let x0 = left + (i as f64 * pitch).round() as i64;
            let x1 = left + ((i + 1) as f64 * pitch).round() as i64 - 1;
            Some((x0.max(0) as usize, x1.max(0) as usize))
        })
        .collect()
}

/// 罪恶快感 / 罪恶快感！的几何判别（感叹号在窄列里留下两段分离亮条）。
fn resolve_guilty_pleasure_variant(
    name: &str,
    names: &[String],
    groups: &[(usize, usize)],
    gray: &[u8],
    width: usize,
    y0: usize,
    y1: usize,
) -> String {
    let plain = "罪恶快感";
    let punctuated = "罪恶快感！";
    if (name != plain && name != punctuated)
        || !names.iter().any(|n| n == plain)
        || !names.iter().any(|n| n == punctuated)
    {
        return name.to_string();
    }
    let height = (y1 - y0 + 1) as f64;
    if groups.len() < 5 {
        return name.to_string();
    }
    for i in 0..=groups.len() - 5 {
        let letters = &groups[i..i + 4];
        if letters
            .iter()
            .any(|(left, right)| ((right - left + 1) as f64) < height * 0.63)
        {
            continue;
        }
        let pitch = (letters[3].0 as f64 - letters[0].0 as f64) / 3.0;
        if pitch < height * 0.85 || pitch > height * 1.45 {
            continue;
        }
        if letters.iter().enumerate().any(|(index, (left, _))| {
            ((*left as f64 - letters[0].0 as f64) - index as f64 * pitch).abs() > pitch * 0.15
        }) {
            continue;
        }
        let last = letters[3].1 as f64;
        let center = (letters[0].0 as f64 + last) / 2.0;
        let tail = groups.get(i + 4).copied();
        let tail_near = tail.is_some_and(|t| t.0 as f64 - last <= pitch * 0.66);
        if !tail_near && (center - width as f64 / 2.0).abs() < pitch * 0.4 {
            return plain.to_string();
        }
        let Some(tail) = tail else { continue };
        if !tail_near
            || ((tail.1 - tail.0 + 1) as f64) > height * 0.45
            || (center + pitch / 4.0 - width as f64 / 2.0).abs() >= pitch * 0.55
        {
            continue;
        }
        // 感叹号在窄列里留下两段分离亮条：竖干 + 点。
        let mut stem = 0usize;
        let mut dot = 0usize;
        let mut gap = 0usize;
        for y in y0..=y1 {
            let mut bright = false;
            for x in tail.0..=tail.1 {
                if gray[y * width + x] > THRESH {
                    bright = true;
                    break;
                }
            }
            if bright && gap == 0 {
                stem += 1;
            } else if bright {
                dot += 1;
            } else if stem > 0 && dot == 0 {
                gap += 1;
            } else if dot > 0 {
                break;
            }
        }
        if stem as f64 >= height * 0.22 && gap >= 1 && dot >= 1 && dot as f64 <= stem as f64 * 0.6 {
            return punctuated.to_string();
        }
    }
    name.to_string()
}

/// 逐格贪心解码（不经过名字表约束）：未识别时留给 ocr-unknown 的原始文本。
fn greedy_text(model: &OcrModel, lp_arr: &[Option<Vec<f32>>]) -> String {
    let mut out = String::new();
    for lp in lp_arr {
        let Some(lp) = lp else {
            out.push('□');
            continue;
        };
        let mut best_index = 0usize;
        for k in 1..lp.len() {
            if lp[k] > lp[best_index] {
                best_index = k;
            }
        }
        out.push_str(
            model
                .chars
                .get(best_index)
                .map(String::as_str)
                .unwrap_or("?"),
        );
    }
    out
}

/// 给一组格子打分：与候选名字表比对，标点/空格/无墨迹的格子不计分。
#[allow(clippy::too_many_arguments)]
fn score_cells(
    model: &OcrModel,
    g: &[u8],
    w: usize,
    y0: usize,
    y1: usize,
    cells: &[Option<(usize, usize)>],
    by_length: &HashMap<usize, Vec<String>>,
    cell: &mut [f32],
    all_names: &[String],
) -> Option<Scored> {
    let n = cells.len();
    let cands = by_length.get(&n)?;
    if cands.is_empty() {
        return None;
    }
    let mut lp_arr: Vec<Option<Vec<f32>>> = Vec::with_capacity(n);
    for c in cells {
        let Some((cx0, cx1)) = c else {
            lp_arr.push(None);
            continue;
        };
        let Some(bb) = ink_bounds(g, w, y0, y1, *cx0, *cx1, INK_THRESH) else {
            lp_arr.push(None);
            continue;
        };
        norm_cell(g, w, &bb, cell);
        match model.forward(cell) {
            Ok(lp) => lp_arr.push(Some(lp)),
            Err(_) => return None,
        }
    }
    let raw = greedy_text(model, &lp_arr);
    let mut best: Option<Scored> = None;
    let mut runner_up = f64::NEG_INFINITY;
    for nm in cands {
        let mut score = 0.0f64;
        let mut cnt = 0usize;
        let mut want = 0usize;
        let mut ok = true;
        for (k, ch) in nm.chars().enumerate() {
            if is_skip_char(ch) {
                continue;
            }
            want += 1;
            let Some(ci) = model.char_index(&ch.to_string()) else {
                ok = false;
                break;
            };
            let Some(lp) = lp_arr.get(k).and_then(|v| v.as_ref()) else {
                ok = false;
                break;
            };
            score += lp[ci] as f64;
            cnt += 1;
        }
        if !ok || cnt == 0 || cnt != want {
            continue;
        }
        let avg = score / cnt as f64;
        match &mut best {
            None => {
                best = Some(Scored {
                    name: nm.clone(),
                    avg,
                    second: 0.0,
                    n,
                    raw: raw.clone(),
                });
            }
            Some(cur) => {
                if avg > cur.avg {
                    runner_up = runner_up.max(cur.avg);
                    *cur = Scored {
                        name: nm.clone(),
                        avg,
                        second: 0.0,
                        n,
                        raw: raw.clone(),
                    };
                } else if avg > runner_up {
                    runner_up = avg;
                }
            }
        }
    }

    // 路径 C：模糊对齐（只在严格解码没拿到有把握的名字时才跑）。
    if best.as_ref().is_none_or(|b| b.avg < NAME_SCORE) {
        let refs: Vec<Option<&[f32]>> = lp_arr.iter().map(|v| v.as_deref()).collect();
        let char_index: HashMap<String, usize> = model
            .chars
            .iter()
            .enumerate()
            .map(|(i, ch)| (ch.clone(), i))
            .collect();
        if let Some(fz) = score_fuzzy(
            &refs,
            all_names,
            &char_index,
            FUZZY_GAP_PENALTY,
            FUZZY_MAX_GAPS,
        ) {
            match &mut best {
                None => {
                    best = Some(Scored {
                        name: fz.name,
                        avg: fz.avg,
                        second: 0.0,
                        n,
                        raw,
                    });
                }
                Some(cur) => {
                    if fz.avg > cur.avg {
                        runner_up = runner_up.max(cur.avg);
                        *cur = Scored {
                            name: fz.name,
                            avg: fz.avg,
                            second: 0.0,
                            n,
                            raw,
                        };
                    } else if fz.avg > runner_up {
                        runner_up = fz.avg;
                    }
                }
            }
        }
    }
    if let Some(cur) = best.as_mut() {
        cur.second = runner_up;
    }
    best
}

fn is_han(ch: char) -> bool {
    matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

/// 读一个卡位：切字两条路取分数高的（网格拟合 / 墨迹均分），再做门槛判定。
#[allow(clippy::too_many_arguments)]
fn read_slot(
    model: &OcrModel,
    g: &[u8],
    w: usize,
    f: &SlotFeature,
    by_length: &HashMap<usize, Vec<String>>,
    cell: &mut [f32],
    all_names: &[String],
) -> SlotResult {
    let Some(band) = f.band else {
        return SlotResult {
            name: None,
            reason: Some("no-band".into()),
            ..Default::default()
        };
    };
    let Some(head) = ink_bounds(g, w, band.y0, band.y1, 0, w - 1, INK_THRESH) else {
        return SlotResult {
            name: None,
            reason: Some("no-ink".into()),
            ..Default::default()
        };
    };
    let iw = (head.x1 - head.x0 + 1) as f64;
    let ih = (band.y1 - band.y0 + 1) as f64;
    fn keep(best: &mut Option<Scored>, candidate: Option<Scored>) {
        if let Some(candidate) = candidate {
            if best.as_ref().is_none_or(|b| candidate.avg > b.avg) {
                *best = Some(candidate);
            }
        }
    }
    let mut best: Option<Scored> = None;

    // 几何先验：每字步进 ≈ 字高 x PITCH_RATIO。
    let n_est = ((iw / (ih * PITCH_RATIO).max(4.0)).round() as i64).max(1) as usize;

    let groups = column_groups(g, w, band.y0, band.y1);
    let grid = estimate_grid(&groups);

    // 路径 A：从字块起点拟合网格。
    // 注意：旧版注释写着「格数必须和几何先验对得上」，但**代码里没有这道约束**
    // （注释与实现不一致，以可执行代码为准；实测「升级：收集者」只有路径 A 能救回）。
    if let Some(grid) = grid {
        {
            let cells: Vec<Option<(usize, usize)>> = (0..grid.n)
                .map(|k| {
                    let x0 = grid.start + (k as f64 * grid.pitch).round() as i64;
                    let x1 = grid.start + ((k + 1) as f64 * grid.pitch).round() as i64 - 1;
                    Some((x0.max(0) as usize, x1.max(0) as usize))
                })
                .collect();
            keep(
                &mut best,
                score_cells(
                    model, g, w, band.y0, band.y1, &cells, by_length, cell, all_names,
                ),
            );
        }
    }

    // 路径 B：均分（宽度/字数）与按高度估的步进都试一遍。
    for n in [
        n_est as i64,
        n_est as i64 - 1,
        n_est as i64 + 1,
        n_est as i64 - 2,
        n_est as i64 + 2,
    ] {
        if !(1..=12).contains(&n) {
            continue;
        }
        let n = n as usize;
        for pitch in [iw / n as f64, (ih * PITCH_RATIO).max(4.0)] {
            let cells: Vec<Option<(usize, usize)>> = (0..n)
                .map(|k| {
                    let x0 = head.x0 as f64 + (k as f64 * pitch).round();
                    let x1 = head.x0 as f64 + ((k + 1) as f64 * pitch).round() - 1.0;
                    Some((x0.max(0.0) as usize, x1.max(0.0) as usize))
                })
                .collect();
            keep(
                &mut best,
                score_cells(
                    model, g, w, band.y0, band.y1, &cells, by_length, cell, all_names,
                ),
            );
        }
    }

    // 暗卡亮框修正：软发光会把低阈值墨迹框撑宽，而标题没变。
    if best.as_ref().is_none_or(|b| b.avg < NAME_SCORE) && f.bg_mean < 25.0 && groups.len() >= 2 {
        let left = groups[0].0 as i64;
        let right = groups[groups.len() - 1].1 as i64;
        let width = right - left + 1;
        if iw - width as f64 >= ih && ((left + right) as f64 - (w as f64 - 1.0)).abs() < ih * 2.0 {
            let estimate = ((width as f64 / (ih * PITCH_RATIO)).round() as i64).max(1);
            for n in [estimate, estimate - 1, estimate + 1] {
                if !(2..=12).contains(&n) {
                    continue;
                }
                let cells = even_cells(left, width as f64 / n as f64, n as usize);
                if let Some(result) =
                    score_cells(model, g, w, band.y0, band.y1, &cells, by_length, cell, &[])
                {
                    if result.avg >= NAME_SCORE {
                        keep(&mut best, Some(result));
                    }
                }
            }
        }
    }

    // 空格分句：两个中文词组之间是比字宽窄得多的空隙。
    if best.as_ref().is_none_or(|b| b.avg < NAME_SCORE) && groups.len() >= 4 {
        let mut split = 1usize;
        let mut best_gap = groups[1].0 as i64 - groups[0].1 as i64;
        for i in 2..groups.len() {
            let gap = groups[i].0 as i64 - groups[i - 1].1 as i64;
            if gap > best_gap {
                best_gap = gap;
                split = i;
            }
        }
        let gap = groups[split].0 as i64 - groups[split - 1].1 as i64 - 1;
        if (gap as f64) >= ih * 0.32 && (gap as f64) <= ih * 0.75 {
            let ranges = [
                (groups[0].0, groups[split - 1].1),
                (groups[split].0, groups[groups.len() - 1].1),
            ];
            let mut by_split: Vec<(String, Vec<String>)> = Vec::new();
            for name in all_names {
                let parts: Vec<&str> = name.split(' ').collect();
                if parts.len() != 2 {
                    continue;
                }
                if !parts.iter().all(|part| {
                    let count = part.chars().count();
                    count >= 2 && part.chars().all(is_han)
                }) {
                    continue;
                }
                let lengths: Vec<usize> = parts.iter().map(|p| p.chars().count()).collect();
                let fits = ranges.iter().zip(lengths.iter()).all(|((lo, hi), len)| {
                    let pitch = (*hi - *lo + 1) as f64 / *len as f64;
                    pitch >= ih * 0.8 && pitch <= ih * 1.25
                });
                if !fits {
                    continue;
                }
                let key = lengths
                    .iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                if let Some((_, list)) = by_split.iter_mut().find(|(k, _)| *k == key) {
                    list.push(name.clone());
                } else {
                    by_split.push((key, vec![name.clone()]));
                }
            }
            for (key, candidates) in by_split {
                let lengths: Vec<usize> = key
                    .split(',')
                    .filter_map(|v| v.parse::<usize>().ok())
                    .collect();
                if lengths.len() != 2 {
                    continue;
                }
                let left = even_cells(
                    ranges[0].0 as i64,
                    (ranges[0].1 - ranges[0].0 + 1) as f64 / lengths[0] as f64,
                    lengths[0],
                );
                let right = even_cells(
                    ranges[1].0 as i64,
                    (ranges[1].1 - ranges[1].0 + 1) as f64 / lengths[1] as f64,
                    lengths[1],
                );
                let mut cells: Vec<Option<(usize, usize)>> = left;
                cells.push(None);
                cells.extend(right);
                let mut split_by_length: HashMap<usize, Vec<String>> = HashMap::new();
                split_by_length.insert(cells.len(), candidates);
                if let Some(strict) = score_cells(
                    model,
                    g,
                    w,
                    band.y0,
                    band.y1,
                    &cells,
                    &split_by_length,
                    cell,
                    &[],
                ) {
                    if strict.avg >= NAME_SCORE {
                        keep(&mut best, Some(strict));
                    }
                }
            }
        }
    }

    let Some(chosen) = best else {
        return SlotResult {
            name: None,
            reason: Some("no-match".into()),
            ..Default::default()
        };
    };
    let confident = chosen.avg >= NAME_SCORE;
    let has_runner_up = chosen.second.is_finite();
    let leading =
        has_runner_up && chosen.avg >= LOOSE_SCORE && chosen.avg - chosen.second >= MARGIN;
    if !confident && !leading {
        return SlotResult {
            name: None,
            reason: Some("low-score".into()),
            score: Some(chosen.avg),
            second: Some(chosen.second),
            best_guess: Some(chosen.name),
            raw_text: Some(chosen.raw),
            chars: Some(chosen.n),
            ..Default::default()
        };
    }
    let name =
        resolve_guilty_pleasure_variant(&chosen.name, all_names, &groups, g, w, band.y0, band.y1);
    SlotResult {
        name: Some(name),
        score: Some(chosen.avg),
        second: Some(chosen.second),
        chars: Some(chosen.n),
        ..Default::default()
    }
}

fn gate_info(f: &SlotFeature, uniform: bool) -> GateInfo {
    GateInfo {
        bg: f.bg_mean,
        ink: f.ink_ratio * 100.0,
        rel: f.rel_band,
        pass: f.gate,
        uniform,
    }
}

/// 静帧签名（对应旧版 pipeline.stripSignature）：灰度 + 标题带 + 墨迹投影 sha256。
///
/// 画面没变时同一帧签名相同，调用方可直接复用上次识别结果（旧版缓存命中率极高）。
/// 旧版输出 base64，本实现输出 hex —— 只用于相等比较，格式差异不影响语义。
pub fn strip_signature(slots: &[SlotImage]) -> String {
    let mut parts = Vec::with_capacity(slots.len());
    for slot in slots {
        let w = slot.width as usize;
        let h = slot.height as usize;
        let g = &slot.gray;
        match title_band(g, w, h) {
            None => parts.push("-".to_string()),
            Some(band) => {
                let rows = band.y1 - band.y0 + 1;
                let mut ink = vec![0u8; w * rows];
                let offset = band.y0 * w;
                for i in 0..ink.len() {
                    let value = g[offset + i];
                    ink[i] = if value > INK_THRESH { value } else { 0 };
                }
                parts.push(format!(
                    "{w}:{h}:{}:{}:{}",
                    band.y0,
                    band.y1,
                    crate::sha256::hex_digest(&ink)
                ));
            }
        }
    }
    parts.join("|")
}

/// 识别三个或四个卡位的标题（slots 从左到右排列）。
pub fn recognize_slots(
    model: &OcrModel,
    slots: &[crate::ocr::frame::SlotImage],
    names: &[String],
) -> Result<StripResult> {
    let mut by_length: HashMap<usize, Vec<String>> = HashMap::new();
    for name in names {
        if name.is_empty() {
            continue;
        }
        by_length
            .entry(name.chars().count())
            .or_default()
            .push(name.clone());
    }
    let mut cell = vec![0.0f32; 576];
    let mut grays: Vec<Vec<u8>> = Vec::with_capacity(slots.len());
    let mut feats: Vec<SlotFeature> = Vec::with_capacity(slots.len());
    for slot in slots {
        let w = slot.width as usize;
        let h = slot.height as usize;
        let g = slot.gray.clone();
        let g = if let Some(frame) = frame_columns(&g, w, h) {
            drop_columns(&g, w, h, &frame)
        } else {
            g
        };
        feats.push(slot_features(&g, w, h, slot.gate_reference_height as usize));
        grays.push(g);
    }
    let all = feats.iter().all(|f| f.gate);
    let bgs: Vec<f64> = feats.iter().map(|f| f.bg_mean).collect();
    let max_bg = bgs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_bg = bgs.iter().copied().fold(f64::INFINITY, f64::min);
    let uniform = max_bg - min_bg < BG_UNIFORM;
    if (slots.len() != 3 && slots.len() != 4) || !feats.iter().any(|f| f.gate) || (all && !uniform)
    {
        return Ok(StripResult {
            slots: feats
                .iter()
                .map(|f| SlotResult {
                    name: None,
                    reason: Some("no-card".into()),
                    gate: Some(gate_info(f, uniform)),
                    ..Default::default()
                })
                .collect(),
            filled: 0,
            full: false,
        });
    }
    let mut out: Vec<SlotResult> = Vec::with_capacity(slots.len());
    for (i, slot) in slots.iter().enumerate() {
        let f = feats[i];
        if !f.gate {
            out.push(SlotResult {
                name: None,
                reason: Some("no-card".into()),
                gate: Some(gate_info(&f, uniform)),
                ..Default::default()
            });
            continue;
        }
        let mut result = read_slot(
            model,
            &grays[i],
            slot.width as usize,
            &f,
            &by_length,
            &mut cell,
            names,
        );
        result.gate = Some(gate_info(&f, uniform));
        out.push(result);
    }
    let filled = out.iter().filter(|s| s.name.is_some()).count();
    Ok(StripResult {
        full: filled == slots.len(),
        filled,
        slots: out,
    })
}

/// 校验模型输入尺寸（供 Recognizer 提前失败）。
pub fn validate_model_input(model: &OcrModel) -> Result<()> {
    if model.input_pixels() != CELL * CELL {
        return Err(OcrError::ModelShape(format!(
            "模型输入 {} 像素 != {}x{}",
            model.input_pixels(),
            CELL,
            CELL
        )));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ink_bounds_clamps_out_of_range_windows() {
        // 10x4 灰度：只有 (3,1) 有墨。
        let mut gray = vec![0u8; 40];
        gray[13] = 255; // (x=3, y=1)
                        // 正常窗口。
        let bbox = ink_bounds(&gray, 10, 0, 3, 0, 9, INK_THRESH).expect("bbox");
        assert_eq!((bbox.x0, bbox.x1, bbox.y0, bbox.y1), (3, 3, 1, 1));
        // 越界窗口（真实帧切字可能估出这种格子）：裁剪后仍能找到墨，不能 panic。
        let bbox = ink_bounds(&gray, 10, 0, 3, 0, 99, INK_THRESH).expect("bbox");
        assert_eq!((bbox.x0, bbox.x1), (3, 3));
        let bbox = ink_bounds(&gray, 10, 0, 3, 3, 99, INK_THRESH).expect("bbox");
        assert_eq!((bbox.x0, bbox.x1), (3, 3));
        // 行越界 / 空窗口返回 None。
        assert!(ink_bounds(&gray, 10, 10, 20, 0, 9, INK_THRESH).is_none());
        assert!(ink_bounds(&gray, 10, 0, 3, 5, 4, INK_THRESH).is_none());
        assert!(ink_bounds(&[], 0, 0, 0, 0, 0, INK_THRESH).is_none());
    }

    #[test]
    fn strip_signature_of_empty_slots() {
        use crate::ocr::frame::SlotImage;
        let slot = SlotImage::new(10, 4, vec![0u8; 40], 65).expect("slot");
        assert_eq!(strip_signature(std::slice::from_ref(&slot)), "-");
        let slots = vec![slot.clone(), slot];
        assert_eq!(strip_signature(&slots), "-|-");
    }
}
