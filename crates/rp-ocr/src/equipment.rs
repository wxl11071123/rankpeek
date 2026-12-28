//! v2 分片装备推荐（enemy equipment pilot）的离线复刻。
//!
//! 对应旧版 hextech/experimental/enemyEquipmentRank.ts：
//! - 每个英雄一个分片目录（equipment/<championId>/）：runtime.json.gz（清单/词表/候选组）+
//!   choose.pack.gz（亲和模型）+ win.pack.gz（胜率模型），两个 pack 都是 RPPK v1；
//! - 153 维特征 = [stage, route, coreId] + 115 个已选强化 one-hot + 35 个敌方出装编码；
//! - 5 个敌方背包（各 7 格，物品按 id 升序、组间字典序排序）经词表编码成 35 维；
//! - 两个模型分别打分 -> 各自做秩变换 -> 按 winWeight 加权 -> 取最高分候选组 -> 从组内
//!   选最完整的出装（base + 已选强化对应的 pair 变体，log1p 样本 + 0.75 截断 log 比值）。
//!
//! 本轮只做离线复刻与对拍，不接 UI/worker。

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use flate2::read::GzDecoder;
use serde::Deserialize;

use crate::error::{OcrError, Result};
use crate::modelpack::format::{parse_pack, PackViews};
use crate::modelpack::tree::evaluate_rows;

/// 已选强化里这些 id 不参与模型（乐队标记/自动发放等）。
const EXCLUDED_AUGMENTS: &[u32] = &[1237, 1238, 1243, 12317, 1337, 3176];
/// 敌方背包里忽略的物品（回城/饰品等非出装）。
const IGNORED_ITEMS: &[u32] = &[2052, 220013];
/// 每个敌方背包格数。
const INVENTORY_SLOTS: usize = 7;
/// 敌方人数。
const ENEMY_COUNT: usize = 5;

/// runtime.json.gz 的清单。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentPilotArtifact {
    pub format: String,
    pub hero_id: u32,
    #[serde(default)]
    pub patch: String,
    /// 胜率模型权重（0..1）。
    pub win_weight: f64,
    /// 训练用强化 id 表（one-hot 顺序）。
    pub augment_ids: Vec<u32>,
    /// 敌方物品 id -> 词表下标。
    pub enemy_item_vocabulary: BTreeMap<String, u32>,
    /// 候选物品 id -> 游戏内 id 列表（取第一个）。
    pub item_ids: Vec<Vec<u32>>,
    /// "stage:route" -> 候选出装组。
    pub groups: BTreeMap<String, Vec<EquipmentCore>>,
    #[serde(default)]
    pub catalog_sha256: String,
}

/// 一个候选出装组（core）。
#[derive(Debug, Clone, Deserialize)]
pub struct EquipmentCore {
    pub id: u32,
    pub total: u64,
    /// 基础出装变体：[(物品词表下标列表, 样本数)]。
    pub base: Vec<(Vec<u32>, u64)>,
    /// 已选强化 -> 该组内的条件变体。
    #[serde(default)]
    pub pairs: BTreeMap<String, EquipmentPair>,
}

/// 强化条件下的出装变体。
#[derive(Debug, Clone, Deserialize)]
pub struct EquipmentPair {
    pub total: u64,
    pub extra: Vec<(Vec<u32>, u64)>,
    pub counts: Vec<(Vec<u32>, u64)>,
}

/// 一次敌方出装预测的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct EnemyEquipmentRank {
    pub stage: u32,
    pub route: u32,
    /// 选中的候选组 id。
    pub core: u32,
    /// 预测的敌方成品出装（游戏 itemId）。
    pub items: Vec<u32>,
    pub count: u64,
    /// choose 模型原始 margin（按候选组顺序）。
    pub affinity: Vec<f64>,
    /// win 模型原始 margin。
    pub victory: Vec<f64>,
    /// 加权秩分数。
    pub score: Vec<f64>,
    /// 阶段 2 + finishedIds 时的最终出装（可选）。
    pub final_items: Option<Vec<u32>>,
    pub final_count: Option<u64>,
}

