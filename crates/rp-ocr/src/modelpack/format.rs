//! RPPK v1 模型 pack 的解析与校验。
//!
//! 字节布局的权威：旧版 `pack.meta.json:runtime_contract` + 设计文档 §6。
//! 本模块只做**加载期一次性**工作：header/section 校验、payload sha256 复算、
//! 把字节复制成对齐的 Rust 数组。热路径（`tree.rs`）不再做边界检查。
//!
//! 与旧版 `hextech/model/pack.ts` 一一对应；错误码/校验顺序保持同构。

use crate::error::{OcrError, Result};
use crate::sha256;

/// pack 魔数：ASCII `RPPK`（文件字节 52 50 50 4B，小端 u32 = 0x4b505052）。
pub const PACK_MAGIC: u32 = 0x4b50_5052;
/// 当前支持的 pack 格式版本。
pub const PACK_FORMAT_VERSION: u16 = 1;
/// header 固定 96 字节。
pub const PACK_HEADER_BYTES: usize = 96;
/// section 表项固定 24 字节。
pub const PACK_SECTION_ENTRY_BYTES: usize = 24;
/// 每个节点的字节数（v1 固定 16）。
pub const PACK_NODE_BYTES: usize = 16;
/// payload_sha256 字段在 header 里的位置。
pub const SHA_OFFSET: usize = 56;
/// payload_sha256 字段长度。
pub const SHA_BYTES: usize = 32;

/// section id（必须升序 1..7）。
pub mod section_id {
    pub const NODES: u32 = 1;
    pub const LEAVES: u32 = 2;
    pub const CAT_BOUNDARIES: u32 = 3;
    pub const CAT_WORDS: u32 = 4;
    pub const TREE_NODE_OFF: u32 = 5;
    pub const TREE_LEAF_OFF: u32 = 6;
    pub const TREE_CAT_OFF: u32 = 7;
}

/// pack kind：1 = 装备候选模型，2 = 强化对照臂。
pub const PACK_KIND_ITEM: u16 = 1;
/// pack kind：2 = 强化对照臂。
pub const PACK_KIND_AUGMENT: u16 = 2;

/// 解析后的 pack header（全部小端）。
#[derive(Debug, Clone, PartialEq)]
pub struct PackHeader {
    pub magic: u32,
    pub format_version: u16,
    pub kind: u16,
    pub flags: u32,
    pub n_trees: u32,
    pub total_nodes: u32,
    pub total_leaves: u32,
    /// 单树最大分裂节点数（调试断言用，不是深度）。
    pub max_nodes: u32,
    /// 模型输入列数，交付模型为 136。
    pub n_features: u16,
    /// 类别特征个数，交付模型为 7。
    pub n_cat_features: u16,
    pub n_sections: u32,
    pub section_table_offset: u64,
    pub total_bytes: u64,
    /// header 里存的 payload sha256（整文件、offset 56..88 置零后计算）。
    pub payload_sha256: [u8; SHA_BYTES],
}

impl PackHeader {
    /// payload sha256 的十六进制文本。
    pub fn payload_sha256_hex(&self) -> String {
        sha256::hex(&self.payload_sha256)
    }
}

/// section 表项：`offset` 自文件头起，`count` 是元素数（不是字节数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackSection {
    pub id: u32,
    pub elem_size: u32,
    pub offset: u64,
    pub count: u64,
}

/// pack 元信息（不含大数组）。
#[derive(Debug, Clone, PartialEq)]
pub struct PackMeta {
    pub header: PackHeader,
    pub sections: Vec<PackSection>,
    /// 是否复算过 payload sha256。
    pub sha256_verified: bool,
    /// 整文件 sha256（含 payload 字段本身）。
    pub file_sha256: String,
}

