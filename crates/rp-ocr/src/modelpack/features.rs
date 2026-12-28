//! 17 个原始特征 → 136 列模型输入（对应旧版 `hextech/model/features.ts`）。
//!
//! 列布局（与训练端 `enemy_features.make_features(mode='counter_profile')` 逐列对应）：
//!
//! ```text
//! [0..6]   own   ：heroSlot、heroSlot*routeStride+routeId、stage、candidateItem、3 个强化槽
//! [7..25]  item  ：W[candidateItem]，19 维机制画像
//! [26..30] avg   ：5 个敌方槽的 P 先验平均（未知槽用中性先验，分母恒为 5）
//! [31..35] std   ：同一批 prof 的总体标准差（分母 5）
//! [36..40] high  ：5 个槽逐列最大值
//! [41..135] cross：19×5 外积 item[i] * avg[j]
//! ```
//!
//! 浮点口径：参考实现是 numpy float32；本实现用 f64 计算、写入时一次性 round 到 f32
//! （与旧版 TS 相同），因此与 numpy 的 136 列差 ≤ 6e-8（1 ULP），对拍按 1e-6。

use crate::error::{OcrError, Result};

/// W 的列数（v1 固定 19）。
pub const ITEM_DIM: usize = 19;
/// P 的列数（v1 固定 5）。
pub const PRIOR_DIM: usize = 5;
/// 模型能接受的强化槽数上限。
pub const MAX_AUGMENTS: usize = 4;
/// 模型里的强化槽位数（固定 3）。
pub const AUGMENT_SLOTS: usize = 3;
/// 敌方槽位数（固定 5）。
pub const ENEMY_SLOTS: usize = 5;
/// routeStride 缺省值：旧 pack-1622（`heroSlot*8+routeId`）。
pub const DEFAULT_ROUTE_STRIDE: u32 = 8;
/// nRoutes 缺省值：旧 pack 兼容（0..7）。
pub const DEFAULT_N_ROUTES: u32 = 8;
/// 模型输入列数（136）。
pub const FEATURE_COLUMNS: usize = 136;

/// 136 列里各段的起始下标。
pub mod col {
    pub const OWN: usize = 0;
    pub const ITEM: usize = 7;
    pub const AVG: usize = 26;
    pub const STD: usize = 31;
    pub const HIGH: usize = 36;
    pub const CROSS: usize = 41;
}

/// 特征表（W/P + route 编码元数据）。行 0 是占位行，不参与打分。
#[derive(Debug, Clone)]
pub struct FeatureTables {
    /// 装备机制画像 W：`item_count * ITEM_DIM` 个 f32，行 = 训练装备索引（0..）。
    pub item_profiles: Vec<f32>,
    /// 敌方历史玩法先验 P：`hero_count * PRIOR_DIM` 个 f32，行 = 英雄槽（0..）。
    pub enemy_priors: Vec<f32>,
    /// routeId 编码步长：特征列 1 = `hero_slot * route_stride + route_id`。
    pub route_stride: u32,
    /// 合法 routeId 个数（0..n_routes-1）。
    pub n_routes: u32,
}

impl FeatureTables {
    /// 校验并规范化特征表。
    pub fn new(
        item_profiles: Vec<f32>,
        enemy_priors: Vec<f32>,
        route_stride: u32,
        n_routes: u32,
    ) -> Result<Self> {
        if item_profiles.is_empty() || !item_profiles.len().is_multiple_of(ITEM_DIM) {
            return Err(OcrError::TablesShape(format!(
                "W 长度({})不是 {ITEM_DIM} 的整数倍",
                item_profiles.len()
            )));
        }
        if enemy_priors.is_empty() || !enemy_priors.len().is_multiple_of(PRIOR_DIM) {
            return Err(OcrError::TablesShape(format!(
                "P 长度({})不是 {PRIOR_DIM} 的整数倍",
                enemy_priors.len()
            )));
        }
        if !(1..=4096).contains(&route_stride) {
            return Err(OcrError::TablesShape(format!(
                "routeStride 非法：{route_stride}（必须是 1..4096 的整数）"
            )));
        }
        if n_routes < 1 || n_routes > route_stride {
            return Err(OcrError::TablesShape(format!(
                "nRoutes 非法：{n_routes}（必须是 1..routeStride）"
            )));
        }
        for (i, v) in item_profiles.iter().enumerate() {
            if !v.is_finite() {
                return Err(OcrError::TablesShape(format!("W 第 {i} 项不是有限数")));
            }
        }
        for (i, v) in enemy_priors.iter().enumerate() {
            if !v.is_finite() {
                return Err(OcrError::TablesShape(format!("P 第 {i} 项不是有限数")));
            }
        }
        Ok(Self {
            item_profiles,
            enemy_priors,
            route_stride,
            n_routes,
        })
    }

    /// W 行数（含占位行 0），交付数据为 531。
    pub fn item_count(&self) -> usize {
        self.item_profiles.len() / ITEM_DIM
    }

