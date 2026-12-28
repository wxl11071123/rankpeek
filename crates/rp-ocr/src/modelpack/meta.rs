//! 模型包伴随数据（`pack.meta.json` / `tables.bin` / `item-map.bin` / `catalog.bin` / `rarity.bin`）的数据模型。
//!
//! 全部字段/字节布局取自旧工程 `tmp/modelpack/pack/pack.meta.json`（导出器 `export.py` 的自描述元数据），
//! 这里是 Rust 侧的唯一解析入口；`ModelPack::load_dir` 负责把目录读成一个对象。

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;

use super::features::{FeatureTables, DEFAULT_N_ROUTES, DEFAULT_ROUTE_STRIDE};
use super::format::{parse_pack, PackViews};
use crate::error::{OcrError, Result};

/// `pack.meta.json`（只声明本 crate 消费的字段，其余忽略）。
#[derive(Debug, Clone, Deserialize)]
pub struct PackMetaFile {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub generator: String,
    #[serde(default)]
    pub model: ModelMeta,
    pub tables: TablesMeta,
    pub item_map: ItemMapMeta,
    pub catalog: CatalogMeta,
    pub rarity: RarityMeta,
    #[serde(default)]
    pub runtime_contract: serde_json::Value,
}

/// 模型训练侧元信息。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelMeta {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub objective: String,
    #[serde(default)]
    pub n_trees: u32,
    #[serde(default)]
    pub n_features: u32,
    #[serde(default)]
    pub n_cat_features: u32,
    #[serde(default)]
    pub total_nodes: u64,
    #[serde(default)]
    pub total_leaves: u64,
    #[serde(default)]
    pub max_nodes: u32,
    #[serde(default)]
    pub total_cat_boundaries: u64,
    #[serde(default)]
    pub total_cat_words: u64,
    #[serde(default)]
    pub numeric_splits: u64,
    #[serde(default)]
    pub categorical_splits: u64,
}

/// `tables.bin` 布局（无文件头，偏移由 entries 给出）。
#[derive(Debug, Clone, Deserialize)]
pub struct TablesMeta {
    pub file: String,
    pub total_bytes: u64,
    pub header_bytes: u64,
    pub entries: Vec<TableEntry>,
}

/// 一张表在 `tables.bin` 里的位置与形状。
#[derive(Debug, Clone, Deserialize)]
pub struct TableEntry {
    pub name: String,
    pub offset: u64,
    pub bytes: u64,
    pub dtype: String,
    #[serde(default)]
    pub shape: Vec<u64>,
    #[serde(default)]
    pub base_index: Option<u64>,
    #[serde(default)]
    pub note: String,
}

/// `item-map.bin` 的元信息（字节布局在 `ItemMap::parse` 里按此实现）。
#[derive(Debug, Clone, Deserialize)]
pub struct ItemMapMeta {
    pub file: String,
    pub total_bytes: u64,
    pub header_bytes: u64,
    pub header_layout: String,
    pub entry_layout: String,
    #[serde(default)]
    pub catalog_version: String,
}

/// `catalog.bin` 的元信息。
#[derive(Debug, Clone, Deserialize)]
pub struct CatalogMeta {
    pub file: String,
    pub total_bytes: u64,
    pub header_bytes: u64,
    pub hero_layout: String,
    pub option_layout: String,
}

/// `rarity.bin` 的元信息。
#[derive(Debug, Clone, Deserialize)]
pub struct RarityMeta {
    pub file: String,
    pub total_bytes: u64,
    pub entry_bytes: u64,
    pub entry_layout: String,
    pub count: u64,
}

/// `tables.bin` 解析结果。
#[derive(Debug, Clone)]
pub struct Tables {
    /// 装备机制画像 W（f32，行 = 训练装备索引 0..）。
    pub w: Vec<f32>,
    /// 敌方历史玩法先验 P（f32，行 = 英雄槽 0..）。
    pub p: Vec<f32>,
    /// (championId, 训练英雄槽) 对，槽 = i+1。
    pub hero_id_map: Vec<(u16, u16)>,
    /// (augmentId, 训练强化槽) 对，槽 = i+1。
    pub augment_id_map: Vec<(u16, u16)>,
    /// 训练装备索引 1.. 的名称。
    pub item_names: Vec<String>,
    /// 英雄槽 1.. 的名称。
    pub hero_names: Vec<String>,
    /// 强化槽 1.. 的名称。
    pub augment_names: Vec<String>,
}