/// pack 的只读视图（加载期复制成对齐的 Rust 数组）。
#[derive(Debug, Clone)]
pub struct PackViews {
    pub meta: PackMeta,
    /// 对齐后的整文件字节（校验/指纹用）。
    pub bytes: Vec<u8>,
    /// nodes section 的 u32 视图，每节点 4 个 word。
    pub node_words: Vec<u32>,
    /// 每节点 f64 阈值；节点 n 的下标是 `n << 1`。
    pub node_thresholds: Vec<f64>,
    /// 叶子值 f32。
    pub leaves: Vec<f32>,
    /// 类别位集边界（全局 u32 字下标）。
    pub cat_boundaries: Vec<u32>,
    /// 类别位集本体。
    pub cat_words: Vec<u32>,
    /// 树 → 节点区起始下标（长度 n_trees+1）。
    pub tree_node_off: Vec<u32>,
    /// 树 → 叶子区起始下标（长度 n_trees+1）。
    pub tree_leaf_off: Vec<u32>,
    /// 树 → cat_boundaries 起始下标（长度 n_trees+1）。
    pub tree_cat_off: Vec<u32>,
}

impl PackViews {
    /// 节点 n 的 f64 阈值。
    #[inline]
    pub fn threshold(&self, node_index: usize) -> f64 {
        self.node_thresholds[node_index << 1]
    }

    /// 树数。
    pub fn n_trees(&self) -> usize {
        self.meta.header.n_trees as usize
    }

    /// 输入特征列数。
    pub fn n_features(&self) -> usize {
        self.meta.header.n_features as usize
    }
}

/// 解析 pack 字节，返回只读视图。
pub fn parse_pack(source: &[u8], verify_sha256: bool) -> Result<PackViews> {
    if source.len() < PACK_HEADER_BYTES {
        return Err(OcrError::PackTruncated(source.len()));
    }
    let header = read_header(source)?;
    let sections = read_sections(source, &header)?;
    validate_layout(&header, &sections, source.len())?;

    // payload sha256：整文件、payload 字段置零口径；file sha256：原样。
    let mut payload = source.to_vec();
    payload[SHA_OFFSET..SHA_OFFSET + SHA_BYTES].fill(0);
    let computed_payload = sha256::hex_digest(&payload);
    let file_sha256 = sha256::hex_digest(source);
    if verify_sha256 && computed_payload != header.payload_sha256_hex() {
        return Err(OcrError::PackSha256 {
            stored: header.payload_sha256_hex(),
            computed: computed_payload,
        });
    }

    let find = |id: u32| -> Result<PackSection> {
        sections
            .iter()
            .copied()
            .find(|s| s.id == id)
            .ok_or_else(|| OcrError::PackLayout(format!("缺少 section {id}")))
    };
    let nodes_sec = find(section_id::NODES)?;
    let leaves_sec = find(section_id::LEAVES)?;
    let cat_bounds_sec = find(section_id::CAT_BOUNDARIES)?;
    let cat_words_sec = find(section_id::CAT_WORDS)?;
    let tree_node_sec = find(section_id::TREE_NODE_OFF)?;
    let tree_leaf_sec = find(section_id::TREE_LEAF_OFF)?;
    let tree_cat_sec = find(section_id::TREE_CAT_OFF)?;

    let node_words = read_u32_array(
        source,
        nodes_sec.offset as usize,
        (nodes_sec.count as usize) * 4,
    )?;
    let node_thresholds = read_f64_array(
        source,
        nodes_sec.offset as usize + 8,
        (nodes_sec.count as usize) * 2 - 1,
    )?;
    let leaves = read_f32_array(
        source,
        leaves_sec.offset as usize,
        leaves_sec.count as usize,
    )?;
    let cat_boundaries = read_u32_array(
        source,
        cat_bounds_sec.offset as usize,
        cat_bounds_sec.count as usize,
    )?;
    let cat_words = read_u32_array(
        source,
        cat_words_sec.offset as usize,
        cat_words_sec.count as usize,
    )?;
    let tree_node_off = read_u32_array(
        source,
        tree_node_sec.offset as usize,
        tree_node_sec.count as usize,
    )?;
    let tree_leaf_off = read_u32_array(
        source,
        tree_leaf_sec.offset as usize,
        tree_leaf_sec.count as usize,
    )?;
    let tree_cat_off = read_u32_array(
        source,
        tree_cat_sec.offset as usize,
        tree_cat_sec.count as usize,
    )?;

    validate_tree_offsets(
        &header,
        &tree_node_off,
        &tree_leaf_off,
        &tree_cat_off,
        &cat_boundaries,
        cat_words.len(),
    )?;
    validate_node_encoding(
        &node_words,
        &tree_node_off,
        &tree_leaf_off,
        header.n_features,
    )?;
    validate_trees_acyclic(&node_words, &tree_node_off)?;

    Ok(PackViews {
        meta: PackMeta {
            header,
            sections,
            sha256_verified: verify_sha256,
            file_sha256,
        },
        bytes: source.to_vec(),
        node_words,
        node_thresholds,
        leaves,
        cat_boundaries,
        cat_words,
        tree_node_off,
        tree_leaf_off,
        tree_cat_off,
    })
}

fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_u64(b: &[u8], off: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(raw)
}

fn read_f64(b: &[u8], off: usize) -> f64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&b[off..off + 8]);
    f64::from_le_bytes(raw)
}

fn read_header(src: &[u8]) -> Result<PackHeader> {
    let magic = read_u32(src, 0);
    if magic != PACK_MAGIC {
        return Err(OcrError::PackMagic(magic));
    }
    let format_version = read_u16(src, 4);
    if format_version != PACK_FORMAT_VERSION {
        return Err(OcrError::PackFormatVersion(format_version));
    }
    let kind = read_u16(src, 6);
    if kind != PACK_KIND_ITEM && kind != PACK_KIND_AUGMENT {
        return Err(OcrError::PackKind(kind));
    }
    let mut payload_sha256 = [0u8; SHA_BYTES];
    payload_sha256.copy_from_slice(&src[SHA_OFFSET..SHA_OFFSET + SHA_BYTES]);
    Ok(PackHeader {
        magic,
        format_version,
        kind,
        flags: read_u32(src, 8),
        n_trees: read_u32(src, 12),
        total_nodes: read_u32(src, 16),
        total_leaves: read_u32(src, 20),
        max_nodes: read_u32(src, 24),
        n_features: read_u16(src, 28),
        n_cat_features: read_u16(src, 30),
        n_sections: read_u32(src, 32),
        section_table_offset: read_u64(src, 40),
        total_bytes: read_u64(src, 48),
        payload_sha256,
    })
}

fn read_sections(src: &[u8], header: &PackHeader) -> Result<Vec<PackSection>> {
    let expected_table_bytes = header.n_sections as usize * PACK_SECTION_ENTRY_BYTES;
    if header.section_table_offset != PACK_HEADER_BYTES as u64 {
        return Err(OcrError::PackLayout(format!(
            "section_table_off 必须是 {PACK_HEADER_BYTES}，实际 {}",
            header.section_table_offset
        )));
    }
    if PACK_HEADER_BYTES + expected_table_bytes > src.len() {
        return Err(OcrError::PackTruncated(src.len()));
    }
    let mut sections = Vec::with_capacity(header.n_sections as usize);
    for i in 0..header.n_sections as usize {
        let off = PACK_HEADER_BYTES + i * PACK_SECTION_ENTRY_BYTES;
        sections.push(PackSection {
            id: read_u32(src, off),
            elem_size: read_u32(src, off + 4),
            offset: read_u64(src, off + 8),
            count: read_u64(src, off + 16),
        });
    }
    Ok(sections)
}