    /// P 行数（含占位行 0），交付数据为 174。
    pub fn hero_count(&self) -> usize {
        self.enemy_priors.len() / PRIOR_DIM
    }

    /// 「中性先验」= P 表所有行的逐列均值（未知敌方槽用它填充）。
    pub fn neutral_prior(&self) -> Vec<f64> {
        let rows = self.hero_count();
        let mut mean = vec![0.0f64; PRIOR_DIM];
        for row in 0..rows {
            let base = row * PRIOR_DIM;
            for (j, slot) in mean.iter_mut().enumerate() {
                *slot += self.enemy_priors[base + j] as f64;
            }
        }
        for v in &mut mean {
            *v /= rows as f64;
        }
        mean
    }
}

/// 一次批量打分的上下文（与候选无关的部分）。
#[derive(Debug, Clone, Default)]
pub struct FeatureContext {
    /// 己方英雄槽 1..hero_count-1（**训练索引**，不是游戏 championId）。
    pub hero_slot: u32,
    /// 阶段 0/1/2。
    pub stage: u32,
    /// 敌方 5 个英雄槽，0 = 未知。
    pub enemies: Vec<u32>,
    /// 已选强化槽（0..4 个，0 = 空；最多 4）。
    pub selected_augments: Vec<u32>,
}

/// 与候选无关的共享列（同一 (route, 强化子集) 下只算一次）。
#[derive(Debug, Clone)]
pub struct SharedFeatureBase {
    pub hero_slot: u32,
    pub hero_route_code: u32,
    pub stage: u32,
    /// 升序、0 在前的 3 个强化槽。
    pub augment_slots: [u32; AUGMENT_SLOTS],
    /// 5 个敌方槽按升序排列（只影响求和顺序，不影响语义）。
    pub enemies: [u32; ENEMY_SLOTS],
    /// 行 0..4 = avg、5..9 = std、10..14 = high，已 round 到 f32。
    pub profile: [f32; 3 * PRIOR_DIM],
}

/// 已选强化 → 模型槽位组合（4 项时拆 4 组「去掉一项」）。
pub fn augment_subsets(selected: &[u32]) -> Result<Vec<[u32; AUGMENT_SLOTS]>> {
    let mut augs: Vec<u32> = Vec::new();
    for &value in selected {
        if value == 0 {
            continue;
        }
        if value > 0xffff {
            return Err(OcrError::BadRequest(format!("强化槽非法：{value}")));
        }
        if augs.contains(&value) {
            return Err(OcrError::BadRequest(format!("强化槽重复：{value}")));
        }
        augs.push(value);
    }
    if augs.len() > MAX_AUGMENTS {
        return Err(OcrError::BadRequest(format!(
            "已选强化最多 {MAX_AUGMENTS} 项，实际 {}",
            augs.len()
        )));
    }
    augs.sort_unstable();
    if augs.len() <= AUGMENT_SLOTS {
        return Ok(vec![pad_augment_slots(&augs)]);
    }
    Ok((0..augs.len())
        .map(|drop| {
            let filtered: Vec<u32> = augs
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != drop)
                .map(|(_, v)| *v)
                .collect();
            pad_augment_slots(&filtered)
        })
        .collect())
}

fn pad_augment_slots(values: &[u32]) -> [u32; AUGMENT_SLOTS] {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let mut out = [0u32; AUGMENT_SLOTS];
    let start = AUGMENT_SLOTS.saturating_sub(sorted.len());
    for (i, v) in sorted.iter().enumerate() {
        out[start + i] = *v;
    }
    out
}

/// 计算共享列：own(7) + avg/std/high(15)。
pub fn build_shared_base(
    tables: &FeatureTables,
    context: &FeatureContext,
    route_id: u32,
    augment_slots: &[u32],
) -> Result<SharedFeatureBase> {
    let hero_slot = context.hero_slot;
    let heroes = tables.hero_count();
    if hero_slot < 1 || hero_slot as usize >= heroes {
        return Err(OcrError::BadRequest(format!(
            "英雄槽越界：{hero_slot}（P 行数 {heroes}）"
        )));
    }
    let stage = context.stage;
    if stage > 2 {
        return Err(OcrError::BadRequest(format!(
            "阶段非法：{stage}（必须是 0/1/2）"
        )));
    }
    if route_id >= tables.n_routes {
        return Err(OcrError::BadRequest(format!(
            "routeId 非法：{route_id}（必须是 0..{}，nRoutes={}）",
            tables.n_routes - 1,
            tables.n_routes
        )));
    }
    let slots = normalize_augment_slots(augment_slots)?;
    let enemies = normalize_enemies(&context.enemies, heroes)?;

    let dim = PRIOR_DIM;
    let neutral = tables.neutral_prior();
    let mut prof = vec![0.0f64; ENEMY_SLOTS * dim];
    for (i, &hero) in enemies.iter().enumerate() {
        let dest = i * dim;
        if hero == 0 {
            prof[dest..dest + dim].copy_from_slice(&neutral);
        } else {
            let base = hero as usize * dim;
            for j in 0..dim {
                prof[dest + j] = tables.enemy_priors[base + j] as f64;
            }
        }
    }
    let denom = ENEMY_SLOTS as f64;
    let mut profile = [0.0f32; 3 * PRIOR_DIM];
    for j in 0..dim {
        let mut sum = 0.0f64;
        for i in 0..ENEMY_SLOTS {
            sum += prof[i * dim + j];
        }
        let avg = sum / denom;
        profile[j] = avg as f32;
        let mut sq = 0.0f64;
        for i in 0..ENEMY_SLOTS {
            let c = prof[i * dim + j] - avg;
            sq += c * c;
        }
        profile[PRIOR_DIM + j] = (sq / denom).sqrt() as f32;
        let mut high = prof[j];
        for i in 1..ENEMY_SLOTS {
            let v = prof[i * dim + j];
            if v > high {
                high = v;
            }
        }
        profile[2 * PRIOR_DIM + j] = high as f32;
    }
    Ok(SharedFeatureBase {
        hero_slot,
        hero_route_code: hero_slot * tables.route_stride + route_id,
        stage,
        augment_slots: slots,
        enemies,
        profile,
    })
}

