//! 玩法推荐（playstyle augment ranking）：RPA3 对局证据快照 + 旧版 playstyleRank 排序。
//!
//! 对应旧版 hextech/experimental/ 的 pairSnapshot.ts / playstyleRank.ts / bandSupplement.ts：
//! - playstyle-augments.bin.gz（RPA3，gzip 后 43MB）：按英雄分块的 zlib 压缩对局证据；
//!   每块内记录 16B（u16 hero, u8 style, u8 round, u16 selected, u16 id, u32 count, u32 wins），
//!   前 count 条是「候选」、其余是「已选×候选」对局证据；
//! - playstyle-augments.json：清单（sha256/catalog/rarity/catalog.heroes/...）；
//! - band-affinity.bin（RPA3，1.97MB）：乐队（3170-3173）补充证据。
//!
//! 排序口径（旧版注释）：affinity 是历史共现而不是「被 offer 时的选取率」；缺失 pair 向同风格
//! prior 收缩；完全没有观测的候选不给分。score 是展示用 0..100 指数（胜率 80% + 选取 20% 的
//! 池内分位），不是胜率。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use flate2::read::{GzDecoder, ZlibDecoder};
use serde::Deserialize;

use crate::error::{OcrError, Result};
use crate::sha256;

/// RPA3 文件头长度。
const HEADER: usize = 16;
/// 证据记录长度。
const RECORD: usize = 16;
/// 单块解压上限（防御坏数据）。
const MAX_BLOCK_BYTES: usize = 256 * 1024 * 1024;
/// 单文件块数上限。
const MAX_BLOCKS: usize = 1024;

/// 一条证据行（某英雄/风格下某强化的出现次数与胜场）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceRow {
    pub id: u32,
    pub count: u32,
    pub wins: u32,
    pub rarity: u32,
    pub round: Option<u32>,
}

/// 「已选强化 × 候选强化」的共现证据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairEvidence {
    pub selected: u32,
    pub id: u32,
    pub count: u32,
    pub wins: u32,
    pub rarity: u32,
    pub round: Option<u32>,
}

/// 证据行的公共字段（候选行与 pair 行共用排序逻辑）。
trait RowLike {
    fn id(&self) -> u32;
    fn count(&self) -> u32;
    fn wins(&self) -> u32;
    fn rarity(&self) -> u32;
    fn round(&self) -> Option<u32>;
}

impl RowLike for EvidenceRow {
    fn id(&self) -> u32 {
        self.id
    }
    fn count(&self) -> u32 {
        self.count
    }
    fn wins(&self) -> u32 {
        self.wins
    }
    fn rarity(&self) -> u32 {
        self.rarity
    }
    fn round(&self) -> Option<u32> {
        self.round
    }
}

impl RowLike for PairEvidence {
    fn id(&self) -> u32 {
        self.id
    }
    fn count(&self) -> u32 {
        self.count
    }
    fn wins(&self) -> u32 {
        self.wins
    }
    fn rarity(&self) -> u32 {
        self.rarity
    }
    fn round(&self) -> Option<u32> {
        self.round
    }
}

/// 一个英雄×风格的证据集。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StyleEvidence {
    pub hero_id: u32,
    pub style_id: u32,
    pub candidates: Vec<EvidenceRow>,
    pub pairs: Vec<PairEvidence>,
}

/// 一个英雄块的索引项。
#[derive(Debug, Clone, Copy)]
struct HeroBlock {
    offset: usize,
    compressed: usize,
    raw: usize,
    candidates: usize,
}

/// RPA3 对局证据快照（按英雄分块、zlib 压缩）。
#[derive(Debug, Clone)]
pub struct PairSnapshot {
    bytes: Vec<u8>,
    blocks: BTreeMap<u32, HeroBlock>,
    /// 解压后的整块缓存（按英雄，避免重复解压；旧版用 cached.hero 只缓存一个，这里缓存全部较占内存，
    /// 因此只缓存最近一个）。
    cached: std::cell::RefCell<Option<(u32, Vec<u8>)>>,
    pub candidates: usize,
    pub pairs: usize,
    /// 文件 sha256（小写十六进制）。
    pub sha256: String,
}