/// 一个英雄的 v2 装备分片（两个 RPPK 模型 + 清单）。
#[derive(Debug, Clone)]
pub struct EquipmentShard {
    pub artifact: EquipmentPilotArtifact,
    pub choose: PackViews,
    pub win: PackViews,
    /// 153 维特征宽度。
    pub feature_width: usize,
}

impl EquipmentShard {
    /// 从分片目录加载（runtime.json.gz / choose.pack.gz / win.pack.gz；也接受未压缩文件）。
    pub fn load_dir(dir: &Path) -> Result<Self> {
        let runtime = read_gzip_or_plain(&dir.join("runtime.json.gz"), &dir.join("runtime.json"))?;
        let artifact: EquipmentPilotArtifact = serde_json::from_slice(&runtime)?;
        if artifact.format != "rankpeek-enemy-equipment-pilot-v1" {
            return Err(OcrError::ModelShape(format!(
                "未知的装备分片格式：{}",
                artifact.format
            )));
        }
        if !(0.0..=1.0).contains(&artifact.win_weight) {
            return Err(OcrError::ModelShape(format!(
                "winWeight 非法：{}",
                artifact.win_weight
            )));
        }
        let choose = load_pack(&dir.join("choose.pack"))?;
        let win = load_pack(&dir.join("win.pack"))?;
        let feature_width = 3 + artifact.augment_ids.len() + ENEMY_COUNT * INVENTORY_SLOTS;
        if choose.n_features() != feature_width || win.n_features() != feature_width {
            return Err(OcrError::ModelShape(format!(
                "装备模型特征宽度不符：choose={} win={} 期望={feature_width}",
                choose.n_features(),
                win.n_features()
            )));
        }
        Ok(Self {
            artifact,
            choose,
            win,
            feature_width,
        })
    }

    /// 编码 5 个敌方背包（各最多 7 件）成 35 维词表下标（0 = 空格）。
    pub fn encode_opponent_equipment(&self, inventories: &[Vec<u32>]) -> Result<Vec<f32>> {
        encode_opponent_equipment(inventories, &self.artifact.enemy_item_vocabulary)
    }

    /// 预测某个 slot/route 下敌方最可能的成品出装。
    ///
    /// - slot: 装备栏位 0..6（0-2 前期、3 中期、4-6 后期）；
    /// - route: 玩法 route（1..，取分片清单里的 groups 键）；
    /// - selected: 已选强化 augmentId（内部去重并剔除乐队标记）；
    /// - inventories: 5 个敌方背包；
    /// - finished_ids: 成品装备 id 集合（阶段 2 时用于选最终六神装；可 None）。
    pub fn rank(
        &self,
        slot: u32,
        route: u32,
        selected: &[u32],
        inventories: &[Vec<u32>],
        finished_ids: Option<&HashSet<u32>>,
    ) -> Result<Option<EnemyEquipmentRank>> {
        let stage = equipment_phase(slot)?;
        let key = format!("{stage}:{route}");
        let Some(cores) = self.artifact.groups.get(&key) else {
            return Ok(None);
        };
        if cores.is_empty() {
            return Ok(None);
        }
        let context: Vec<u32> = {
            let mut seen = HashSet::new();
            selected
                .iter()
                .copied()
                .filter(|id| !EXCLUDED_AUGMENTS.contains(id))
                .filter(|id| seen.insert(*id))
                .collect()
        };
        let selected_set: HashSet<u32> = context.iter().copied().collect();
        let mut shared: Vec<f32> = Vec::with_capacity(self.feature_width - 3);
        for id in &self.artifact.augment_ids {
            shared.push(if selected_set.contains(id) { 1.0 } else { 0.0 });
        }
        shared.extend(self.encode_opponent_equipment(inventories)?);
        let width = self.feature_width;
        let mut rows = vec![0.0f32; width * cores.len()];
        for (index, core) in cores.iter().enumerate() {
            let base = index * width;
            rows[base] = stage as f32;
            rows[base + 1] = route as f32;
            rows[base + 2] = core.id as f32;
            rows[base + 3..base + width].copy_from_slice(&shared);
        }
        let mut affinity = vec![0.0f64; cores.len()];
        evaluate_rows(&self.choose, &rows, cores.len(), &mut affinity)?;
        let mut victory = vec![0.0f64; cores.len()];
        evaluate_rows(&self.win, &rows, cores.len(), &mut victory)?;
        let affinity_rank = ranks(&affinity);
        let victory_rank = ranks(&victory);
        let score: Vec<f64> = (0..cores.len())
            .map(|i| {
                round12(
                    (1.0 - self.artifact.win_weight) * affinity_rank[i]
                        + self.artifact.win_weight * victory_rank[i],
                )
            })
            .collect();
        let mut best_index = 0usize;
        let mut best_score = f64::NEG_INFINITY;
        for (i, value) in score.iter().enumerate() {
            if *value > best_score {
                best_score = *value;
                best_index = i;
            }
        }
        let Some((inventory, count)) = select_inventory(&cores[best_index], &context, None) else {
            return Err(OcrError::ModelShape("候选组里没有合法出装".into()));
        };
        let items: Vec<u32> = inventory
            .iter()
            .map(|slot_index| {
                self.artifact
                    .item_ids
                    .get(*slot_index as usize - 1)
                    .and_then(|ids| ids.first().copied())
                    .ok_or_else(|| OcrError::ModelShape(format!("物品下标越界：{slot_index}")))
            })
            .collect::<Result<_>>()?;
        let (final_items, final_count) = match finished_ids {
            Some(finished) if stage == 2 => {
                let mut order: Vec<usize> = (0..cores.len()).collect();
                order.sort_by(|a, b| {
                    score[*b]
                        .partial_cmp(&score[*a])
                        .expect("finite")
                        .then(a.cmp(b))
                });
                let ordered: Vec<EquipmentCore> = order.iter().map(|i| cores[*i].clone()).collect();
                match select_finished_inventory(
                    &ordered,
                    &context,
                    &self.artifact.item_ids,
                    finished,
                ) {
                    Some((items, count)) => (Some(items), Some(count)),
                    None => (None, None),
                }
            }
            _ => (None, None),
        };
        Ok(Some(EnemyEquipmentRank {
            stage,
            route,
            core: cores[best_index].id,
            items,
            count,
            affinity,
            victory,
            score,
            final_items,
            final_count,
        }))
    }
}