impl Tables {
    /// 按 `pack.meta.json:tables.entries` 切 `tables.bin`。
    pub fn parse(meta: &TablesMeta, bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 != meta.total_bytes {
            return Err(OcrError::TablesShape(format!(
                "tables.bin 长度 {} != meta.total_bytes {}",
                bytes.len(),
                meta.total_bytes
            )));
        }
        let entry = |name: &str| -> Result<&TableEntry> {
            meta.entries
                .iter()
                .find(|e| e.name == name)
                .ok_or_else(|| OcrError::TablesShape(format!("tables 缺少表：{name}")))
        };
        let f32_array = |name: &str| -> Result<Vec<f32>> {
            let e = entry(name)?;
            let off = e.offset as usize;
            let n = e.bytes as usize / 4;
            if off + n * 4 > bytes.len() {
                return Err(OcrError::TablesShape(format!("表 {name} 越界")));
            }
            Ok((0..n)
                .map(|i| {
                    f32::from_le_bytes(bytes[off + i * 4..off + i * 4 + 4].try_into().expect("4B"))
                })
                .collect())
        };
        let u16_pairs = |name: &str| -> Result<Vec<(u16, u16)>> {
            let e = entry(name)?;
            let off = e.offset as usize;
            let n = e.bytes as usize / 4;
            if off + n * 4 > bytes.len() {
                return Err(OcrError::TablesShape(format!("表 {name} 越界")));
            }
            Ok((0..n)
                .map(|i| {
                    let a = u16::from_le_bytes([bytes[off + i * 4], bytes[off + i * 4 + 1]]);
                    let b = u16::from_le_bytes([bytes[off + i * 4 + 2], bytes[off + i * 4 + 3]]);
                    (a, b)
                })
                .collect())
        };
        let utf8z = |name: &str| -> Result<Vec<String>> {
            let e = entry(name)?;
            let off = e.offset as usize;
            let raw = bytes
                .get(off..off + e.bytes as usize)
                .ok_or_else(|| OcrError::TablesShape(format!("表 {name} 越界")))?;
            let mut out = Vec::new();
            for part in raw.split(|b| *b == 0) {
                if part.is_empty() {
                    continue;
                }
                out.push(
                    std::str::from_utf8(part)
                        .map_err(|err| {
                            OcrError::TablesShape(format!("表 {name} 不是 UTF-8：{err}"))
                        })?
                        .to_string(),
                );
            }
            Ok(out)
        };
        Ok(Self {
            w: f32_array("W")?,
            p: f32_array("P")?,
            hero_id_map: u16_pairs("hero_id_map")?,
            augment_id_map: u16_pairs("augment_id_map")?,
            item_names: utf8z("item_names")?,
            hero_names: utf8z("hero_names")?,
            augment_names: utf8z("augment_names")?,
        })
    }

    /// championId → 训练英雄槽。
    pub fn hero_slot(&self, champion_id: u16) -> Option<u32> {
        self.hero_id_map
            .iter()
            .find(|(id, _)| *id == champion_id)
            .map(|(_, slot)| *slot as u32)
    }

    /// augmentId → 训练强化槽。
    pub fn augment_slot(&self, augment_id: u16) -> Option<u32> {
        self.augment_id_map
            .iter()
            .find(|(id, _)| *id == augment_id)
            .map(|(_, slot)| *slot as u32)
    }
}

/// `item-map.bin` 的一条记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemMapEntry {
    pub training_idx: u32,
    pub chosen_item_id: u32,
    pub n_variants: u8,
    pub type_code: u8,
    pub entry_flags: u8,
    pub catalog_patch: u16,
    /// (item_id, variant_flags)。
    pub variants: Vec<(u32, u8)>,
}