impl PairSnapshot {
    /// 从 gzip 或未压缩字节加载并校验 sha256。
    pub fn load_bytes(bytes: &[u8], expected_sha256: &str) -> Result<Self> {
        let raw = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut GzDecoder::new(bytes), &mut out)?;
            out
        } else {
            bytes.to_vec()
        };
        Self::parse(&raw, expected_sha256)
    }

    /// 从文件加载（自动识别 gzip）。
    pub fn load_file(path: &Path, expected_sha256: &str) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        Self::load_bytes(&bytes, expected_sha256)
    }

    /// 从已解压字节解析（RPA3 only）。
    pub fn parse(raw: &[u8], expected_sha256: &str) -> Result<Self> {
        let digest = sha256::hex_digest(raw);
        if digest != expected_sha256.to_ascii_lowercase() {
            return Err(OcrError::TablesShape(format!(
                "对局证据快照 sha256 不匹配：{digest} != {expected_sha256}"
            )));
        }
        if raw.len() < HEADER || &raw[0..4] != b"RPA3" {
            return Err(OcrError::TablesShape("对局证据快照不是 RPA3".into()));
        }
        let version = u32::from_le_bytes(raw[4..8].try_into().expect("4B"));
        if version != 3 {
            return Err(OcrError::TablesShape(format!(
                "只支持 RPA3（version=3），实际 {version}"
            )));
        }
        let n = u32::from_le_bytes(raw[8..12].try_into().expect("4B")) as usize;
        let reserved = u32::from_le_bytes(raw[12..16].try_into().expect("4B"));
        if reserved != 0 || n > MAX_BLOCKS {
            return Err(OcrError::TablesShape("RPA3 头非法".into()));
        }
        let index_end = HEADER + n * 20;
        if index_end > raw.len() {
            return Err(OcrError::TablesShape("RPA3 索引越界".into()));
        }
        let mut blocks = BTreeMap::new();
        let mut offset = index_end;
        let mut candidates = 0usize;
        let mut pairs = 0usize;
        for i in 0..n {
            let base = HEADER + i * 20;
            let hero = u16::from_le_bytes(raw[base..base + 2].try_into().expect("2B")) as u32;
            let zero = u16::from_le_bytes(raw[base + 2..base + 4].try_into().expect("2B"));
            let start =
                u32::from_le_bytes(raw[base + 4..base + 8].try_into().expect("4B")) as usize;
            let compressed =
                u32::from_le_bytes(raw[base + 8..base + 12].try_into().expect("4B")) as usize;
            let block_raw =
                u32::from_le_bytes(raw[base + 12..base + 16].try_into().expect("4B")) as usize;
            let count =
                u32::from_le_bytes(raw[base + 16..base + 20].try_into().expect("4B")) as usize;
            if hero == 0
                || zero != 0
                || blocks.contains_key(&hero)
                || start != offset
                || compressed == 0
                || block_raw > MAX_BLOCK_BYTES
                || !block_raw.is_multiple_of(RECORD)
                || count > block_raw / RECORD
                || start + compressed > raw.len()
            {
                return Err(OcrError::TablesShape(format!("RPA3 第 {i} 个块非法")));
            }
            blocks.insert(
                hero,
                HeroBlock {
                    offset: start,
                    compressed,
                    raw: block_raw,
                    candidates: count,
                },
            );
            offset += compressed;
            candidates += count;
            pairs += block_raw / RECORD - count;
        }
        if offset != raw.len() {
            return Err(OcrError::TablesShape(format!(
                "RPA3 块总长 {offset} != 文件 {}",
                raw.len()
            )));
        }
        Ok(Self {
            bytes: raw.to_vec(),
            blocks,
            cached: std::cell::RefCell::new(None),
            candidates,
            pairs,
            sha256: digest,
        })
    }

    /// 英雄块是否存在。
    pub fn has_hero(&self, hero_id: u32) -> bool {
        self.blocks.contains_key(&hero_id)
    }

    /// 英雄 id 列表。
    pub fn hero_ids(&self) -> Vec<u32> {
        self.blocks.keys().copied().collect()
    }

    fn block_bytes(&self, hero_id: u32) -> Result<Option<Vec<u8>>> {
        let Some(block) = self.blocks.get(&hero_id).copied() else {
            return Ok(None);
        };
        if let Some((cached_hero, bytes)) = self.cached.borrow().as_ref() {
            if *cached_hero == hero_id {
                return Ok(Some(bytes.clone()));
            }
        }
        let packed = &self.bytes[block.offset..block.offset + block.compressed];
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut ZlibDecoder::new(packed), &mut raw)?;
        if raw.len() != block.raw {
            return Err(OcrError::TablesShape(format!(
                "英雄 {hero_id} 块解压长度 {} != {}",
                raw.len(),
                block.raw
            )));
        }
        *self.cached.borrow_mut() = Some((hero_id, raw.clone()));
        Ok(Some(raw))
    }

    /// 取某英雄×风格的证据（对应旧版 snapshotStyle；只实现 RPA3/v2 记录口径）。
    pub fn snapshot_style(
        &self,
        hero_id: u32,
        style_id: u32,
        rarities: &HashMap<u32, Option<u32>>,
        include_pairs: bool,
    ) -> Result<StyleEvidence> {
        if hero_id == 0 || hero_id > 65535 || style_id == 0 || style_id > 65535 {
            return Err(OcrError::BadRequest(format!(
                "hero/style 非法：{hero_id}/{style_id}"
            )));
        }
        let Some(raw) = self.block_bytes(hero_id)? else {
            return Ok(StyleEvidence {
                hero_id,
                style_id,
                ..Default::default()
            });
        };
        let total = raw.len() / RECORD;
        let candidate_count = self.blocks.get(&hero_id).map(|b| b.candidates).unwrap_or(0);
        let mut evidence = StyleEvidence {
            hero_id,
            style_id,
            ..Default::default()
        };
        // 记录分两段：前 candidate_count 条是候选、其余是 pair；两段各自按 (hero, style) 升序。
        // 旧版对每段独立做二分定位再遍历，所以这里也必须分段（不能单循环 break，否则候选段
        // 遇到别的风格就提前结束、永远读不到 pair 段）。
        let record_style = |index: usize| -> u32 { raw[index * RECORD + 2] as u32 };
        let first_style_row = |start: usize, end: usize, style: u32| -> usize {
            let (mut lo, mut hi) = (start, end);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if record_style(mid) < style {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        for (section_start, section_end, is_pair) in [
            (0usize, candidate_count.min(total), false),
            (candidate_count.min(total), total, true),
        ] {
            if is_pair && !include_pairs {
                continue;
            }
            let mut index = first_style_row(section_start, section_end, style_id);
            while index < section_end {
                let off = index * RECORD;
                let record_hero =
                    u16::from_le_bytes(raw[off..off + 2].try_into().expect("2B")) as u32;
                let style = raw[off + 2] as u32;
                if record_hero != hero_id || style != style_id {
                    break;
                }
                let round = raw[off + 3] as u32;
                let selected =
                    u16::from_le_bytes(raw[off + 4..off + 6].try_into().expect("2B")) as u32;
                let id = u16::from_le_bytes(raw[off + 6..off + 8].try_into().expect("2B")) as u32;
                let count = u32::from_le_bytes(raw[off + 8..off + 12].try_into().expect("4B"));
                let wins = u32::from_le_bytes(raw[off + 12..off + 16].try_into().expect("4B"));
                let rarity = match rarities.get(&id).copied().flatten() {
                    Some(rarity) => rarity,
                    None => {
                        index += 1;
                        continue;
                    }
                };
                if id == 0
                    || count == 0
                    || wins > count
                    || round > 5
                    || (is_pair && selected == 0)
                    || (!is_pair && selected != 0)
                {
                    return Err(OcrError::TablesShape(format!(
                        "英雄 {hero_id} 风格 {style_id} 第 {index} 条证据非法"
                    )));
                }
                if is_pair {
                    evidence.pairs.push(PairEvidence {
                        selected,
                        id,
                        count,
                        wins,
                        rarity,
                        round: Some(round),
                    });
                } else {
                    evidence.candidates.push(EvidenceRow {
                        id,
                        count,
                        wins,
                        rarity,
                        round: Some(round),
                    });
                }
                index += 1;
            }
        }
        Ok(evidence)
    }
}

/// playstyle-augments.json 清单。
#[derive(Debug, Clone, Deserialize)]
pub struct PlaystyleManifest {
    pub version: u32,
    pub sha256: String,
    pub catalog_sha256: String,
    /// augmentId -> 稀有度（0 银 / 1 金 / 2 棱彩；缺失 = null）。
    #[serde(default)]
    pub rarity: BTreeMap<String, Option<u32>>,
    pub catalog: PlaystyleCatalog,
    #[serde(default)]
    pub win_weight: f64,
    #[serde(default)]
    pub patch: String,
    #[serde(default)]
    pub games: u64,
    #[serde(default)]
    pub players: Option<u64>,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub candidates: u64,
    #[serde(default)]
    pub pairs: u64,
}

/// 英雄×玩法目录。
#[derive(Debug, Clone, Deserialize)]
pub struct PlaystyleCatalog {
    pub heroes: Vec<PlaystyleHero>,
}

/// 一个英雄的玩法候选。
#[derive(Debug, Clone, Deserialize)]
pub struct PlaystyleHero {
    pub hero_id: u32,
    #[serde(default)]
    pub hero: String,
    #[serde(default, rename = "shortName")]
    pub short_name: String,
    #[serde(default)]
    pub default: u32,
    pub options: Vec<PlaystyleOption>,
}

/// 一个玩法候选（风格）。
#[derive(Debug, Clone, Deserialize)]
pub struct PlaystyleOption {
    pub index: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub sources: Vec<u32>,
    #[serde(default)]
    pub n: u64,
    #[serde(default)]
    pub share: f64,
    #[serde(default)]
    pub status: String,
}

impl PlaystyleManifest {
    /// 从 JSON 字节解析。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }

    /// 稀有度查表。
    pub fn rarity_of(&self, augment_id: u32) -> Option<u32> {
        self.rarity.get(&augment_id.to_string()).copied().flatten()
    }

    /// 稀有度表转成 u32 key（供 snapshot_style 使用）。
    pub fn rarity_map(&self) -> HashMap<u32, Option<u32>> {
        self.rarity
            .iter()
            .filter_map(|(k, v)| k.parse::<u32>().ok().map(|id| (id, *v)))
            .collect()
    }

    /// 某英雄的玩法候选。
    pub fn hero(&self, hero_id: u32) -> Option<&PlaystyleHero> {
        self.catalog.heroes.iter().find(|h| h.hero_id == hero_id)
    }
}

/// 一条玩法推荐（字段与旧版 Recommendation 对齐）。
#[derive(Debug, Clone, PartialEq)]
pub struct PlaystyleRecommendation {
    pub id: u32,
    pub affinity: Option<f64>,
    pub historical_win: Option<f64>,
    pub score: Option<f64>,
    pub sample: u32,
    pub share: Option<f64>,
    pub confidence: &'static str,
    pub basis: &'static str,
    pub pair_evidence: Vec<PairSupport>,
}

/// 一条 pair 证据摘要。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairSupport {
    pub selected: u32,
    pub count: u32,
    pub context_count: u32,
}

