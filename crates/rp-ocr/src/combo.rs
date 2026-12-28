//! 统计推荐快照（combo.bin，RPHT0001）与收缩估计排序（对应旧版 hextech/combo.ts）。
//!
//! 快照由 build-snapshot.py 从采集库算出，按「收缩估计阶梯」分四层：
//!   L0 全局强化胜率 -> L1 强化对 -> L2 英雄×强化 -> L3 英雄×强化1×强化2
//! 查询时按样本量逐级回退（shrink），所以每张牌都给得出数，同时用 level 表示结论有多硬。
//!
//! 文件格式：gzip -> 8B magic RPHT0001 + u32 头部长度 + JSON 头 + 4 字节对齐的紧排段。
//! 段 dtype 为 u2（胜率，x10000）或 u4（计数，v2 起）；v1 的计数是 u16，按 dtype 兼容。

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use flate2::read::GzDecoder;
use serde::Deserialize;

use crate::error::{OcrError, Result};

/// combo.bin 魔数。
pub const COMBO_MAGIC: &[u8; 8] = b"RPHT0001";

/// 收缩强度：先验权重，越大越保守。
const K_PAIR: f64 = 40.0;
const K_CHAMP_AUG: f64 = 30.0;
const K_COMBO: f64 = 20.0;
const K_ITEM: f64 = 300.0;
const K_AUG_ITEM: f64 = 300.0;
/// 装备排序里胜率的权重（胜率 30 / 选取率 70）。
const ITEM_WIN_WEIGHT: f64 = 0.3;
/// 装备胜率的最低门槛（相对英雄自身胜率）。
const ITEM_WINRATE_FLOOR: f64 = 0.02;
/// 单件装备至少要有的样本数。
const ITEM_MIN_SAMPLES: u32 = 1000;
/// 出装池门槛：该装备在本英雄的出装份额（旧版默认值）。
pub const ITEM_POOL_MIN_SHARE: f64 = 0.0025;
/// 强化对出装的半权重。
const AUG_ITEM_WEIGHT: f64 = 0.5;
/// 强化×装备这一格至少要有多少样本。
const AUG_ITEM_MIN_SAMPLES: u32 = 80;

/// 结论主要来自哪一层（combo > champAug > pair > global > none）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComboLevel {
    Combo,
    ChampAug,
    Pair,
    Global,
    None,
    /// 多张已选强化的合成估计。
    Estimate,
}

impl ComboLevel {
    /// 该层展示百分比所需的最小样本量。
    pub fn min_samples(self) -> u32 {
        match self {
            ComboLevel::Combo => 10,
            ComboLevel::ChampAug => 20,
            ComboLevel::Pair => 50,
            ComboLevel::Global => 0,
            ComboLevel::None => 0,
            ComboLevel::Estimate => 10,
        }
    }

    /// 稳定字符串（与旧版一致）。
    pub fn as_str(self) -> &'static str {
        match self {
            ComboLevel::Combo => "combo",
            ComboLevel::ChampAug => "champAug",
            ComboLevel::Pair => "pair",
            ComboLevel::Global => "global",
            ComboLevel::None => "none",
            ComboLevel::Estimate => "estimate",
        }
    }
}

/// 一张牌在该英雄+已选强化下的估计。
#[derive(Debug, Clone, PartialEq)]
pub struct ComboEstimate {
    /// 收缩后的胜率 0..1；null = 完全没有数据。
    pub win_rate: Option<f64>,
    /// 最硬那一层的样本数。
    pub samples: u32,
    pub level: ComboLevel,
    /// 样本够不够厚到可以展示具体百分比（数值照算照排序）。
    pub confident: bool,
    /// 多张已选强化的合成估计（面板显示约等于）。
    pub synthetic: bool,
}

impl ComboEstimate {
    fn empty() -> Self {
        Self {
            win_rate: None,
            samples: 0,
            level: ComboLevel::None,
            confident: false,
            synthetic: false,
        }
    }
}

/// 一张候选强化（面板三选一）的推荐。
#[derive(Debug, Clone, PartialEq)]
pub struct CardRecommendation {
    pub augment_id: u32,
    pub name: String,
    pub estimate: ComboEstimate,
}

/// 一件装备的推荐行。
#[derive(Debug, Clone, PartialEq)]
pub struct ItemRecommendation {
    pub item_id: u32,
    pub win_rate: f64,
    pub samples: u32,
    pub bonus: f64,
    pub pick_rate: f64,
    pub score: f64,
    pub confident: bool,
}

/// 段数组：胜率段是 u16、计数段是 u32（v1 快照两者都是 u16）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionArray {
    U16(Vec<u16>),
    U32(Vec<u32>),
}