fn validate_layout(header: &PackHeader, sections: &[PackSection], file_bytes: usize) -> Result<()> {
    let expected: [(u32, u32, i64); 7] = [
        (
            section_id::NODES,
            PACK_NODE_BYTES as u32,
            header.total_nodes as i64,
        ),
        (section_id::LEAVES, 4, header.total_leaves as i64),
        (section_id::CAT_BOUNDARIES, 4, -1),
        (section_id::CAT_WORDS, 4, -1),
        (section_id::TREE_NODE_OFF, 4, header.n_trees as i64 + 1),
        (section_id::TREE_LEAF_OFF, 4, header.n_trees as i64 + 1),
        (section_id::TREE_CAT_OFF, 4, header.n_trees as i64 + 1),
    ];
    if sections.len() != expected.len() {
        return Err(OcrError::PackLayout(format!(
            "section 数应为 {}，实际 {}",
            expected.len(),
            sections.len()
        )));
    }
    let mut prev_end = PACK_HEADER_BYTES + sections.len() * PACK_SECTION_ENTRY_BYTES;
    for (i, (id, elem_size, count)) in expected.iter().enumerate() {
        let sec = sections[i];
        if sec.id != *id {
            return Err(OcrError::PackLayout(format!(
                "section[{i}] id 应为 {id}，实际 {}",
                sec.id
            )));
        }
        if sec.elem_size != *elem_size {
            return Err(OcrError::PackLayout(format!(
                "section {id} 元素字节应为 {elem_size}，实际 {}",
                sec.elem_size
            )));
        }
        if *count >= 0 && sec.count != *count as u64 {
            return Err(OcrError::PackLayout(format!(
                "section {id} 元素数应为 {count}，实际 {}",
                sec.count
            )));
        }
        if !sec.offset.is_multiple_of(8) {
            return Err(OcrError::PackLayout(format!(
                "section {id} 偏移未按 8 字节对齐：{}",
                sec.offset
            )));
        }
        if sec.offset < prev_end as u64 {
            return Err(OcrError::PackLayout(format!(
                "section {id} 与前一段重叠：{} < {}",
                sec.offset, prev_end
            )));
        }
        let end = sec.offset + sec.count * sec.elem_size as u64;
        if end > file_bytes as u64 {
            return Err(OcrError::PackLayout(format!(
                "section {id} 超出文件长度：end={end} file={file_bytes}"
            )));
        }
        prev_end = end as usize;
    }
    if header.total_bytes != file_bytes as u64 {
        return Err(OcrError::PackLayout(format!(
            "header.total_bytes({}) 与实际文件({file_bytes})不符",
            header.total_bytes
        )));
    }
    if prev_end != file_bytes {
        return Err(OcrError::PackLayout(format!(
            "最后一个 section 结束位置({prev_end})不是文件尾({file_bytes})"
        )));
    }
    if header.n_trees == 0 || header.total_nodes == 0 || header.total_leaves == 0 {
        return Err(OcrError::PackLayout("空模型（树/节点/叶子数为 0）".into()));
    }
    Ok(())
}

fn validate_tree_offsets(
    header: &PackHeader,
    tree_node_off: &[u32],
    tree_leaf_off: &[u32],
    tree_cat_off: &[u32],
    cat_boundaries: &[u32],
    cat_words_len: usize,
) -> Result<()> {
    let trees = header.n_trees as usize;
    let check = |name: &str, arr: &[u32], total: usize| -> Result<()> {
        if arr[0] != 0 {
            return Err(OcrError::PackLayout(format!("{name}[0] 必须为 0")));
        }
        for t in 0..trees {
            if arr[t + 1] < arr[t] {
                return Err(OcrError::PackLayout(format!(
                    "{name} 不是前缀和（第 {t} 棵树倒退）"
                )));
            }
        }
        if arr[trees] as usize != total {
            return Err(OcrError::PackLayout(format!(
                "{name}[n_trees] 应为 {total}，实际 {}",
                arr[trees]
            )));
        }
        Ok(())
    };
    check("tree_node_off", tree_node_off, header.total_nodes as usize)?;
    check("tree_leaf_off", tree_leaf_off, header.total_leaves as usize)?;
    check("tree_cat_off", tree_cat_off, cat_boundaries.len())?;
    if cat_boundaries.is_empty() || cat_boundaries[0] != 0 {
        return Err(OcrError::PackLayout(
            "cat_boundaries 为空或首项不是 0".into(),
        ));
    }
    if cat_boundaries[cat_boundaries.len() - 1] as usize != cat_words_len {
        return Err(OcrError::PackLayout(
            "cat_boundaries 末项与 cat_words 长度不符".into(),
        ));
    }
    for i in 0..cat_boundaries.len() - 1 {
        if cat_boundaries[i + 1] < cat_boundaries[i] {
            return Err(OcrError::PackLayout(format!(
                "cat_boundaries 非单调（{i}）"
            )));
        }
    }
    Ok(())
}