/// itemId ↔ 训练装备索引 的反查表。
#[derive(Debug, Clone)]
pub struct ItemMap {
    pub format_version: u16,
    pub n_entries: u16,
    pub n_variants_total: u32,
    pub catalog_version: u32,
    pub target_mode_mask: u32,
    pub entries: Vec<ItemMapEntry>,
    chosen_to_training: HashMap<u32, u32>,
    item_to_training: HashMap<u32, u32>,
}

/// item-map.bin 魔数：ASCII `RPIM`。
pub const ITEM_MAP_MAGIC: u32 = 0x4D49_5052;
/// item-map.bin header 长度。
pub const ITEM_MAP_HEADER_BYTES: usize = 24;

impl ItemMap {
    /// 解析 `item-map.bin`。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < ITEM_MAP_HEADER_BYTES {
            return Err(OcrError::TablesShape("item-map.bin 太短".into()));
        }
        let magic = u32::from_le_bytes(bytes[0..4].try_into().expect("4B"));
        if magic != ITEM_MAP_MAGIC {
            return Err(OcrError::TablesShape(format!(
                "item-map magic 不对：0x{magic:08x}"
            )));
        }
        let format_version = u16::from_le_bytes(bytes[4..6].try_into().expect("2B"));
        let n_entries = u16::from_le_bytes(bytes[6..8].try_into().expect("2B"));
        let n_variants_total = u32::from_le_bytes(bytes[8..12].try_into().expect("4B"));
        let catalog_version = u32::from_le_bytes(bytes[12..16].try_into().expect("4B"));
        let target_mode_mask = u32::from_le_bytes(bytes[16..20].try_into().expect("4B"));
        let mut pos = ITEM_MAP_HEADER_BYTES;
        let mut entries = Vec::with_capacity(n_entries as usize);
        for _ in 0..n_entries {
            // entry_layout：u32 training_idx, u32 chosen_item_id, u8 n_variants,
            // u8 type_code, u8 entry_flags, u16 catalog_patch（共 13 字节，无填充），
            // 之后紧跟 n_variants 个 (u32 item_id, u8 variant_flags)。
            if pos + 13 > bytes.len() {
                return Err(OcrError::TablesShape("item-map.bin 记录截断".into()));
            }
            let training_idx = u32::from_le_bytes(bytes[pos..pos + 4].try_into().expect("4B"));
            let chosen_item_id =
                u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().expect("4B"));
            let n_variants = bytes[pos + 8];
            let type_code = bytes[pos + 9];
            let entry_flags = bytes[pos + 10];
            let catalog_patch =
                u16::from_le_bytes(bytes[pos + 11..pos + 13].try_into().expect("2B"));
            pos += 13;
            let mut variants = Vec::with_capacity(n_variants as usize);
            for _ in 0..n_variants {
                if pos + 5 > bytes.len() {
                    return Err(OcrError::TablesShape("item-map.bin variants 截断".into()));
                }
                let item_id = u32::from_le_bytes(bytes[pos..pos + 4].try_into().expect("4B"));
                let flags = bytes[pos + 4];
                variants.push((item_id, flags));
                pos += 5;
            }
            entries.push(ItemMapEntry {
                training_idx,
                chosen_item_id,
                n_variants,
                type_code,
                entry_flags,
                catalog_patch,
                variants,
            });
        }
        if pos != bytes.len() {
            return Err(OcrError::TablesShape(format!(
                "item-map.bin 解析后剩余 {} 字节（布局与 meta 不符）",
                bytes.len() - pos
            )));
        }
        let mut chosen_to_training = HashMap::new();
        let mut item_to_training = HashMap::new();
        for e in &entries {
            if e.chosen_item_id != 0 {
                chosen_to_training
                    .entry(e.chosen_item_id)
                    .or_insert(e.training_idx);
            }
        }
        item_to_training.extend(chosen_to_training.iter().map(|(k, v)| (*k, *v)));
        for e in &entries {
            for (item_id, _flags) in &e.variants {
                item_to_training.entry(*item_id).or_insert(e.training_idx);
            }
        }
        Ok(Self {
            format_version,
            n_entries,
            n_variants_total,
            catalog_version,
            target_mode_mask,
            entries,
            chosen_to_training,
            item_to_training,
        })
    }

    /// 游戏 itemId → 训练装备索引（chosen 优先，variants 兜底）。
    pub fn training_index(&self, item_id: u32) -> Option<u32> {
        self.item_to_training.get(&item_id).copied()
    }

    /// 只看 chosen_item_id 的反查。
    pub fn chosen_training_index(&self, item_id: u32) -> Option<u32> {
        self.chosen_to_training.get(&item_id).copied()
    }
}