const AUGMENT_WIN_WEIGHT: f64 = 0.80;
const RARE_REFERENCE_SHARE: f64 = 0.002;
const CONFIDENCE_INTERVAL_WIDTH: f64 = 0.12;
const WIN_SENSITIVITY: f64 = 16.0;
const INDEX_SPREAD: f64 = 4.0;

fn win_interval_width(rate: f64, count: u32) -> f64 {
    let n = count as f64;
    3.92 / (1.0 + 3.8416 / n) * (rate * (1.0 - rate) / n + 3.8416 / (4.0 * n * n)).sqrt()
}

fn evidence_precision(interval_width: f64) -> f64 {
    (CONFIDENCE_INTERVAL_WIDTH / interval_width)
        .powi(2)
        .min(1.0)
}

fn relative_support(count: u32, context_count: u32) -> f64 {
    count as f64 / (count as f64 + RARE_REFERENCE_SHARE * context_count as f64)
}

/// 有界递增的展示指数锚点：让参考池的「加权中位」落在 50 分附近。
pub fn pool_index_anchor(reference: &[f64]) -> Option<f64> {
    let scores: Vec<f64> = reference
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if scores.is_empty() {
        return None;
    }
    let mut low = scores.iter().copied().fold(f64::INFINITY, f64::min).ln();
    let mut high = scores
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max)
        .ln();
    let target = scores.len() as f64 / 2.0;
    for _ in 0..40 {
        if low == high {
            break;
        }
        let midpoint = (low + high) / 2.0;
        let anchor = midpoint.exp();
        let total: f64 = scores.iter().map(|score| score / (score + anchor)).sum();
        if total > target {
            low = midpoint;
        } else {
            high = midpoint;
        }
    }
    Some(((low + high) / 2.0).exp())
}