/// 编码 5 个敌方背包（各最多 7 件）成 35 维词表下标（0 = 空格）。
///
/// 口径（与训练端一致）：过滤非出装物品 -> 升序 -> 补 0 到 7 格 -> 5 组按字典序排序 ->
/// 展平 -> 物品 id 查词表（查不到用 1）。
pub fn encode_opponent_equipment(
    inventories: &[Vec<u32>],
    vocabulary: &BTreeMap<String, u32>,
) -> Result<Vec<f32>> {
    if inventories.len() != ENEMY_COUNT {
        return Err(OcrError::BadRequest(format!(
            "敌方背包必须是 {ENEMY_COUNT} 组，实际 {}",
            inventories.len()
        )));
    }
    let mut groups: Vec<Vec<u32>> = Vec::with_capacity(ENEMY_COUNT);
    for inventory in inventories {
        if inventory.len() > INVENTORY_SLOTS {
            return Err(OcrError::BadRequest(format!(
                "敌方背包最多 {INVENTORY_SLOTS} 件，实际 {}",
                inventory.len()
            )));
        }
        if inventory.contains(&0) {
            return Err(OcrError::BadRequest("敌方背包物品 id 不能为 0".into()));
        }
        let mut items: Vec<u32> = inventory
            .iter()
            .copied()
            .filter(|id| !IGNORED_ITEMS.contains(id))
            .collect();
        items.sort_unstable();
        items.resize(INVENTORY_SLOTS, 0);
        groups.push(items);
    }
    groups.sort();
    let mut out = Vec::with_capacity(ENEMY_COUNT * INVENTORY_SLOTS);
    for group in &groups {
        for id in group {
            if *id == 0 {
                out.push(0.0);
            } else {
                let code = vocabulary.get(&id.to_string()).copied().unwrap_or(1);
                out.push(code as f32);
            }
        }
    }
    Ok(out)
}

/// 装备栏位 -> 阶段（0/1/2）。
pub fn equipment_phase(slot: u32) -> Result<u32> {
    if slot > 6 {
        return Err(OcrError::BadRequest(format!("装备栏位非法：{slot}")));
    }
    Ok(if slot <= 2 {
        0
    } else if slot == 3 {
        1
    } else {
        2
    })
}