fn validate_node_encoding(
    node_words: &[u32],
    tree_node_off: &[u32],
    tree_leaf_off: &[u32],
    n_features: u16,
) -> Result<()> {
    let n_trees = tree_node_off.len() - 1;
    for t in 0..n_trees {
        let node_start = tree_node_off[t] as usize;
        let node_count = (tree_node_off[t + 1] - tree_node_off[t]) as usize;
        let leaf_count = (tree_leaf_off[t + 1] - tree_leaf_off[t]) as usize;
        if node_count == 0 || leaf_count == 0 {
            return Err(OcrError::PackLayout(format!(
                "第 {t} 棵树没有分裂节点或叶子"
            )));
        }
        for node in node_start..node_start + node_count {
            let word = node << 2;
            let w0 = node_words[word];
            let feature = (w0 & 0xff) as u16;
            if feature >= n_features {
                return Err(OcrError::PackLayout(format!(
                    "第 {t} 棵树节点 {node} 的特征下标越界：{feature} >= {n_features}"
                )));
            }
            let left = (w0 >> 16) as u16;
            let right = (node_words[word + 1] & 0xffff) as u16;
            check_child(t, node, "left", left, node_count, leaf_count)?;
            check_child(t, node, "right", right, node_count, leaf_count)?;
        }
    }
    Ok(())
}

fn check_child(
    t: usize,
    node: usize,
    side: &str,
    enc: u16,
    node_count: usize,
    leaf_count: usize,
) -> Result<()> {
    if (enc & 0x8000) != 0 {
        let leaf = (enc & 0x7fff) as usize;
        if leaf >= leaf_count {
            return Err(OcrError::PackLayout(format!(
                "第 {t} 棵树节点 {node} 的 {side} 叶子序号越界：{leaf} >= {leaf_count}"
            )));
        }
    } else if enc as usize >= node_count {
        return Err(OcrError::PackLayout(format!(
            "第 {t} 棵树节点 {node} 的 {side} 子节点序号越界：{enc} >= {node_count}"
        )));
    }
    Ok(())
}

fn validate_trees_acyclic(node_words: &[u32], tree_node_off: &[u32]) -> Result<()> {
    let n_trees = tree_node_off.len() - 1;
    let total_nodes = tree_node_off[n_trees] as usize;
    let mut visited = vec![0u8; total_nodes];
    let mut stack: Vec<usize> = Vec::with_capacity(64);
    for t in 0..n_trees {
        let start = tree_node_off[t] as usize;
        let count = (tree_node_off[t + 1] - tree_node_off[t]) as usize;
        stack.clear();
        stack.push(0);
        let mut seen = 0usize;
        while let Some(rel) = stack.pop() {
            let index = start + rel;
            if visited[index] != 0 {
                return Err(OcrError::PackLayout(format!(
                    "第 {t} 棵树存在重复访问/环（相对节点 {rel}）"
                )));
            }
            visited[index] = 1;
            seen += 1;
            let word = index << 2;
            let left = (node_words[word] >> 16) as u16;
            let right = (node_words[word + 1] & 0xffff) as u16;
            if (left & 0x8000) == 0 {
                stack.push(left as usize);
            }
            if (right & 0x8000) == 0 {
                stack.push(right as usize);
            }
        }
        if seen != count {
            return Err(OcrError::PackLayout(format!(
                "第 {t} 棵树有 {} 个不可达节点",
                count - seen
            )));
        }
    }
    Ok(())
}

fn read_u32_array(src: &[u8], offset: usize, count: usize) -> Result<Vec<u32>> {
    let end = offset + count * 4;
    if end > src.len() {
        return Err(OcrError::PackTruncated(src.len()));
    }
    Ok((0..count).map(|i| read_u32(src, offset + i * 4)).collect())
}

fn read_f32_array(src: &[u8], offset: usize, count: usize) -> Result<Vec<f32>> {
    let end = offset + count * 4;
    if end > src.len() {
        return Err(OcrError::PackTruncated(src.len()));
    }
    Ok((0..count)
        .map(|i| {
            f32::from_le_bytes(
                src[offset + i * 4..offset + i * 4 + 4]
                    .try_into()
                    .expect("4B"),
            )
        })
        .collect())
}