impl SectionArray {
    /// 元素个数。
    pub fn len(&self) -> usize {
        match self {
            SectionArray::U16(v) => v.len(),
            SectionArray::U32(v) => v.len(),
        }
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 下标取值（调用方保证下标合法）。
    #[inline]
    pub fn get(&self, index: usize) -> u32 {
        match self {
            SectionArray::U16(v) => v[index] as u32,
            SectionArray::U32(v) => v[index],
        }
    }
}

/// 快照头里的一个数据段。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ComboSectionInfo {
    pub name: String,
    pub dtype: String,
    #[serde(default)]
    pub shape: Vec<u64>,
    pub offset: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComboMetaJson {
    #[serde(default)]
    min_samples: Option<u32>,
    #[serde(default)]
    per_hero_limit: Option<u32>,
}

/// combo.bin 的 JSON 头。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComboHeaderJson {
    #[serde(default)]
    format: String,
    #[serde(default)]
    version: u32,
    #[serde(default)]
    games: u64,
    #[serde(default)]
    generated_at: u64,
    champs: Vec<u32>,
    augs: Vec<u32>,
    items: Vec<u32>,
    sections: Vec<ComboSectionInfo>,
    #[serde(default)]
    versions: BTreeMap<String, u64>,
    #[serde(default)]
    aug_tier_cuts: Vec<u32>,
    #[serde(default)]
    combo_meta: Option<ComboMetaJson>,
    #[serde(default)]
    players: Option<u64>,
}

/// 统计推荐快照（解析后的只读视图 + 预计算池）。
#[derive(Debug, Clone)]
pub struct ComboSnapshot {
    pub champs: Vec<u32>,
    pub augs: Vec<u32>,
    pub items: Vec<u32>,
    pub aug_wr: SectionArray,
    pub aug_n: SectionArray,
    pub pair_wr: SectionArray,
    pub pair_n: SectionArray,
    pub champ_aug_wr: SectionArray,
    pub champ_aug_n: SectionArray,
    pub champ_wr: SectionArray,
    pub champ_n: SectionArray,
    pub item_wr: SectionArray,
    pub item_n: SectionArray,
    pub champ_item_wr: SectionArray,
    pub champ_item_n: SectionArray,
    pub aug_item_wr: SectionArray,
    pub aug_item_n: SectionArray,
    /// L3 二分查找键：(champ*NA + a1)*NA + a2。
    pub l3_key: Vec<u32>,
    pub l3_wr: SectionArray,
    pub l3_n: SectionArray,
    pub games: u64,
    pub generated_at: u64,
    /// 快照格式标记（头部 format 字段，v2 为 "rankpeek-combo-v2" 一类）。
    pub format: String,
    /// 快照格式版本。
    pub version: u32,
    pub versions: BTreeMap<String, u64>,
    /// 快照实际来源（文件路径），排查用。
    pub source_path: String,
    /// v2 可选：强化档位切点（x10000）。
    pub aug_tier_cuts: Option<[u32; 3]>,
    /// v2 可选：总玩家数（pickRate 分母）。
    pub players: Option<u64>,
    /// v2 可选段（保留原始段，供后续 UI 查询）。
    pub champ_aug_show_wr: Option<SectionArray>,
    pub champ_aug_pick_n: Option<SectionArray>,
    pub aug_rarity: Option<SectionArray>,
    pub combo_off: Option<SectionArray>,
    pub combo_len: Option<SectionArray>,
    pub combo_a1: Option<SectionArray>,
    pub combo_a2: Option<SectionArray>,
    pub combo_a3: Option<SectionArray>,
    pub combo_a4: Option<SectionArray>,
    pub combo_wr: Option<SectionArray>,
    pub combo_n: Option<SectionArray>,
    pub combo_meta_min_samples: Option<u32>,
    pub combo_meta_per_hero_limit: Option<u32>,
    aug_index: HashMap<u32, usize>,
    champ_index: HashMap<u32, usize>,
    item_win_pool: Vec<f64>,
    item_pick_pool: Vec<f64>,
    item_pick_total: f64,
}