fn load_pack(plain: &Path) -> Result<PackViews> {
    let gz = plain.with_extension("pack.gz");
    if gz.exists() {
        let mut raw = Vec::new();
        let file = std::fs::File::open(&gz)?;
        std::io::Read::read_to_end(&mut GzDecoder::new(file), &mut raw)?;
        return parse_pack(&raw, true);
    }
    let raw = std::fs::read(plain)?;
    parse_pack(&raw, true)
}

fn read_gzip_or_plain(gz: &Path, plain: &Path) -> Result<Vec<u8>> {
    if gz.exists() {
        let mut out = Vec::new();
        let file = std::fs::File::open(gz)?;
        std::io::Read::read_to_end(&mut GzDecoder::new(file), &mut out)?;
        return Ok(out);
    }
    Ok(std::fs::read(plain)?)
}

/// 秩变换：升序排名归一化到 0..1，同分取中位秩。
fn ranks(scores: &[f64]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|a, b| {
        scores[*a]
            .partial_cmp(&scores[*b])
            .expect("finite")
            .then(a.cmp(b))
    });
    let mut result = vec![0.0f64; scores.len()];
    let mut start = 0usize;
    while start < order.len() {
        let mut end = start + 1;
        while end < order.len() && scores[order[start]] == scores[order[end]] {
            end += 1;
        }
        let rank = ((start + end - 1) as f64 / 2.0) / (order.len() as f64 - 1.0).max(1.0);
        for item in &order[start..end] {
            result[*item] = rank;
        }
        start = end;
    }
    result
}

fn round12(value: f64) -> f64 {
    (value * 1e12).round() / 1e12
}

/// 出装过滤回调（阶段 2 只接受成品装）。
type InventoryAccept<'a> = &'a dyn Fn(&[u32]) -> bool;

/// 从候选组里选最完整的出装（base + 已选强化的 pair 变体）。
fn select_inventory(
    core: &EquipmentCore,
    selected: &[u32],
    accept: Option<InventoryAccept<'_>>,
) -> Option<(Vec<u32>, u64)> {
    let mut variants: Vec<(String, (Vec<u32>, u64))> = Vec::new();
    let mut push = |items: &[u32], count: u64| {
        let key = items
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(",");
        if let Some(entry) = variants.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = (items.to_vec(), count);
        } else {
            variants.push((key, (items.to_vec(), count)));
        }
    };
    for (items, count) in &core.base {
        push(items, *count);
    }
    let mut sorted_selected: Vec<u32> = selected.to_vec();
    sorted_selected.sort_unstable();
    let pairs: Vec<&EquipmentPair> = sorted_selected
        .iter()
        .filter_map(|id| core.pairs.get(&id.to_string()))
        .collect();
    for pair in &pairs {
        for (items, count) in &pair.extra {
            push(items, *count);
        }
    }
    let counts: Vec<Vec<(String, u64)>> = pairs
        .iter()
        .map(|pair| {
            pair.counts
                .iter()
                .map(|(items, count)| {
                    (
                        items
                            .iter()
                            .map(|v| v.to_string())
                            .collect::<Vec<_>>()
                            .join(","),
                        *count,
                    )
                })
                .collect()
        })
        .collect();
    let mut best: Option<(Vec<u32>, u64)> = None;
    let mut best_score = f64::NEG_INFINITY;
    for (key, (items, n)) in &variants {
        if items.len() > 6 {
            continue;
        }
        if let Some(accept) = accept {
            if !accept(items) {
                continue;
            }
        }
        let length_difference = match (&best, accept.is_some()) {
            (Some((best_items, _)), true) => items.len() as i64 - best_items.len() as i64,
            _ => 0,
        };
        if length_difference < 0 {
            continue;
        }
        let mut score = (1.0 + *n as f64).ln();
        for (index, pair) in pairs.iter().enumerate() {
            let prior = pair.total as f64 / core.total as f64;
            let matched = counts[index]
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| *v)
                .unwrap_or(0);
            let estimate = (matched as f64 + 10.0 * prior) / (*n as f64 + 10.0);
            score += 0.75 * (estimate.max(1e-12) / prior).ln().clamp(-3.0, 3.0);
        }
        let score = round12(score);
        let better = if length_difference > 0 || score > best_score {
            true
        } else if score == best_score {
            match &best {
                Some((best_items, best_n)) => {
                    *n > *best_n || (*n == *best_n && compare_items(items, best_items).is_gt())
                }
                None => true,
            }
        } else {
            false
        };
        if better {
            best_score = score;
            best = Some((items.clone(), *n));
        }
    }
    best
}