/// 把「共享列 + 候选装备」展开成一行 136 维特征，写入 `out[offset..offset+136)`。
pub fn write_feature_row(
    tables: &FeatureTables,
    base: &SharedFeatureBase,
    candidate_item: u32,
    out: &mut [f32],
    offset: usize,
) -> Result<()> {
    let items = tables.item_count();
    if candidate_item < 1 || candidate_item as usize >= items {
        return Err(OcrError::CandidateOutOfRange(candidate_item));
    }
    if offset + FEATURE_COLUMNS > out.len() {
        return Err(OcrError::FeatureShape(format!(
            "特征输出缓冲区越界：offset={offset} len={}",
            out.len()
        )));
    }
    let dim = ITEM_DIM;
    let item_base = candidate_item as usize * dim;
    out[offset] = base.hero_slot as f32;
    out[offset + 1] = base.hero_route_code as f32;
    out[offset + 2] = base.stage as f32;
    out[offset + 3] = candidate_item as f32;
    out[offset + 4] = base.augment_slots[0] as f32;
    out[offset + 5] = base.augment_slots[1] as f32;
    out[offset + 6] = base.augment_slots[2] as f32;
    for i in 0..dim {
        out[offset + col::ITEM + i] = tables.item_profiles[item_base + i];
    }
    for j in 0..PRIOR_DIM {
        out[offset + col::AVG + j] = base.profile[j];
        out[offset + col::STD + j] = base.profile[PRIOR_DIM + j];
        out[offset + col::HIGH + j] = base.profile[2 * PRIOR_DIM + j];
    }
    for i in 0..dim {
        let item_value = tables.item_profiles[item_base + i] as f64;
        let cross_base = offset + col::CROSS + i * PRIOR_DIM;
        for j in 0..PRIOR_DIM {
            out[cross_base + j] = (item_value * base.profile[j] as f64) as f32;
        }
    }
    Ok(())
}

/// 便捷批量构造：一次算出 `candidates.len() × 136` 的扁平矩阵。
pub fn build_feature_matrix(
    tables: &FeatureTables,
    context: &FeatureContext,
    route_id: u32,
    augment_slots: &[u32],
    candidates: &[u32],
) -> Result<Vec<f32>> {
    let base = build_shared_base(tables, context, route_id, augment_slots)?;
    let mut out = vec![0.0f32; candidates.len() * FEATURE_COLUMNS];
    for (r, &candidate) in candidates.iter().enumerate() {
        write_feature_row(tables, &base, candidate, &mut out, r * FEATURE_COLUMNS)?;
    }
    Ok(out)
}

fn normalize_augment_slots(slots: &[u32]) -> Result<[u32; AUGMENT_SLOTS]> {
    if slots.len() > AUGMENT_SLOTS {
        return Err(OcrError::BadRequest(format!(
            "强化槽数组最多 {AUGMENT_SLOTS} 项，实际 {}",
            slots.len()
        )));
    }
    for &value in slots {
        if value > 0xffff {
            return Err(OcrError::BadRequest(format!("强化槽非法：{value}")));
        }
    }
    let filtered: Vec<u32> = slots.iter().copied().filter(|v| *v != 0).collect();
    Ok(pad_augment_slots(&filtered))
}

fn normalize_enemies(enemies: &[u32], heroes: usize) -> Result<[u32; ENEMY_SLOTS]> {
    if enemies.len() != ENEMY_SLOTS {
        return Err(OcrError::BadRequest(format!(
            "敌方必须是 {ENEMY_SLOTS} 个槽，实际 {}",
            enemies.len()
        )));
    }
    let mut out = [0u32; ENEMY_SLOTS];
    for (i, &hero) in enemies.iter().enumerate() {
        if hero as usize >= heroes {
            return Err(OcrError::BadRequest(format!(
                "敌方槽越界：{hero}（P 行数 {heroes}）"
            )));
        }
        out[i] = hero;
    }
    out.sort_unstable();
    Ok(out)
}