impl ComboSnapshot {
    /// 从文件加载（自动识别 gzip）。
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                OcrError::MissingFile(path.display().to_string())
            } else {
                OcrError::Io(err)
            }
        })?;
        let raw = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut GzDecoder::new(bytes.as_slice()), &mut out)?;
            out
        } else {
            bytes
        };
        Self::parse(&raw, &path.display().to_string())
    }

    /// 从已解压字节解析。
    pub fn parse(raw: &[u8], source_path: &str) -> Result<Self> {
        if raw.len() < 12 || &raw[0..8] != COMBO_MAGIC {
            return Err(OcrError::TablesShape("combo.bin 魔数不对".into()));
        }
        let header_len = u32::from_le_bytes(raw[8..12].try_into().expect("4B")) as usize;
        let body = 12 + header_len;
        if body > raw.len() {
            return Err(OcrError::TablesShape("combo.bin 头长度越界".into()));
        }
        if !body.is_multiple_of(4) {
            return Err(OcrError::TablesShape(format!(
                "combo.bin 头部没有对齐到 4 字节（body={body}）"
            )));
        }
        let header: ComboHeaderJson = serde_json::from_slice(&raw[12..body])?;
        let by_name: HashMap<&str, &ComboSectionInfo> = header
            .sections
            .iter()
            .map(|s| (s.name.as_str(), s))
            .collect();
        let arr = |name: &str| -> Result<SectionArray> {
            let section = by_name
                .get(name)
                .ok_or_else(|| OcrError::TablesShape(format!("combo.bin 缺段：{name}")))?;
            let length: u64 = section.shape.iter().product();
            let offset = body as u64 + section.offset;
            let bytes = length * if section.dtype == "<u2" { 2 } else { 4 };
            if offset + bytes > raw.len() as u64 {
                return Err(OcrError::TablesShape(format!("段 {name} 越界")));
            }
            let offset = offset as usize;
            match section.dtype.as_str() {
                "<u2" => Ok(SectionArray::U16(
                    (0..length as usize)
                        .map(|i| {
                            u16::from_le_bytes(
                                raw[offset + i * 2..offset + i * 2 + 2]
                                    .try_into()
                                    .expect("2B"),
                            )
                        })
                        .collect(),
                )),
                "<u4" => Ok(SectionArray::U32(
                    (0..length as usize)
                        .map(|i| {
                            u32::from_le_bytes(
                                raw[offset + i * 4..offset + i * 4 + 4]
                                    .try_into()
                                    .expect("4B"),
                            )
                        })
                        .collect(),
                )),
                other => Err(OcrError::TablesShape(format!(
                    "段 {name} 类型不认识：{other}"
                ))),
            }
        };
        let optional = |name: &str| -> Option<SectionArray> { arr(name).ok() };

        let na = header.augs.len();
        let l3_champ = arr("l3Champ")?;
        let l3_a1 = arr("l3A1")?;
        let l3_a2 = arr("l3A2")?;
        let mut l3_key = Vec::with_capacity(l3_champ.len());
        for i in 0..l3_champ.len() {
            l3_key.push((l3_champ.get(i) * na as u32 + l3_a1.get(i)) * na as u32 + l3_a2.get(i));
        }
        let aug_index = header
            .augs
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        let champ_index = header
            .champs
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        let item_wr = arr("itemWr")?;
        let item_n = arr("itemN")?;
        let mut item_pick_total = 0.0f64;
        for i in 0..item_n.len() {
            item_pick_total += item_n.get(i) as f64;
        }
        let mut item_win_pool = Vec::new();
        let mut item_pick_pool = Vec::new();
        for i in 0..item_n.len() {
            if item_n.get(i) == 0 {
                continue;
            }
            item_win_pool.push(item_wr.get(i) as f64 / 10000.0);
            item_pick_pool.push(if item_pick_total > 0.0 {
                item_n.get(i) as f64 / item_pick_total
            } else {
                0.0
            });
        }
        item_win_pool.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
        item_pick_pool.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
        let tier_cuts = if header.aug_tier_cuts.len() == 3 {
            Some([
                header.aug_tier_cuts[0],
                header.aug_tier_cuts[1],
                header.aug_tier_cuts[2],
            ])
        } else {
            None
        };
        let (combo_meta_min_samples, combo_meta_per_hero_limit) = match &header.combo_meta {
            Some(meta) => (meta.min_samples, meta.per_hero_limit),
            None => (None, None),
        };
        Ok(Self {
            champs: header.champs,
            augs: header.augs,
            items: header.items,
            aug_wr: arr("augWr")?,
            aug_n: arr("augN")?,
            pair_wr: arr("pairWr")?,
            pair_n: arr("pairN")?,
            champ_aug_wr: arr("champAugWr")?,
            champ_aug_n: arr("champAugN")?,
            champ_wr: arr("champWr")?,
            champ_n: arr("champN")?,
            item_wr,
            item_n,
            champ_item_wr: arr("champItemWr")?,
            champ_item_n: arr("champItemN")?,
            aug_item_wr: arr("augItemWr")?,
            aug_item_n: arr("augItemN")?,
            l3_key,
            l3_wr: arr("l3Wr")?,
            l3_n: arr("l3N")?,
            games: header.games,
            generated_at: header.generated_at,
            format: header.format,
            version: header.version,
            versions: header.versions,
            source_path: source_path.to_string(),
            aug_tier_cuts: tier_cuts,
            players: header.players,
            champ_aug_show_wr: optional("champAugShowWr"),
            champ_aug_pick_n: optional("champAugPickN"),
            aug_rarity: optional("augRarity"),
            combo_off: optional("comboOff"),
            combo_len: optional("comboLen"),
            combo_a1: optional("comboA1"),
            combo_a2: optional("comboA2"),
            combo_a3: optional("comboA3"),
            combo_a4: optional("comboA4"),
            combo_wr: optional("comboWr"),
            combo_n: optional("comboN"),
            combo_meta_min_samples,
            combo_meta_per_hero_limit,
            aug_index,
            champ_index,
            item_win_pool,
            item_pick_pool,
            item_pick_total,
        })
    }

    /// 快照里的强化 id 全量。
    pub fn augment_ids(&self) -> Vec<u32> {
        self.augs.clone()
    }

    /// 快照里的英雄 id 全量。
    pub fn champion_ids(&self) -> Vec<u32> {
        self.champs.clone()
    }

    /// 该英雄在快照里的整体胜率（0..1），没有数据返回 None。
    pub fn champion_win_rate(&self, champion_id: u32) -> Option<f64> {
        let ci = *self.champ_index.get(&champion_id)?;
        if self.champ_n.get(ci) == 0 {
            return None;
        }
        Some(self.champ_wr.get(ci) as f64 / 10000.0)
    }

    /// 估计「某英雄 + 已选强化1 时，选强化2 的胜率」（逐级回退 + 样本量收缩）。
    pub fn estimate_augment(
        &self,
        champion_id: u32,
        aug1_id: Option<u32>,
        aug2_id: u32,
    ) -> ComboEstimate {
        let Some(i2) = self.aug_index.get(&aug2_id).copied() else {
            return ComboEstimate::empty();
        };
        let na = self.augs.len();
        let mut value = self.aug_wr.get(i2) as f64 / 10000.0;
        let mut samples = self.aug_n.get(i2);
        let mut level = ComboLevel::Global;
        let i1 = aug1_id.and_then(|id| self.aug_index.get(&id).copied());
        if let Some(i1) = i1 {
            let p = i1 * na + i2;
            let n = self.pair_n.get(p);
            if n > 0 {
                value = shrink(self.pair_wr.get(p) as f64 / 10000.0, n, value, K_PAIR);
                samples = n;
                level = ComboLevel::Pair;
            }
        }
        let Some(ci) = self.champ_index.get(&champion_id).copied() else {
            return ComboEstimate {
                win_rate: Some(value),
                samples,
                level,
                confident: is_confident(level, samples),
                synthetic: false,
            };
        };
        let p2 = ci * na + i2;
        let n2 = self.champ_aug_n.get(p2);
        if n2 > 0 {
            value = shrink(
                self.champ_aug_wr.get(p2) as f64 / 10000.0,
                n2,
                value,
                K_CHAMP_AUG,
            );
            samples = n2;
            level = ComboLevel::ChampAug;
        }
        if let Some(i1) = i1 {
            let key = (ci as u32 * na as u32 + i1 as u32) * na as u32 + i2 as u32;
            let pos = lower_bound(&self.l3_key, key);
            if pos < self.l3_key.len() && self.l3_key[pos] == key {
                let n3 = self.l3_n.get(pos);
                if n3 > 0 {
                    value = shrink(self.l3_wr.get(pos) as f64 / 10000.0, n3, value, K_COMBO);
                    samples = n3;
                    level = ComboLevel::Combo;
                }
            }
        }
        ComboEstimate {
            win_rate: Some(value),
            samples,
            level,
            confident: is_confident(level, samples),
            synthetic: false,
        }
    }

    /// 多张已选强化 + 当前牌的组合胜率（2 张及以上用 log-odds 增益合成）。
    pub fn estimate_combination(
        &self,
        champion_id: u32,
        picked_ids: &[u32],
        aug2_id: u32,
    ) -> ComboEstimate {
        let Some(i2) = self.aug_index.get(&aug2_id).copied() else {
            return ComboEstimate::empty();
        };
        let na = self.augs.len();
        let mut picked: Vec<usize> = Vec::new();
        for id in picked_ids {
            if let Some(index) = self.aug_index.get(id).copied() {
                if !picked.contains(&index) {
                    picked.push(index);
                }
            }
        }
        if picked.len() <= 1 {
            let aug1 = picked.first().map(|i| self.augs[*i]);
            return self.estimate_augment(champion_id, aug1, aug2_id);
        }
        let mut base = self.aug_wr.get(i2) as f64 / 10000.0;
        let mut base_samples = self.aug_n.get(i2);
        let ci = self.champ_index.get(&champion_id).copied();
        if let Some(ci) = ci {
            let p2 = ci * na + i2;
            let n2 = self.champ_aug_n.get(p2);
            if n2 > 0 {
                base = shrink(
                    self.champ_aug_wr.get(p2) as f64 / 10000.0,
                    n2,
                    base,
                    K_CHAMP_AUG,
                );
                base_samples = n2;
            }
        }
        let base_logit = to_logit(base);
        let mut sum = 0.0f64;
        let mut min_samples = base_samples;
        let mut effects = 0usize;
        for i1 in &picked {
            let mut effect = 0.0f64;
            let mut weight = 0.0f64;
            let mut n = 0u32;
            if let Some(ci) = ci {
                let key = (ci as u32 * na as u32 + *i1 as u32) * na as u32 + i2 as u32;
                let pos = lower_bound(&self.l3_key, key);
                if pos < self.l3_key.len() && self.l3_key[pos] == key {
                    n = self.l3_n.get(pos);
                    if n > 0 {
                        let with_champ =
                            shrink(self.l3_wr.get(pos) as f64 / 10000.0, n, base, K_COMBO);
                        effect = to_logit(with_champ) - base_logit;
                        weight = n as f64 / (n as f64 + K_COMBO);
                    }
                }
            }
            if weight == 0.0 {
                let pair = *i1 * na + i2;
                n = self.pair_n.get(pair);
                if n > 0 {
                    let pair_value =
                        shrink(self.pair_wr.get(pair) as f64 / 10000.0, n, base, K_PAIR);
                    effect = to_logit(pair_value) - base_logit;
                    weight = n as f64 / (n as f64 + K_PAIR);
                }
            }
            if weight > 0.0 {
                sum += weight * effect;
                min_samples = min_samples.min(n);
                effects += 1;
            }
        }
        ComboEstimate {
            win_rate: Some(from_logit(base_logit + sum)),
            samples: min_samples,
            level: ComboLevel::Estimate,
            confident: effects > 0 && min_samples >= ComboLevel::Estimate.min_samples(),
            synthetic: true,
        }
    }

    /// 对一批候选强化做估计（面板按这三张牌排序）。
    pub fn estimate_augments(
        &self,
        champion_id: u32,
        picked_ids: Option<&[u32]>,
        candidates: &[u32],
    ) -> Vec<ComboEstimate> {
        let picked = picked_ids.unwrap_or(&[]);
        candidates
            .iter()
            .map(|id| self.estimate_combination(champion_id, picked, *id))
            .collect()
    }

    /// 装备推荐：英雄×装备为主，叠上「已选强化×装备」的加成。
    pub fn recommend_items(
        &self,
        champion_id: u32,
        picked_augments: &[u32],
        limit: usize,
        min_share: f64,
    ) -> Vec<ItemRecommendation> {
        let Some(ci) = self.champ_index.get(&champion_id).copied() else {
            return Vec::new();
        };
        let ni = self.items.len();
        let champ_base = ci * ni;
        let mut pool_total = 0u64;
        for i in 0..ni {
            pool_total += self.champ_item_n.get(champ_base + i) as u64;
        }
        let mut rows = self.build_item_rows(champ_base, pool_total, min_share, picked_augments);
        if rows.is_empty() {
            return rows;
        }
        let mut by_win: Vec<f64> = rows.iter().map(|r| r.win_rate).collect();
        by_win.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
        let mut by_pick: Vec<f64> = rows.iter().map(|r| r.pick_rate).collect();
        by_pick.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
        for row in rows.iter_mut() {
            row.score = ITEM_WIN_WEIGHT * percentile_of(&by_win, row.win_rate)
                + (1.0 - ITEM_WIN_WEIGHT) * percentile_of(&by_pick, row.pick_rate);
        }
        rows.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .expect("finite")
                .then(b.samples.cmp(&a.samples))
        });
        rows.truncate(limit);
        rows
    }

    /// 快照覆盖的最新游戏版本（versions 里按数字分段比较，取前两段）。
    pub fn latest_patch(&self) -> Option<String> {
        let mut best: Option<&String> = None;
        for key in self.versions.keys() {
            best = Some(match best {
                None => key,
                Some(current) => {
                    let a = version_segments(key);
                    let b = version_segments(current);
                    let mut winner = current;
                    for i in 0..a.len().max(b.len()) {
                        let left = a.get(i).copied().unwrap_or(0);
                        let right = b.get(i).copied().unwrap_or(0);
                        if left > right {
                            winner = key;
                            break;
                        }
                        if left < right {
                            break;
                        }
                    }
                    winner
                }
            });
        }
        best.map(|key| {
            version_segments(key)
                .iter()
                .take(2)
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(".")
        })
    }

    /// 面板三选一排序：按收缩估计胜率降序（无数据排最后，同分保持 offer 顺序）。
    pub fn recommend_cards(
        &self,
        champion_id: u32,
        picked: &[u32],
        offered: &[(u32, String)],
    ) -> Vec<CardRecommendation> {
        let mut rows: Vec<(usize, CardRecommendation)> = offered
            .iter()
            .enumerate()
            .map(|(index, (augment_id, name))| {
                let estimate = self.estimate_combination(champion_id, picked, *augment_id);
                (
                    index,
                    CardRecommendation {
                        augment_id: *augment_id,
                        name: name.clone(),
                        estimate,
                    },
                )
            })
            .collect();
        rows.sort_by(|a, b| {
            let wa = a.1.estimate.win_rate.unwrap_or(f64::NEG_INFINITY);
            let wb = b.1.estimate.win_rate.unwrap_or(f64::NEG_INFINITY);
            wb.partial_cmp(&wa)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// 转成共享契约 rp_core::recommend::RecommendationList（界面/推荐消费用）。
    pub fn recommendation_list(
        &self,
        champion_id: u32,
        picked: &[u32],
        offered: &[(u32, String)],
    ) -> rp_core::recommend::RecommendationList {
        let ranked = self.recommend_cards(champion_id, picked, offered);
        let items = ranked
            .iter()
            .enumerate()
            .map(|(index, card)| {
                let estimate = &card.estimate;
                let mut reasons = vec![
                    format!("level={}", estimate.level.as_str()),
                    format!("samples={}", estimate.samples),
                    format!("confident={}", estimate.confident),
                ];
                if estimate.synthetic {
                    reasons.push("synthetic=log-odds".to_string());
                }
                if estimate.win_rate.is_none() {
                    reasons.push("no-data".to_string());
                }
                rp_core::recommend::Recommendation {
                    augment_id: card.augment_id.to_string(),
                    name: card.name.clone(),
                    score: estimate.win_rate.unwrap_or(0.0),
                    rank: index as u32 + 1,
                    reasons,
                }
            })
            .collect();
        let context = format!(
            "combo champion={champion_id} picked={picked:?} patch={} games={}",
            self.latest_patch().unwrap_or_else(|| "-".to_string()),
            self.games
        );
        rp_core::recommend::RecommendationList {
            items,
            context,
            created_at_unix_ms: rp_core::now_unix_ms(),
        }
    }

    /// 装备推荐（用旧版默认出装池门槛 ITEM_POOL_MIN_SHARE）。
    pub fn recommend_items_default(
        &self,
        champion_id: u32,
        picked_augments: &[u32],
        limit: usize,
    ) -> Vec<ItemRecommendation> {
        self.recommend_items(champion_id, picked_augments, limit, ITEM_POOL_MIN_SHARE)
    }

    fn build_item_rows(
        &self,
        champ_base: usize,
        pool_total: u64,
        min_share: f64,
        picked_augments: &[u32],
    ) -> Vec<ItemRecommendation> {
        let ni = self.items.len();
        let champ_index = champ_base / ni;
        let aug_idx: Vec<usize> = picked_augments
            .iter()
            .filter_map(|id| self.aug_index.get(id).copied())
            .collect();
        let prior = if self.champ_n.get(champ_index) > 0 {
            self.champ_wr.get(champ_index) as f64 / 10000.0
        } else {
            0.5
        };
        let mut out = Vec::new();
        for i in 0..ni {
            let n = self.champ_item_n.get(champ_base + i);
            if n == 0 {
                continue;
            }
            if pool_total > 0 && (n as f64 / pool_total as f64) < min_share {
                continue;
            }
            let base = shrink(
                self.champ_item_wr.get(champ_base + i) as f64 / 10000.0,
                n,
                prior,
                K_ITEM,
            );
            let mut bonus = 0.0f64;
            let mut weight = 0u32;
            for ai in &aug_idx {
                let p = *ai * ni + i;
                let an = self.aug_item_n.get(p);
                if an < AUG_ITEM_MIN_SAMPLES {
                    continue;
                }
                let aug_value = shrink(
                    self.aug_item_wr.get(p) as f64 / 10000.0,
                    an,
                    base,
                    K_AUG_ITEM,
                );
                bonus += aug_value - base;
                weight += 1;
            }
            let aug_bonus = if weight > 0 {
                (bonus / weight as f64) * AUG_ITEM_WEIGHT
            } else {
                0.0
            };
            let win_rate = (base + aug_bonus).clamp(0.01, 0.99);
            if win_rate < prior - ITEM_WINRATE_FLOOR {
                continue;
            }
            if n < ITEM_MIN_SAMPLES {
                continue;
            }
            let pick_rate = if self.item_pick_total > 0.0 {
                self.item_n.get(i) as f64 / self.item_pick_total
            } else {
                0.0
            };
            out.push(ItemRecommendation {
                item_id: self.items[i],
                win_rate,
                samples: n,
                bonus: aug_bonus,
                pick_rate,
                score: ITEM_WIN_WEIGHT * percentile_of(&self.item_win_pool, win_rate)
                    + (1.0 - ITEM_WIN_WEIGHT) * percentile_of(&self.item_pick_pool, pick_rate),
                confident: n >= ComboLevel::Pair.min_samples(),
            });
        }
        out
    }
}

fn version_segments(value: &str) -> Vec<u32> {
    value
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect()
}

/// 样本量加权的收缩：n 越大越信自己的值，越小越靠 prior。
fn shrink(value: f64, n: u32, prior: f64, k: f64) -> f64 {
    let n = n as f64;
    (n * value + k * prior) / (n + k)
}

fn to_logit(p: f64) -> f64 {
    let clamped = p.clamp(1e-6, 1.0 - 1e-6);
    (clamped / (1.0 - clamped)).ln()
}

fn from_logit(value: f64) -> f64 {
    1.0 / (1.0 + (-value).exp())
}

fn is_confident(level: ComboLevel, samples: u32) -> bool {
    if level == ComboLevel::None {
        return false;
    }
    samples >= level.min_samples()
}

fn lower_bound(keys: &[u32], target: u32) -> usize {
    let mut lo = 0usize;
    let mut hi = keys.len();
    while lo < hi {
        let mid = (lo + hi) >> 1;
        if keys[mid] < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn percentile_of(sorted: &[f64], value: f64) -> f64 {
    if sorted.is_empty() || !value.is_finite() {
        return 0.5;
    }
    let mut lo = 0usize;
    let mut hi = sorted.len();
    while lo < hi {
        let mid = (lo + hi) >> 1;
        if sorted[mid] < value {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo as f64 / sorted.len() as f64
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个最小合法快照（2 英雄 / 3 强化 / 2 装备），用于锁定估计口径。
    fn build_synthetic() -> Vec<u8> {
        #[derive(Clone)]
        struct Sec {
            name: &'static str,
            dtype: &'static str,
            shape: Vec<u64>,
            u16_data: Vec<u16>,
            u32_data: Vec<u32>,
        }
        let mut sections: Vec<Sec> = vec![
            Sec {
                name: "augWr",
                dtype: "<u2",
                shape: vec![3],
                u16_data: vec![5000, 5500, 0],
                u32_data: vec![],
            },
            Sec {
                name: "augN",
                dtype: "<u4",
                shape: vec![3],
                u16_data: vec![],
                u32_data: vec![100, 200, 0],
            },
            Sec {
                name: "pairWr",
                dtype: "<u2",
                shape: vec![9],
                u16_data: vec![0; 9],
                u32_data: vec![],
            },
            Sec {
                name: "pairN",
                dtype: "<u4",
                shape: vec![9],
                u16_data: vec![],
                u32_data: vec![0; 9],
            },
            Sec {
                name: "champAugWr",
                dtype: "<u2",
                shape: vec![2, 3],
                u16_data: vec![6000, 0, 0, 0, 0, 0],
                u32_data: vec![],
            },
            Sec {
                name: "champAugN",
                dtype: "<u4",
                shape: vec![2, 3],
                u16_data: vec![],
                u32_data: vec![20, 0, 0, 0, 0, 0],
            },
            Sec {
                name: "champWr",
                dtype: "<u2",
                shape: vec![2],
                u16_data: vec![5100, 4900],
                u32_data: vec![],
            },
            Sec {
                name: "champN",
                dtype: "<u4",
                shape: vec![2],
                u16_data: vec![],
                u32_data: vec![1000, 800],
            },
            Sec {
                name: "itemWr",
                dtype: "<u2",
                shape: vec![2],
                u16_data: vec![5200, 4800],
                u32_data: vec![],
            },
            Sec {
                name: "itemN",
                dtype: "<u4",
                shape: vec![2],
                u16_data: vec![],
                u32_data: vec![5000, 3000],
            },
            Sec {
                name: "champItemWr",
                dtype: "<u2",
                shape: vec![2, 2],
                u16_data: vec![5300, 4700, 5000, 5000],
                u32_data: vec![],
            },
            Sec {
                name: "champItemN",
                dtype: "<u4",
                shape: vec![2, 2],
                u16_data: vec![],
                u32_data: vec![2000, 1500, 1000, 900],
            },
            Sec {
                name: "augItemWr",
                dtype: "<u2",
                shape: vec![3, 2],
                u16_data: vec![5600, 4600, 5000, 5000, 5000, 5000],
                u32_data: vec![],
            },
            Sec {
                name: "augItemN",
                dtype: "<u4",
                shape: vec![3, 2],
                u16_data: vec![],
                u32_data: vec![100, 50, 0, 0, 0, 0],
            },
            Sec {
                name: "l3Champ",
                dtype: "<u2",
                shape: vec![1],
                u16_data: vec![0],
                u32_data: vec![],
            },
            Sec {
                name: "l3A1",
                dtype: "<u2",
                shape: vec![1],
                u16_data: vec![1],
                u32_data: vec![],
            },
            Sec {
                name: "l3A2",
                dtype: "<u2",
                shape: vec![1],
                u16_data: vec![0],
                u32_data: vec![],
            },
            Sec {
                name: "l3Wr",
                dtype: "<u2",
                shape: vec![1],
                u16_data: vec![7000],
                u32_data: vec![],
            },
            Sec {
                name: "l3N",
                dtype: "<u4",
                shape: vec![1],
                u16_data: vec![],
                u32_data: vec![10],
            },
        ];
        let mut offsets = Vec::new();
        let mut body_len = 0usize;
        for sec in &sections {
            let elem = if sec.dtype == "<u2" { 2 } else { 4 };
            let count: u64 = sec.shape.iter().product();
            body_len = (body_len + 3) & !3;
            offsets.push(body_len);
            body_len += count as usize * elem;
        }
        let header = serde_json::json!({
            "format": "synthetic",
            "version": 2,
            "games": 1234,
            "generatedAt": 5678,
            "champs": [100, 200],
            "augs": [1001, 1002, 1003],
            "items": [3001, 3002],
            "sections": sections.iter().enumerate().map(|(i, sec)| serde_json::json!({
                "name": sec.name,
                "dtype": sec.dtype,
                "shape": sec.shape,
                "offset": offsets[i],
                "bytes": (sec.shape.iter().product::<u64>() as usize) * if sec.dtype == "<u2" { 2 } else { 4 },
            })).collect::<Vec<_>>(),
            "versions": {"16.23.1": 1234},
        });
        let mut header_bytes = serde_json::to_vec(&header).expect("header json");
        while !(12 + header_bytes.len()).is_multiple_of(4) {
            header_bytes.push(b' ');
        }
        let mut out = Vec::new();
        out.extend_from_slice(COMBO_MAGIC);
        out.extend_from_slice(&(header_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&header_bytes);
        for (sec, offset) in sections.iter().zip(offsets.iter()) {
            while out.len() < 12 + header_bytes.len() + *offset {
                out.push(0);
            }
            if sec.dtype == "<u2" {
                for v in &sec.u16_data {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            } else {
                for v in &sec.u32_data {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        sections.clear();
        out
    }

    #[test]
    fn parses_synthetic_snapshot_and_estimates() {
        let payload = build_synthetic();
        let snapshot = ComboSnapshot::parse(&payload, "synthetic").expect("parse");
        assert_eq!(snapshot.games, 1234);
        assert_eq!(snapshot.champs, vec![100, 200]);
        assert_eq!(snapshot.augs, vec![1001, 1002, 1003]);
        assert_eq!(snapshot.items, vec![3001, 3002]);
        assert_eq!(snapshot.champion_win_rate(100), Some(0.51));
        assert_eq!(snapshot.champion_win_rate(999), None);

        // 只有全局层：0.5 / 100 样本（英雄 200 没有 champAug 数据）。
        let global = snapshot.estimate_augment(200, None, 1001);
        assert_eq!(global.level, ComboLevel::Global);
        assert_eq!(global.samples, 100);
        assert!((global.win_rate.expect("wr") - 0.5).abs() < 1e-12);
        assert!(global.confident);
        assert!(!global.synthetic);

        // 英雄×强化层：shrink(0.6, 20, 0.5, 30) = 0.54。
        let champ_aug = snapshot.estimate_augment(100, None, 1001);
        assert_eq!(champ_aug.level, ComboLevel::ChampAug);
        assert_eq!(champ_aug.samples, 20);
        assert!((champ_aug.win_rate.expect("wr") - 0.54).abs() < 1e-12);

        // 英雄×强化对层：shrink(0.7, 10, 0.54, 20) = 0.593333...
        let combo = snapshot.estimate_augment(100, Some(1002), 1001);
        assert_eq!(combo.level, ComboLevel::Combo);
        assert_eq!(combo.samples, 10);
        assert!((combo.win_rate.expect("wr") - 0.5933333333333334).abs() < 1e-12);
        assert!(combo.confident);

        // 多张已选：2 张时走 log-odds 合成（第 2 张没有数据，只有第 1 张产生增益）。
        let synthetic = snapshot.estimate_combination(100, &[1002, 1003], 1001);
        assert!(synthetic.synthetic);
        assert_eq!(synthetic.level, ComboLevel::Estimate);
        assert!(synthetic.win_rate.expect("wr") > 0.54);
        assert!(synthetic.win_rate.expect("wr") < 0.6);

        // 装备推荐：item0 胜率高于地板进榜；item1 低于英雄胜率-2pp 被过滤。
        let items = snapshot.recommend_items_default(100, &[], 6);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item_id, 3001);
        assert_eq!(items[0].samples, 2000);
        let base = (2000.0 * 0.53 + 300.0 * 0.51) / 2300.0;
        assert!((items[0].win_rate - base).abs() < 1e-12);
        // 带「升级：耀光」类强化时叠加强化×装备加成（+0.5 权重；1001 有 augItem 数据）。
        let with_aug = snapshot.recommend_items_default(100, &[1001], 6);
        assert_eq!(with_aug.len(), 1);
        let aug_value = (100.0 * 0.56 + 300.0 * base) / 400.0;
        let expected = base + (aug_value - base) * 0.5;
        assert!((with_aug[0].win_rate - expected).abs() < 1e-12);
        assert!(with_aug[0].bonus > 0.0);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut payload = build_synthetic();
        payload[0] = b'X';
        assert!(ComboSnapshot::parse(&payload, "bad").is_err());
        assert!(ComboSnapshot::parse(b"short", "bad").is_err());
    }

    #[test]
    fn loads_gzipped_file() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;
        let payload = build_synthetic();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&payload).expect("gzip write");
        let gz = encoder.finish().expect("gzip finish");
        let path =
            std::env::temp_dir().join(format!("rp-ocr-combo-test-{}.bin", std::process::id()));
        std::fs::write(&path, &gz).expect("write gz");
        let snapshot = ComboSnapshot::load(&path).expect("load gz");
        let _ = std::fs::remove_file(&path);
        assert_eq!(snapshot.games, 1234);
    }

    #[test]
    fn recommends_offered_cards_in_winrate_order() {
        let snapshot = ComboSnapshot::parse(&build_synthetic(), "synthetic").expect("parse");
        let offered = vec![
            (1001u32, "甲".to_string()),
            (1002u32, "乙".to_string()),
            (1003u32, "丙".to_string()),
        ];
        // 未选：1002 全局 0.55 > 1001 英雄×强化 0.54 > 1003 全局 0（无样本）。
        let ranked = snapshot.recommend_cards(100, &[], &offered);
        assert_eq!(
            ranked.iter().map(|row| row.augment_id).collect::<Vec<_>>(),
            vec![1002, 1001, 1003]
        );
        // 已选 1002 时，1001 命中 L3（0.5933）升到第一。
        let ranked = snapshot.recommend_cards(100, &[1002], &offered);
        assert_eq!(ranked[0].augment_id, 1001);
        assert_eq!(ranked[0].estimate.level, ComboLevel::Combo);

        // 共享契约：rank 从 1 起、score 为胜率、reasons 带层级/样本。
        let list = snapshot.recommendation_list(100, &[1002], &offered);
        assert_eq!(list.items.len(), 3);
        assert_eq!(list.items[0].augment_id, "1001");
        assert_eq!(list.items[0].rank, 1);
        assert!((list.items[0].score - 0.5933333333333334).abs() < 1e-12);
        assert!(list.items[0].reasons.iter().any(|r| r == "level=combo"));
        assert!(list.context.contains("champion=100"));
        assert!(list.context.contains("patch=16.23"));
        assert!(list.created_at_unix_ms > 0);
    }

    #[test]
    fn latest_patch_compares_numerically() {
        let snapshot = ComboSnapshot::parse(&build_synthetic(), "synthetic").expect("parse");
        assert_eq!(snapshot.latest_patch().as_deref(), Some("16.23"));
    }
}