fn read_f64_array(src: &[u8], offset: usize, count: usize) -> Result<Vec<f64>> {
    let end = offset + count * 8;
    if end > src.len() {
        return Err(OcrError::PackTruncated(src.len()));
    }
    Ok((0..count).map(|i| read_f64(src, offset + i * 8)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 合成 pack 用的节点描述：child 编码里 bit15=1 表示叶子。
    pub struct TestNode {
        pub feature: u8,
        pub decision_type: u8,
        pub left: u16,
        pub right: u16,
        pub cat_idx: u16,
        pub threshold: f64,
    }

    pub struct TestTree {
        pub nodes: Vec<TestNode>,
        pub leaves: Vec<f32>,
        pub cat_words: Vec<u32>,
        pub cat_boundaries: Vec<u32>,
    }

    /// 构造一个合法 RPPK v1 文件（用于单测；n_features 由调用方给）。
    pub fn build_test_pack(n_features: u16, trees: &[TestTree]) -> Vec<u8> {
        let n_trees = trees.len();
        let total_nodes: usize = trees.iter().map(|t| t.nodes.len()).sum();
        let total_leaves: usize = trees.iter().map(|t| t.leaves.len()).sum();
        let mut node_words: Vec<u32> = Vec::new();
        let mut thresholds: Vec<f64> = Vec::new();
        let mut leaves: Vec<f32> = Vec::new();
        let mut cat_boundaries: Vec<u32> = Vec::new();
        let mut cat_words: Vec<u32> = Vec::new();
        let mut tree_node_off: Vec<u32> = vec![0];
        let mut tree_leaf_off: Vec<u32> = vec![0];
        let mut tree_cat_off: Vec<u32> = vec![0];
        let mut node_count = 0u32;
        for tree in trees {
            node_count += tree.nodes.len() as u32;
            for node in &tree.nodes {
                node_words.push(
                    node.feature as u32
                        | ((node.decision_type as u32) << 8)
                        | ((node.left as u32) << 16),
                );
                node_words.push(node.right as u32 | ((node.cat_idx as u32) << 16));
                thresholds.push(node.threshold);
            }
            leaves.extend_from_slice(&tree.leaves);
            for b in &tree.cat_boundaries {
                cat_boundaries.push(cat_words.len() as u32 + *b);
            }
            cat_words.extend_from_slice(&tree.cat_words);
            tree_node_off.push(node_count);
            tree_leaf_off.push(leaves.len() as u32);
            tree_cat_off.push(cat_boundaries.len() as u32);
        }

        // 先排 section 布局（每个 section 8 字节对齐）
        let header_len = PACK_HEADER_BYTES + 7 * PACK_SECTION_ENTRY_BYTES;
        let mut offset = align8(header_len);
        let nodes_off = offset;
        offset = align8(offset + total_nodes * PACK_NODE_BYTES);
        let leaves_off = offset;
        offset = align8(offset + total_leaves * 4);
        let cat_bounds_off = offset;
        offset = align8(offset + cat_boundaries.len() * 4);
        let cat_words_off = offset;
        offset = align8(offset + cat_words.len() * 4);
        let tree_node_off_off = offset;
        offset = align8(offset + tree_node_off.len() * 4);
        let tree_leaf_off_off = offset;
        offset = align8(offset + tree_leaf_off.len() * 4);
        let tree_cat_off_off = offset;
        offset += tree_cat_off.len() * 4;
        let total_bytes = offset;

        let mut out = vec![0u8; total_bytes];
        // header
        out[0..4].copy_from_slice(&PACK_MAGIC.to_le_bytes());
        out[4..6].copy_from_slice(&PACK_FORMAT_VERSION.to_le_bytes());
        out[6..8].copy_from_slice(&PACK_KIND_ITEM.to_le_bytes());
        out[12..16].copy_from_slice(&(n_trees as u32).to_le_bytes());
        out[16..20].copy_from_slice(&(total_nodes as u32).to_le_bytes());
        out[20..24].copy_from_slice(&(total_leaves as u32).to_le_bytes());
        let max_nodes = trees
            .iter()
            .map(|t| t.nodes.len() as u32)
            .max()
            .unwrap_or(0);
        out[24..28].copy_from_slice(&max_nodes.to_le_bytes());
        out[28..30].copy_from_slice(&n_features.to_le_bytes());
        out[30..32].copy_from_slice(&0u16.to_le_bytes());
        out[32..36].copy_from_slice(&7u32.to_le_bytes());
        out[40..48].copy_from_slice(&(PACK_HEADER_BYTES as u64).to_le_bytes());
        out[48..56].copy_from_slice(&(total_bytes as u64).to_le_bytes());
        // sections
        let secs: [(u32, u32, usize, usize); 7] = [
            (
                section_id::NODES,
                PACK_NODE_BYTES as u32,
                nodes_off,
                total_nodes,
            ),
            (section_id::LEAVES, 4, leaves_off, total_leaves),
            (
                section_id::CAT_BOUNDARIES,
                4,
                cat_bounds_off,
                cat_boundaries.len(),
            ),
            (section_id::CAT_WORDS, 4, cat_words_off, cat_words.len()),
            (
                section_id::TREE_NODE_OFF,
                4,
                tree_node_off_off,
                tree_node_off.len(),
            ),
            (
                section_id::TREE_LEAF_OFF,
                4,
                tree_leaf_off_off,
                tree_leaf_off.len(),
            ),
            (
                section_id::TREE_CAT_OFF,
                4,
                tree_cat_off_off,
                tree_cat_off.len(),
            ),
        ];
        for (i, (id, elem_size, off, count)) in secs.iter().enumerate() {
            let base = PACK_HEADER_BYTES + i * PACK_SECTION_ENTRY_BYTES;
            out[base..base + 4].copy_from_slice(&id.to_le_bytes());
            out[base + 4..base + 8].copy_from_slice(&elem_size.to_le_bytes());
            out[base + 8..base + 16].copy_from_slice(&(*off as u64).to_le_bytes());
            out[base + 16..base + 24].copy_from_slice(&(*count as u64).to_le_bytes());
        }
        // nodes（每节点 16 字节：word0 word1 threshold_f64 交错）
        for n in 0..total_nodes {
            let base = nodes_off + n * PACK_NODE_BYTES;
            out[base..base + 4].copy_from_slice(&node_words[n * 2].to_le_bytes());
            out[base + 4..base + 8].copy_from_slice(&node_words[n * 2 + 1].to_le_bytes());
            out[base + 8..base + 16].copy_from_slice(&thresholds[n].to_le_bytes());
        }
        let mut pos = leaves_off;
        for v in &leaves {
            out[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
            pos += 4;
        }
        let mut pos = cat_bounds_off;
        for v in &cat_boundaries {
            out[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
            pos += 4;
        }
        let mut pos = cat_words_off;
        for v in &cat_words {
            out[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
            pos += 4;
        }
        for (off, arr) in [
            (tree_node_off_off, &tree_node_off),
            (tree_leaf_off_off, &tree_leaf_off),
            (tree_cat_off_off, &tree_cat_off),
        ] {
            let mut pos = off;
            for v in arr {
                out[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
                pos += 4;
            }
        }
        // payload sha256：先把字段清零再算，写回
        out[SHA_OFFSET..SHA_OFFSET + SHA_BYTES].fill(0);
        let digest = sha256::digest(&out);
        out[SHA_OFFSET..SHA_OFFSET + SHA_BYTES].copy_from_slice(&digest);
        out
    }

    fn align8(v: usize) -> usize {
        (v + 7) & !7
    }

    fn numeric_node(feature: u8, threshold: f64, left: u16, right: u16) -> TestNode {
        TestNode {
            feature,
            decision_type: 0,
            left,
            right,
            cat_idx: 0,
            threshold,
        }
    }

    fn leaf(i: u16) -> u16 {
        0x8000 | i
    }

    #[test]
    fn parses_synthetic_numeric_pack() {
        // 2 棵树：树0 = f0<=1.5 ? leaf0 : leaf1；树1 = f1<=0.25 ? leaf0 : leaf1
        let trees = vec![
            TestTree {
                nodes: vec![numeric_node(0, 1.5, leaf(0), leaf(1))],
                leaves: vec![1.0, 2.0],
                cat_words: vec![],
                cat_boundaries: vec![0],
            },
            TestTree {
                nodes: vec![numeric_node(1, 0.25, leaf(0), leaf(1))],
                leaves: vec![0.5, -0.5],
                cat_words: vec![],
                cat_boundaries: vec![0],
            },
        ];
        let bytes = build_test_pack(2, &trees);
        let pack = parse_pack(&bytes, true).expect("parse");
        assert_eq!(pack.meta.header.n_trees, 2);
        assert_eq!(pack.meta.header.total_nodes, 2);
        assert_eq!(pack.meta.header.total_leaves, 4);
        assert!(pack.meta.sha256_verified);
        assert_eq!(pack.meta.file_sha256, sha256::hex_digest(&bytes));
        // f0=1.0(<=1.5→leaf0=1.0)，f1=0.5(>0.25→leaf1=-0.5) → 0.5
        assert_eq!(
            crate::modelpack::tree::evaluate_row(&pack, &[1.0, 0.5], 0),
            0.5
        );
        // 相等走左：f0=1.5 → leaf0
        assert_eq!(
            crate::modelpack::tree::evaluate_row(&pack, &[1.5, 0.25], 0),
            1.5
        );
    }

    #[test]
    fn parses_synthetic_categorical_pack() {
        // 1 棵树：f0 类别分裂，位集 {2,5} → 左 leaf0，否则右 leaf1
        let trees = vec![TestTree {
            nodes: vec![TestNode {
                feature: 0,
                decision_type: 1,
                left: leaf(0),
                right: leaf(1),
                cat_idx: 0,
                threshold: 0.0,
            }],
            leaves: vec![10.0, -10.0],
            cat_words: vec![(1 << 2) | (1 << 5)],
            cat_boundaries: vec![0, 1],
        }];
        let bytes = build_test_pack(1, &trees);
        let pack = parse_pack(&bytes, true).expect("parse");
        assert_eq!(crate::modelpack::tree::evaluate_row(&pack, &[2.0], 0), 10.0);
        assert_eq!(crate::modelpack::tree::evaluate_row(&pack, &[5.0], 0), 10.0);
        assert_eq!(
            crate::modelpack::tree::evaluate_row(&pack, &[3.0], 0),
            -10.0
        );
        assert_eq!(
            crate::modelpack::tree::evaluate_row(&pack, &[-1.0], 0),
            -10.0
        );
        assert_eq!(
            crate::modelpack::tree::evaluate_row(&pack, &[40.0], 0),
            -10.0
        );
    }

    #[test]
    fn rejects_bad_magic_and_truncation() {
        let mut bytes = build_test_pack(
            1,
            &[TestTree {
                nodes: vec![numeric_node(0, 0.5, leaf(0), leaf(1))],
                leaves: vec![0.0, 1.0],
                cat_words: vec![],
                cat_boundaries: vec![0],
            }],
        );
        assert!(matches!(
            parse_pack(&bytes[..40], true),
            Err(OcrError::PackTruncated(_))
        ));
        bytes[0] = b'X';
        assert!(matches!(
            parse_pack(&bytes, true),
            Err(OcrError::PackMagic(_))
        ));
    }

    #[test]
    fn rejects_tampered_payload() {
        let mut bytes = build_test_pack(
            1,
            &[TestTree {
                nodes: vec![numeric_node(0, 0.5, leaf(0), leaf(1))],
                leaves: vec![0.0, 1.0],
                cat_words: vec![],
                cat_boundaries: vec![0],
            }],
        );
        // 改节点阈值的一个字节：结构仍合法，只有 payload sha256 会不匹配。
        let threshold_byte = PACK_HEADER_BYTES + 7 * PACK_SECTION_ENTRY_BYTES + 8;
        bytes[threshold_byte] ^= 0xff;
        assert!(matches!(
            parse_pack(&bytes, true),
            Err(OcrError::PackSha256 { .. })
        ));
        // 不校验 sha 时可以解析（只做结构校验）
        assert!(parse_pack(&bytes, false).is_ok());
    }
}