/// 阶段 2 的最终六神装：按模型分数排序后，找最完整的成品出装。
fn select_finished_inventory(
    cores: &[EquipmentCore],
    selected: &[u32],
    item_ids: &[Vec<u32>],
    finished_ids: &HashSet<u32>,
) -> Option<(Vec<u32>, u64)> {
    let is_finished = |items: &[u32]| {
        items.len() >= 3
            && items.iter().all(|item| {
                item_ids
                    .get(*item as usize - 1)
                    .and_then(|ids| ids.first())
                    .is_some_and(|id| finished_ids.contains(id))
            })
    };
    let mut best: Option<(Vec<u32>, u64)> = None;
    for core in cores {
        let Some((items, count)) = select_inventory(core, selected, Some(&is_finished)) else {
            continue;
        };
        let better = match &best {
            None => true,
            Some((best_items, _)) => items.len() > best_items.len(),
        };
        if better {
            best = Some((items, count));
            if best.as_ref().is_some_and(|(items, _)| items.len() == 6) {
                break;
            }
        }
    }
    best.map(|(items, count)| {
        let mapped: Vec<u32> = items
            .iter()
            .map(|item| {
                item_ids
                    .get(*item as usize - 1)
                    .and_then(|ids| ids.first().copied())
                    .unwrap_or(0)
            })
            .collect();
        (mapped, count)
    })
}

fn compare_items(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    for (left, right) in a.iter().zip(b.iter()) {
        if left != right {
            return left.cmp(right);
        }
    }
    a.len().cmp(&b.len())
}

/// v2 分片目录的发布清单（equipment/verification.json）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentVerification {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub patch: String,
    pub catalog_sha256: String,
    #[serde(default)]
    pub source_eligible_games: u64,
    #[serde(default)]
    pub win_weight: f64,
    pub bytes: u64,
    pub heroes: Vec<EquipmentHeroVerification>,
    #[serde(default)]
    pub failures: Vec<serde_json::Value>,
}

/// 一个英雄分片的发布校验信息。
#[derive(Debug, Clone, Deserialize)]
pub struct EquipmentHeroVerification {
    pub id: u32,
    #[serde(default)]
    pub routes: Vec<u32>,
    /// [stage, route] 覆盖对。
    #[serde(default)]
    pub coverage: Vec<(u32, u32)>,
    pub bytes: u64,
}

/// equipment/ 目录（173 个英雄分片 + items.json 合法物品目录 + verification.json）。
#[derive(Debug, Clone)]
pub struct EquipmentCatalog {
    pub verification: EquipmentVerification,
    /// items.json：v2 合法/可展示物品目录。
    pub legal_items: Vec<u32>,
    legal_item_set: HashSet<u32>,
    root: std::path::PathBuf,
}

/// 单个分片的校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardValidation {
    pub hero_id: u32,
    pub feature_width: usize,
    /// 该英雄模型用的已选强化槽数（augmentIds 长度，逐英雄不同）。
    pub augment_slots: usize,
    /// 候选组总数（所有 stage:route）。
    pub cores: usize,
    pub groups: usize,
    /// 分片模型词表大小（含非推荐池的散件）。
    pub model_items: usize,
    /// 模型词表里属于 items.json 合法目录的件数。
    pub legal_items_in_vocab: usize,
    /// 分片里出现的 route。
    pub routes: Vec<u32>,
    /// 非空即校验失败（catalog sha / 文件字节 / 词表 / route 覆盖）。
    pub issues: Vec<String>,
}