/// `catalog.bin` 的一个玩法候选。
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogOption {
    pub index: u8,
    pub status_code: u8,
    pub n_sources: u8,
    pub n: u32,
    pub is_default: u8,
    pub sources: Vec<u8>,
    pub share: f32,
    pub display_name: String,
}

/// `catalog.bin` 的一个英雄块。
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogHero {
    pub hero_id: u16,
    pub default_index: u16,
    pub name: String,
    pub options: Vec<CatalogOption>,
}

/// 英雄×玩法候选目录（`catalog.bin`）。
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub heroes: Vec<CatalogHero>,
}

impl Catalog {
    /// 解析 `catalog.bin`（无文件头，按 hero_layout/option_layout 顺序排）。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut pos = 0usize;
        let mut heroes = Vec::new();
        while pos < bytes.len() {
            if pos + 6 > bytes.len() {
                return Err(OcrError::TablesShape("catalog.bin hero 头截断".into()));
            }
            let hero_id = u16::from_le_bytes(bytes[pos..pos + 2].try_into().expect("2B"));
            let default_index = u16::from_le_bytes(bytes[pos + 2..pos + 4].try_into().expect("2B"));
            let n_options = bytes[pos + 4];
            let name_len = bytes[pos + 5] as usize;
            pos += 6;
            if pos + name_len > bytes.len() {
                return Err(OcrError::TablesShape("catalog.bin 英雄名截断".into()));
            }
            let name = String::from_utf8(bytes[pos..pos + name_len].to_vec())
                .map_err(|err| OcrError::TablesShape(format!("catalog 英雄名不是 UTF-8：{err}")))?;
            pos += name_len;
            let mut options = Vec::with_capacity(n_options as usize);
            for _ in 0..n_options {
                if pos + 11 > bytes.len() {
                    return Err(OcrError::TablesShape("catalog.bin option 头截断".into()));
                }
                let index = bytes[pos];
                let status_code = bytes[pos + 1];
                let n_sources = bytes[pos + 2];
                let n = u32::from_le_bytes(bytes[pos + 3..pos + 7].try_into().expect("4B"));
                let is_default = bytes[pos + 7];
                pos += 8;
                if pos + n_sources as usize > bytes.len() {
                    return Err(OcrError::TablesShape("catalog.bin sources 截断".into()));
                }
                let sources = bytes[pos..pos + n_sources as usize].to_vec();
                pos += n_sources as usize;
                if pos + 5 > bytes.len() {
                    return Err(OcrError::TablesShape("catalog.bin option 尾部截断".into()));
                }
                let share = f32::from_le_bytes(bytes[pos..pos + 4].try_into().expect("4B"));
                let display_name_len = bytes[pos + 4] as usize;
                pos += 5;
                if pos + display_name_len > bytes.len() {
                    return Err(OcrError::TablesShape("catalog.bin 显示名截断".into()));
                }
                let display_name = String::from_utf8(bytes[pos..pos + display_name_len].to_vec())
                    .map_err(|err| {
                    OcrError::TablesShape(format!("catalog 显示名不是 UTF-8：{err}"))
                })?;
                pos += display_name_len;
                options.push(CatalogOption {
                    index,
                    status_code,
                    n_sources,
                    n,
                    is_default,
                    sources,
                    share,
                    display_name,
                });
            }
            heroes.push(CatalogHero {
                hero_id,
                default_index,
                name,
                options,
            });
        }
        Ok(Self { heroes })
    }
}

/// augmentId → 稀有度（`rarity.bin`，u16 id + u8 rarity，按 id 升序）。
#[derive(Debug, Clone, Default)]
pub struct Rarity {
    pub by_augment: HashMap<u16, u8>,
}