fn index_with_anchor(score: Option<f64>, anchor: Option<f64>) -> Option<f64> {
    let score = score?;
    let anchor = anchor?;
    if !score.is_finite() || score < 0.0 {
        return None;
    }
    Some(100.0 * (score / (score + anchor)))
}

/// 展示指数（0..100）：与同英雄/风格/稀有度/上下文的参考池比较。
pub fn pilot_recommendation_index(score: Option<f64>, reference: &[f64]) -> Option<f64> {
    index_with_anchor(score, pool_index_anchor(reference))
}

/// 把乐队自动发放的强化从「普通已选」里分离（旧版 normalizePilotSelected）。
pub fn normalize_pilot_selected(selected: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let automatic = [3170u32, 3171, 3172, 3173, 3176];
    let chosen: Vec<u32> = selected
        .iter()
        .copied()
        .filter(|id| !automatic.contains(id))
        .collect();
    let ignored: Vec<u32> = selected
        .iter()
        .copied()
        .filter(|id| automatic.contains(id))
        .collect();
    (chosen, ignored)
}

#[derive(Debug, Clone, Copy)]
struct Count {
    count: u32,
    wins: u32,
}

/// 已选强化对应的上下文计数：(当前轮次, 全部轮次, 当前轮次总数, 全部轮次总数)。
type ContextCounts = (HashMap<u32, Count>, HashMap<u32, Count>, u64, u64);