impl EquipmentCatalog {
    /// 从 equipment/ 根目录加载（verification.json + items.json）。
    pub fn load(dir: &Path) -> Result<Self> {
        let verification: EquipmentVerification =
            serde_json::from_slice(&std::fs::read(dir.join("verification.json"))?)?;
        let legal_items: Vec<u32> =
            serde_json::from_slice(&std::fs::read(dir.join("items.json"))?)?;
        let legal_item_set: HashSet<u32> = legal_items.iter().copied().collect();
        Ok(Self {
            verification,
            legal_items,
            legal_item_set,
            root: dir.to_path_buf(),
        })
    }

    /// 分片根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 该物品是否在 v2 合法目录（items.json）里。
    pub fn is_legal_item(&self, item_id: u32) -> bool {
        self.legal_item_set.contains(&item_id)
    }

    /// 全部英雄 id（verification.json 顺序）。
    pub fn hero_ids(&self) -> Vec<u32> {
        self.verification.heroes.iter().map(|h| h.id).collect()
    }

    /// 某英雄的发布校验信息。
    pub fn hero(&self, hero_id: u32) -> Option<&EquipmentHeroVerification> {
        self.verification.heroes.iter().find(|h| h.id == hero_id)
    }

    /// 某英雄的分片目录。
    pub fn shard_dir(&self, hero_id: u32) -> std::path::PathBuf {
        self.root.join(hero_id.to_string())
    }

    /// 只做文件级校验（不解析模型）：3 个分片文件存在且字节数之和等于 verification.bytes。
    pub fn validate_files(&self, hero_id: u32) -> Result<Vec<String>> {
        let Some(hero) = self.hero(hero_id) else {
            return Ok(vec![format!("verification 里没有英雄 {hero_id}")]);
        };
        let dir = self.shard_dir(hero_id);
        let mut issues = Vec::new();
        let mut total = 0u64;
        for name in ["runtime.json.gz", "choose.pack.gz", "win.pack.gz"] {
            match std::fs::metadata(dir.join(name)) {
                Ok(meta) => total += meta.len(),
                Err(_) => issues.push(format!("英雄 {hero_id} 缺文件 {name}")),
            }
        }
        if total != hero.bytes {
            issues.push(format!(
                "英雄 {hero_id} 分片字节 {total} != verification {}",
                hero.bytes
            ));
        }
        Ok(issues)
    }

    /// 解析一个分片并做完整校验（catalog sha / 词表 / route 覆盖 / items.json 合法目录）。
    pub fn validate_shard(&self, hero_id: u32) -> Result<ShardValidation> {
        let shard = EquipmentShard::load_dir(&self.shard_dir(hero_id))?;
        let mut issues = self.validate_files(hero_id)?;
        if shard.artifact.catalog_sha256 != self.verification.catalog_sha256 {
            issues.push(format!(
                "英雄 {hero_id} catalog sha 不一致：{} != {}",
                shard.artifact.catalog_sha256, self.verification.catalog_sha256
            ));
        }
        let vocabulary: HashSet<u32> = shard
            .artifact
            .enemy_item_vocabulary
            .keys()
            .filter_map(|k| k.parse::<u32>().ok())
            .collect();
        let firsts: HashSet<u32> = shard
            .artifact
            .item_ids
            .iter()
            .filter_map(|ids| ids.first().copied())
            .collect();
        let legal_in_vocab = self
            .legal_items
            .iter()
            .filter(|id| vocabulary.contains(id))
            .count();
        let legal_in_firsts = self
            .legal_items
            .iter()
            .filter(|id| firsts.contains(id))
            .count();
        if legal_in_vocab != self.legal_items.len() {
            issues.push(format!(
                "英雄 {hero_id} items.json 有 {} 件不在模型词表",
                self.legal_items.len() - legal_in_vocab
            ));
        }
        if legal_in_firsts != self.legal_items.len() {
            issues.push(format!(
                "英雄 {hero_id} items.json 有 {} 件不在 itemIds 首列",
                self.legal_items.len() - legal_in_firsts
            ));
        }
        let mut routes = Vec::new();
        let mut cores = 0usize;
        for (key, group) in &shard.artifact.groups {
            cores += group.len();
            let route = key
                .split(':')
                .nth(1)
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            routes.push(route);
        }
        routes.sort_unstable();
        routes.dedup();
        if let Some(hero) = self.hero(hero_id) {
            for route in &routes {
                if !hero.routes.contains(route) {
                    issues.push(format!("英雄 {hero_id} 出现未覆盖 route {route}"));
                }
            }
            for key in shard.artifact.groups.keys() {
                let mut parts = key.split(':');
                let stage = parts.next().and_then(|v| v.parse::<u32>().ok());
                let route = parts.next().and_then(|v| v.parse::<u32>().ok());
                if let (Some(stage), Some(route)) = (stage, route) {
                    if !hero.coverage.contains(&(stage, route)) {
                        issues.push(format!(
                            "英雄 {hero_id} 组 {key} 不在 verification.coverage"
                        ));
                    }
                }
            }
        }
        Ok(ShardValidation {
            hero_id,
            feature_width: shard.feature_width,
            augment_slots: shard.artifact.augment_ids.len(),
            cores,
            groups: shard.artifact.groups.len(),
            model_items: vocabulary.len(),
            legal_items_in_vocab: legal_in_vocab,
            routes,
            issues,
        })
    }