impl Rarity {
    /// 解析 `rarity.bin`。
    pub fn parse(bytes: &[u8], entry_bytes: usize) -> Result<Self> {
        if entry_bytes != 3 {
            return Err(OcrError::TablesShape(format!(
                "rarity entry_bytes 应为 3，实际 {entry_bytes}"
            )));
        }
        if !bytes.len().is_multiple_of(entry_bytes) {
            return Err(OcrError::TablesShape(
                "rarity.bin 长度不是 3 的整数倍".into(),
            ));
        }
        let mut by_augment = HashMap::new();
        for chunk in bytes.chunks_exact(entry_bytes) {
            let id = u16::from_le_bytes([chunk[0], chunk[1]]);
            by_augment.insert(id, chunk[2]);
        }
        Ok(Self { by_augment })
    }
}

/// 一个完整的模型包目录（pack + 伴随数据）。
#[derive(Debug, Clone)]
pub struct ModelPack {
    pub meta: PackMetaFile,
    pub pack: PackViews,
    pub tables: Tables,
    pub item_map: ItemMap,
    pub catalog: Catalog,
    pub rarity: Rarity,
    /// route 编码步长（旧 pack 缺省 8）。
    pub route_stride: u32,
    /// 合法 routeId 个数（旧 pack 缺省 8）。
    pub n_routes: u32,
}

impl ModelPack {
    /// 从目录加载（`pack.meta.json` + `model-item.pack` + 4 张伴随表）。
    pub fn load_dir(dir: &Path) -> Result<Self> {
        let read = |name: &str| -> Result<Vec<u8>> {
            let path = dir.join(name);
            std::fs::read(&path).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    OcrError::MissingFile(path.display().to_string())
                } else {
                    OcrError::Io(err)
                }
            })
        };
        let meta: PackMetaFile = serde_json::from_slice(&read("pack.meta.json")?)?;
        let pack_bytes = read("model-item.pack")?;
        let pack = parse_pack(&pack_bytes, true)?;
        let tables = Tables::parse(&meta.tables, &read(&meta.tables.file)?)?;
        let item_map = ItemMap::parse(&read(&meta.item_map.file)?)?;
        let catalog = Catalog::parse(&read(&meta.catalog.file)?)?;
        let rarity = Rarity::parse(&read(&meta.rarity.file)?, meta.rarity.entry_bytes as usize)?;
        let (route_stride, n_routes) = read_route_contract(&meta.runtime_contract);
        Ok(Self {
            meta,
            pack,
            tables,
            item_map,
            catalog,
            rarity,
            route_stride,
            n_routes,
        })
    }

    /// 转成打分用的特征表。
    pub fn feature_tables(&self) -> Result<FeatureTables> {
        FeatureTables::new(
            self.tables.w.clone(),
            self.tables.p.clone(),
            self.route_stride,
            self.n_routes,
        )
    }
}

/// 从 `runtime_contract` 里读 route 元数据；缺失回退旧口径 8/8。
fn read_route_contract(contract: &serde_json::Value) -> (u32, u32) {
    let stride = contract
        .get("route_stride")
        .or_else(|| contract.get("routeStride"))
        .and_then(|v| v.as_u64());
    let routes = contract
        .get("n_routes")
        .or_else(|| contract.get("nRoutes"))
        .and_then(|v| v.as_u64());
    match (stride, routes) {
        (Some(s), Some(r)) if (1..=4096).contains(&s) && (1..=s).contains(&r) => {
            (s as u32, r as u32)
        }
        _ => (DEFAULT_ROUTE_STRIDE, DEFAULT_N_ROUTES),
    }
}

/// `manifest.json`（模型包发布清单）。
#[derive(Debug, Clone, Deserialize)]
pub struct ManifestFile {
    pub model_version: String,
    pub app_min_version: String,
    pub format_version: u16,
    pub kind: u16,
    #[serde(default)]
    pub data_versions: serde_json::Value,
    pub files: Vec<ManifestEntry>,
}

/// `manifest.json:files` 的一项。
#[derive(Debug, Clone, Deserialize)]
pub struct ManifestEntry {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}