fn add_count<T: RowLike>(map: &mut HashMap<u32, Count>, row: &T) {
    let entry = map.entry(row.id()).or_insert(Count { count: 0, wins: 0 });
    entry.count += row.count();
    entry.wins += row.wins();
}

fn valid<T: RowLike>(row: &T) -> bool {
    row.id() != 0 && row.count() > 0 && row.wins() <= row.count()
}

/// 核心排序：把候选强化按「历史共现 + 胜率收缩 + 展示指数」排序（旧版 rankPlaystyleAugments）。
pub fn rank_playstyle_augments(
    evidence: &StyleEvidence,
    hero_id: u32,
    style_id: u32,
    selected: &[u32],
    offered: &[u32],
    rarity: u32,
    ordinary_round: Option<usize>,
) -> Result<Vec<PlaystyleRecommendation>> {
    if evidence.hero_id != hero_id || evidence.style_id != style_id {
        return Err(OcrError::BadRequest("hero/style mismatch".into()));
    }
    let unique =
        |values: &[u32]| values.iter().copied().collect::<HashSet<_>>().len() == values.len();
    if !unique(selected) || !unique(offered) || offered.iter().any(|id| selected.contains(id)) {
        return Err(OcrError::BadRequest("invalid request".into()));
    }
    let ordinary_round = ordinary_round.unwrap_or(selected.len());
    let on_round = |round: Option<u32>| round.is_none_or(|r| r as usize == ordinary_round);
    let mut current: HashMap<u32, Count> = HashMap::new();
    let mut all: HashMap<u32, Count> = HashMap::new();
    for row in &evidence.candidates {
        if valid(row) && row.rarity() == rarity {
            add_count(&mut all, row);
            if on_round(row.round()) {
                add_count(&mut current, row);
            }
        }
    }
    if all.is_empty() {
        for row in &evidence.pairs {
            if valid(row) && row.rarity() == rarity {
                add_count(&mut all, row);
                if on_round(row.round()) {
                    add_count(&mut current, row);
                }
            }
        }
    }
    let mut contexts: HashMap<u32, ContextCounts> = HashMap::new();
    for id in selected {
        contexts.insert(*id, (HashMap::new(), HashMap::new(), 0, 0));
    }
    for row in &evidence.pairs {
        let Some((ctx_current, ctx_all, current_total, all_total)) =
            contexts.get_mut(&row.selected)
        else {
            continue;
        };
        if !valid(row) || row.rarity() != rarity {
            continue;
        }
        add_count(ctx_all, row);
        *all_total += row.count() as u64;
        if on_round(row.round()) {
            add_count(ctx_current, row);
            *current_total += row.count() as u64;
        }
    }
    let current_total: u64 = current.values().map(|c| c.count as u64).sum();
    let all_total: u64 = all.values().map(|c| c.count as u64).sum();
    // 旧版 priorMass = max(1, (currentTotal || allTotal) * .01)：currentTotal>0 时用它，否则用 allTotal。
    let prior_mass = (((if current_total > 0 {
        current_total
    } else {
        all_total
    }) as f64)
        * 0.01)
        .max(1.0);
    let reference = if current.is_empty() { &all } else { &current };
    let reference_total = if current_total > 0 {
        current_total
    } else {
        all_total
    };
    let reference_win = if reference_total > 0 {
        reference.values().map(|c| c.wins as f64).sum::<f64>() / reference_total as f64
    } else {
        0.5
    };
    let average_share = 1.0 / reference.len().max(1) as f64;
    let mut ranked: Vec<(usize, PlaystyleRecommendation)> = Vec::with_capacity(offered.len());
    for (ordinal, id) in offered.iter().copied().enumerate() {
        let current_own = current.get(&id).copied();
        let own = current_own.or_else(|| all.get(&id).copied());
        let baseline = own.map(|own| {
            if current_own.is_some() {
                own.count as f64 / current_total as f64
            } else {
                own.count as f64 / all_total as f64
            }
        });
        let mut weighted: Vec<(u32, Count, u64, bool, f64)> = Vec::new();
        if baseline.is_some() {
            for chosen in selected {
                let (ctx_current, ctx_all, ctx_current_total, ctx_all_total) =
                    contexts.get(chosen).expect("context");
                let direct = ctx_current.get(&id).copied();
                let row = direct.or_else(|| ctx_all.get(&id).copied());
                let Some(row) = row else {
                    continue;
                };
                let pooled = direct.is_none();
                let n = if pooled {
                    *ctx_all_total
                } else {
                    *ctx_current_total
                };
                let discount = if pooled { 0.25 } else { 1.0 };
                let rate = (discount * row.count as f64 + prior_mass * baseline.unwrap_or(0.0))
                    / (discount * n as f64 + prior_mass);
                weighted.push((*chosen, row, n, pooled, rate));
            }
        }
        let affinity = baseline.map(|baseline| {
            if selected.is_empty() {
                baseline
            } else {
                let sum: f64 = weighted.iter().map(|(_, _, _, _, rate)| *rate).sum();
                (sum + (selected.len() - weighted.len()) as f64 * baseline) / selected.len() as f64
            }
        });
        let evidence_count: u64 = weighted
            .iter()
            .map(|(_, row, _, _, _)| row.count as u64)
            .sum();
        let historical_win = if selected.is_empty() {
            own.map(|own| own.wins as f64 / own.count as f64)
        } else if evidence_count > 0 {
            Some(
                weighted
                    .iter()
                    .map(|(_, row, _, _, _)| row.wins as f64)
                    .sum::<f64>()
                    / evidence_count as f64,
            )
        } else {
            None
        };
        let sample = if selected.is_empty() {
            own.map(|own| own.count).unwrap_or(0)
        } else {
            weighted
                .iter()
                .map(|(_, row, _, _, _)| row.count)
                .max()
                .unwrap_or(0)
        };
        let share = if selected.is_empty() {
            affinity
        } else if evidence_count > 0 {
            let context_sum: u64 = weighted.iter().map(|(_, _, context, _, _)| *context).sum();
            if context_sum > 0 {
                Some(evidence_count as f64 / context_sum as f64)
            } else {
                None
            }
        } else {
            None
        };
        let coverage = if selected.is_empty() {
            1.0
        } else {
            weighted.len() as f64 / selected.len() as f64
        };
        let basis = if affinity.is_none() {
            "missing"
        } else if weighted.iter().any(|(_, _, _, pooled, _)| *pooled) {
            "pooled-rounds"
        } else if current_own.is_none() || coverage < 1.0 {
            "playstyle-prior"
        } else {
            "exact"
        };
        let interval_width = if sample > 0 && historical_win.is_some() {
            win_interval_width(historical_win.unwrap_or(0.0), sample)
        } else {
            f64::INFINITY
        };
        let confidence = if affinity.is_none() {
            "none"
        } else if basis != "exact" || interval_width > CONFIDENCE_INTERVAL_WIDTH {
            "low"
        } else {
            "exploratory"
        };
        let mut score: Option<f64> = None;
        if let (Some(own), Some(affinity)) = (own, affinity) {
            let own_win = own.wins as f64 / own.count as f64;
            let own_trust = relative_support(
                own.count,
                if current_own.is_some() {
                    current_total
                } else {
                    all_total
                } as u32,
            ) * evidence_precision(win_interval_width(own_win, own.count))
                * if current_own.is_some() { 1.0 } else { 0.25 };
            let prior_win = reference_win + own_trust * (own_win - reference_win);
            let mut effective_win = prior_win;
            if !weighted.is_empty() {
                let mut pair_count = 0.0f64;
                let mut pair_wins = 0.0f64;
                let mut pair_trust = 0.0f64;
                for (_, row, context_count, pooled, _) in &weighted {
                    let round_weight = if *pooled { 0.25 } else { 1.0 };
                    pair_count += row.count as f64 * round_weight;
                    pair_wins += row.wins as f64 * round_weight;
                    let precision = evidence_precision(win_interval_width(
                        row.wins as f64 / row.count as f64,
                        row.count,
                    ));
                    pair_trust = pair_trust.max(
                        relative_support(row.count, *context_count as u32)
                            * precision
                            * round_weight,
                    );
                }
                if pair_count > 0.0 {
                    effective_win += (pair_wins / pair_count - prior_win) * pair_trust * coverage;
                }
            }
            let win_strength = (1.0 + (WIN_SENSITIVITY * (effective_win - 0.5)).tanh()) / 2.0;
            let pick_strength = affinity / (affinity + average_share);
            let blended =
                AUGMENT_WIN_WEIGHT * win_strength + (1.0 - AUGMENT_WIN_WEIGHT) * pick_strength;
            score = Some((INDEX_SPREAD * (blended - 0.5)).exp());
        }
        ranked.push((
            ordinal,
            PlaystyleRecommendation {
                id,
                affinity,
                historical_win,
                score,
                sample,
                share,
                confidence,
                basis,
                pair_evidence: weighted
                    .iter()
                    .map(|(selected, row, context, _, _)| PairSupport {
                        selected: *selected,
                        count: row.count,
                        context_count: *context as u32,
                    })
                    .collect(),
            },
        ));
    }
    ranked.sort_by(|a, b| {
        let missing_a = a.1.affinity.is_none();
        let missing_b = b.1.affinity.is_none();
        if missing_a && missing_b {
            return a.0.cmp(&b.0);
        }
        if missing_a {
            return std::cmp::Ordering::Greater;
        }
        if missing_b {
            return std::cmp::Ordering::Less;
        }
        b.1.score
            .unwrap_or(0.0)
            .partial_cmp(&a.1.score.unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    Ok(ranked.into_iter().map(|(_, row)| row).collect())
}

/// 带展示指数的面板排序（旧版 rankPilotWithIndex）：先按稀有度池过滤候选，再对 offered 排序。
#[allow(clippy::too_many_arguments)]
pub fn rank_pilot_with_index(
    evidence: &StyleEvidence,
    hero_id: u32,
    style_id: u32,
    selected: &[u32],
    offered: &[u32],
    rarity: u32,
    hero_pool: Option<&HashSet<u32>>,
    ordinary_round: Option<usize>,
) -> Result<Vec<(PlaystyleRecommendation, Option<f64>)>> {
    let in_hero_pool = |id: u32| hero_pool.is_none_or(|pool| pool.contains(&id));
    let mut candidates: HashSet<u32> = HashSet::new();
    for row in &evidence.candidates {
        if in_hero_pool(row.id) && row.rarity == rarity && !selected.contains(&row.id) {
            candidates.insert(row.id);
        }
    }
    for row in &evidence.pairs {
        if in_hero_pool(row.id)
            && row.rarity == rarity
            && selected.contains(&row.selected)
            && !selected.contains(&row.id)
        {
            candidates.insert(row.id);
        }
    }
    let mut all_offered: Vec<u32> = candidates.iter().copied().collect();
    for id in offered {
        if !candidates.contains(id) {
            all_offered.push(*id);
        }
    }
    let pool = rank_playstyle_augments(
        evidence,
        hero_id,
        style_id,
        selected,
        &all_offered,
        rarity,
        ordinary_round,
    )?;
    let by_id: HashMap<u32, PlaystyleRecommendation> =
        pool.into_iter().map(|row| (row.id, row)).collect();
    let mut scored: Vec<(usize, PlaystyleRecommendation)> = offered
        .iter()
        .enumerate()
        .filter_map(|(ordinal, id)| by_id.get(id).cloned().map(|row| (ordinal, row)))
        .collect();
    scored.sort_by(|a, b| {
        let sa = a.1.score.unwrap_or(-1.0);
        let sb = b.1.score.unwrap_or(-1.0);
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    let reference: Vec<f64> = by_id
        .values()
        .filter(|row| candidates.contains(&row.id))
        .filter_map(|row| row.score)
        .collect();
    let anchor = pool_index_anchor(&reference);
    Ok(scored
        .into_iter()
        .map(|(_, mut row)| {
            if row.confidence != "none" && reference.len() < 5 {
                row.confidence = "low";
            }
            let index = index_with_anchor(row.score, anchor);
            (row, index)
        })
        .collect())
}

/// 乐队补充证据（band-affinity.bin，RPA3）。
#[derive(Debug, Clone)]
pub struct BandSupplement {
    pub snapshot: PairSnapshot,
    /// 基础稀有度 + 乐队稀有度（3170-3173 = 3）。
    pub rarity: HashMap<u32, Option<u32>>,
}

impl BandSupplement {
    /// 从目录加载 band-affinity.json + band-affinity.bin（旧版 loadBandSupplement 口径）。
    pub fn load_dir(
        dir: &Path,
        catalog_sha256: &str,
        base_rarity: &BTreeMap<String, Option<u32>>,
        base_snapshot_sha256: Option<&str>,
        expected_patch: &str,
    ) -> Result<Option<Self>> {
        let manifest_path = dir.join("band-affinity.json");
        if !manifest_path.exists() {
            return Ok(None);
        }
        #[derive(Deserialize)]
        struct BandManifest {
            version: u32,
            patch: String,
            catalog_sha256: String,
            #[serde(default)]
            base_snapshot_sha256: Option<String>,
            sha256: String,
            #[serde(default)]
            rarity: BTreeMap<String, Option<u32>>,
        }
        let manifest: BandManifest = serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
        if manifest.version != 1
            || manifest.patch != expected_patch
            || manifest.catalog_sha256 != catalog_sha256
        {
            return Err(OcrError::TablesShape(
                "band-affinity 清单 version/patch/catalog 不匹配".into(),
            ));
        }
        if let Some(base) = base_snapshot_sha256 {
            if manifest.base_snapshot_sha256.as_deref() != Some(base) {
                return Err(OcrError::TablesShape("band-affinity 基础快照不匹配".into()));
            }
        }
        let band_ids = [3170u32, 3171, 3172, 3173];
        if manifest.rarity.len() != 4
            || !band_ids
                .iter()
                .all(|id| manifest.rarity.get(&id.to_string()).copied().flatten() == Some(3))
        {
            return Err(OcrError::TablesShape("band-affinity 稀有度池非法".into()));
        }
        let snapshot = PairSnapshot::load_file(&dir.join("band-affinity.bin"), &manifest.sha256)?;
        let mut rarity: HashMap<u32, Option<u32>> = base_rarity
            .iter()
            .filter_map(|(k, v)| k.parse::<u32>().ok().map(|id| (id, *v)))
            .collect();
        for (k, v) in &manifest.rarity {
            if let Ok(id) = k.parse::<u32>() {
                rarity.insert(id, *v);
            }
        }
        Ok(Some(Self { snapshot, rarity }))
    }

    /// 乐队补充证据：只保留乐队强化相关行（旧版 bandStyleEvidence）。
    pub fn style_evidence(
        &self,
        hero_id: u32,
        style_id: u32,
        include_pairs: bool,
    ) -> Result<StyleEvidence> {
        let evidence =
            self.snapshot
                .snapshot_style(hero_id, style_id, &self.rarity, include_pairs)?;
        let is_band = |id: u32| (3170..=3173).contains(&id);
        // 旧版 bandStyleEvidence：乐队候选行一律去掉 round；pair 行只有「候选是乐队」时去掉 round。
        Ok(StyleEvidence {
            hero_id: evidence.hero_id,
            style_id: evidence.style_id,
            candidates: evidence
                .candidates
                .into_iter()
                .filter(|row| is_band(row.id))
                .map(|mut row| {
                    row.round = None;
                    row
                })
                .collect(),
            pairs: evidence
                .pairs
                .into_iter()
                .filter(|row| is_band(row.id) || is_band(row.selected))
                .map(|mut row| {
                    if is_band(row.id) {
                        row.round = None;
                    }
                    row
                })
                .collect(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_pilot_selected_separates_band_automatic() {
        let (chosen, ignored) = normalize_pilot_selected(&[1002, 3170, 3176, 1004]);
        assert_eq!(chosen, vec![1002, 1004]);
        assert_eq!(ignored, vec![3170, 3176]);
        let (chosen, ignored) = normalize_pilot_selected(&[]);
        assert!(chosen.is_empty() && ignored.is_empty());
    }

    #[test]
    fn index_anchor_is_monotonic_and_bounded() {
        let reference = vec![0.5f64, 1.0, 2.0, 4.0];
        let anchor = pool_index_anchor(&reference).expect("anchor");
        assert!(anchor > 0.0 && anchor.is_finite());
        let low = pilot_recommendation_index(Some(0.25), &reference).expect("low");
        let mid = pilot_recommendation_index(Some(2.0), &reference).expect("mid");
        let high = pilot_recommendation_index(Some(8.0), &reference).expect("high");
        assert!(low < mid && mid < high);
        assert!((0.0..100.0).contains(&low) && (0.0..100.0).contains(&high));
        assert!(pilot_recommendation_index(None, &reference).is_none());
        assert!(pool_index_anchor(&[]).is_none());
    }

    #[test]
    fn win_interval_width_shrinks_with_more_samples() {
        assert!(win_interval_width(0.5, 10) > win_interval_width(0.5, 1000));
        assert!(win_interval_width(0.5, 1000) > 0.0);
        // 越接近 0/1 区间越窄。
        assert!(win_interval_width(0.5, 100) > win_interval_width(0.95, 100));
    }

    #[test]
    fn evidence_row_validity() {
        let good = EvidenceRow {
            id: 1002,
            count: 10,
            wins: 4,
            rarity: 1,
            round: Some(0),
        };
        assert!(valid(&good));
        let mut bad = good;
        bad.wins = 11;
        assert!(!valid(&bad));
        bad.wins = 0;
        bad.count = 0;
        assert!(!valid(&bad));
    }
}