    /// 解析全部英雄分片并校验（173 个；debug 构建较慢，测试里标 ignore 用 release 跑）。
    pub fn validate_all(&self) -> Result<Vec<ShardValidation>> {
        let mut out = Vec::with_capacity(self.verification.heroes.len());
        for hero_id in self.hero_ids() {
            out.push(self.validate_shard(hero_id)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocabulary() -> BTreeMap<String, u32> {
        let mut map = BTreeMap::new();
        map.insert("3006".to_string(), 2);
        map.insert("3009".to_string(), 3);
        map.insert("3031".to_string(), 5);
        map
    }

    #[test]
    fn equipment_phase_matches_old_semantics() {
        assert_eq!(equipment_phase(0).expect("ok"), 0);
        assert_eq!(equipment_phase(2).expect("ok"), 0);
        assert_eq!(equipment_phase(3).expect("ok"), 1);
        assert_eq!(equipment_phase(4).expect("ok"), 2);
        assert_eq!(equipment_phase(6).expect("ok"), 2);
        assert!(equipment_phase(7).is_err());
    }

    #[test]
    fn encodes_opponent_inventories() {
        let vocab = vocabulary();
        // 5 组：物品升序、组间字典序、补 0 到 7 格、查不到词表用 1。
        let inventories = vec![
            vec![3031, 3006],
            vec![3009],
            vec![2052, 3031], // 2052 被过滤
            vec![9999],       // 未知 id -> 1
            vec![],
        ];
        let encoded = encode_opponent_equipment(&inventories, &vocab).expect("encode");
        assert_eq!(encoded.len(), 35);
        // 组按**物品 id**字典序（不是词表编码）：空 -> [3006,3031] -> [3009] -> [3031] -> [9999]。
        assert_eq!(&encoded[0..7], &[0.0; 7]);
        assert_eq!(&encoded[7..14], &[2.0, 5.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(&encoded[14..21], &[3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(&encoded[21..28], &[5.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(&encoded[28..35], &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn ranks_are_normalized_and_tie_averaged() {
        let ranked = ranks(&[10.0, 30.0, 20.0]);
        assert_eq!(ranked[0], 0.0);
        assert_eq!(ranked[2], 0.5);
        assert_eq!(ranked[1], 1.0);
        // 同分取中位秩：三个并列 -> 0.5。
        let ties = ranks(&[5.0, 5.0, 5.0]);
        assert!(ties.iter().all(|v| (*v - 0.5).abs() < 1e-12));
        // 单元素：分母 max(1, 0) = 1，秩 0。
        assert_eq!(ranks(&[1.0])[0], 0.0);
    }

    #[test]
    fn select_inventory_prefers_complete_variant() {
        let core = EquipmentCore {
            id: 1,
            total: 100,
            base: vec![(vec![1, 2, 3], 60), (vec![1, 2], 40)],
            pairs: BTreeMap::new(),
        };
        let (items, count) = select_inventory(&core, &[], None).expect("inventory");
        assert_eq!(items, vec![1, 2, 3]);
        assert_eq!(count, 60);
        // 已选强化没有 pair 数据时退回 base。
        let (items, _) = select_inventory(&core, &[999], None).expect("inventory");
        assert_eq!(items, vec![1, 2, 3]);
    }
}
