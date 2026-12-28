//! 批量树遍历器（对应旧版 `hextech/model/tree.ts`）。
//!
//! 关键语义（逐条与旧版/训练端一致）：
//! - 节点按 u32 word 读：`word0 = feature | dt<<8 | left<<16`，`word1 = right | cat_idx<<16`；
//! - 阈值 f64，视图起点 nodes+8，节点 n 的阈值下标是 `n<<1`；
//! - 数值分裂 **`fval <= threshold` 走左**（不是 `<`）；
//! - 类别分裂：`c = int(fval)`，`c<0` 走右；否则 `w = begin + (c>>5)`，
//!   `w < end && bit(c&31)` 命中走左，未命中（含训练没见过的值）走右；
//! - 子节点 u16：bit15=1 表示叶子（低 15 位为树内叶子序号），否则为树内分裂节点相对序号；
//! - 叶子 f32 读入、**f64 累加**，输出原始 margin；sigmoid 用 f64。

use super::format::PackViews;

/// 子节点编码里的叶子标志位。
pub const LEAF_FLAG: u16 = 0x8000;
/// 子节点编码里叶序号掩码。
pub const LEAF_INDEX_MASK: u16 = 0x7fff;
/// 类别分裂判定：`decision_type & 1`，在 word0 里是 bit8。
const CATEGORICAL_MASK: u32 = 0x100;

/// 数值稳定 sigmoid（与 Python/TS 参考实现同式）。
pub fn sigmoid(margin: f64) -> f64 {
    if margin >= 0.0 {
        1.0 / (1.0 + (-margin).exp())
    } else {
        let e = margin.exp();
        e / (1.0 + e)
    }
}

/// 树遍历诊断计数（golden 对拍用；热路径不传）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Diagnostics {
    /// 所有 walk 里「类别值未命中位集 → 走右」的节点总数。
    pub cat_miss_nodes: u64,
    /// 所有 walk 里「数值特征恰好等于阈值」的节点总数。
    pub numeric_equal_nodes: u64,
    /// 访问过的数值特征里离最近阈值的最小绝对差（忽略 |threshold|<1e-30 的退化阈值）。
    pub min_numeric_threshold_gap: Option<f64>,
}

/// 对一行特征求值，返回原始 margin（所有树叶子之和）。
///
/// `diag` 给定时顺带累计诊断计数（只给测试/对拍用）。
pub fn walk_row(
    pack: &PackViews,
    features: &[f32],
    row_offset: usize,
    mut diag: Option<&mut Diagnostics>,
) -> f64 {
    let n_features = pack.n_features();
    let n_trees = pack.n_trees();
    let node_words = &pack.node_words;
    let thresholds = &pack.node_thresholds;
    let leaves = &pack.leaves;
    let cat_boundaries = &pack.cat_boundaries;
    let cat_words = &pack.cat_words;
    let mut sum = 0.0f64;
    for t in 0..n_trees {
        let tree_base = pack.tree_node_off[t] as usize;
        let leaf_base = pack.tree_leaf_off[t] as usize;
        let cat_base = pack.tree_cat_off[t] as usize;
        let mut rel = 0usize;
        loop {
            let node_index = tree_base + rel;
            let word_index = node_index << 2;
            let w0 = node_words[word_index];
            let w1 = node_words[word_index + 1];
            let enc: u16 = if (w0 & CATEGORICAL_MASK) != 0 {
                let c = features[row_offset + (w0 & 0xff) as usize] as i64;
                if c < 0 {
                    if let Some(d) = diag.as_deref_mut() {
                        d.cat_miss_nodes += 1;
                    }
                    (w1 & 0xffff) as u16
                } else {
                    let begin = cat_boundaries[cat_base + (w1 >> 16) as usize] as usize;
                    let end = cat_boundaries[cat_base + (w1 >> 16) as usize + 1] as usize;
                    let word = begin + ((c as u32) >> 5) as usize;
                    if word < end && ((cat_words[word] >> (c as u32 & 31)) & 1) == 1 {
                        (w0 >> 16) as u16
                    } else {
                        if let Some(d) = diag.as_deref_mut() {
                            d.cat_miss_nodes += 1;
                        }
                        (w1 & 0xffff) as u16
                    }
                }
            } else {
                let feature = (w0 & 0xff) as usize;
                debug_assert!(feature < n_features);
                let fval = features[row_offset + feature] as f64;
                let threshold = thresholds[node_index << 1];
                if let Some(d) = diag.as_deref_mut() {
                    if fval == threshold {
                        d.numeric_equal_nodes += 1;
                    }
                    if threshold.abs() >= 1e-30 {
                        let gap = (fval - threshold).abs();
                        d.min_numeric_threshold_gap = Some(match d.min_numeric_threshold_gap {
                            Some(cur) if cur <= gap => cur,
                            _ => gap,
                        });
                    }
                }
                if fval <= threshold {
                    (w0 >> 16) as u16
                } else {
                    (w1 & 0xffff) as u16
                }
            };
            if (enc & LEAF_FLAG) != 0 {
                sum += leaves[leaf_base + (enc & LEAF_INDEX_MASK) as usize] as f64;
                break;
            }
            rel = enc as usize;
        }
    }
    sum
}

/// 对一行 **f64 特征**求值，返回原始 margin。
///
/// 只给「树遍历语义」对拍用（golden `walk-probes.jsonl`）：那些探针把特征值精确构造成
/// `threshold` / `nextafter(threshold, ±inf)` 的 f64 值来测 `<=` 与 f64 阈值语义，
/// 不能先压成 f32（生产路径的特征是 f32，见 [`evaluate_rows`]）。
pub fn walk_row_f64(
    pack: &PackViews,
    features: &[f64],
    row_offset: usize,
    mut diag: Option<&mut Diagnostics>,
) -> f64 {
    let n_trees = pack.n_trees();
    let mut sum = 0.0f64;
    for t in 0..n_trees {
        let tree_base = pack.tree_node_off[t] as usize;
        let leaf_base = pack.tree_leaf_off[t] as usize;
        let cat_base = pack.tree_cat_off[t] as usize;
        let mut rel = 0usize;
        loop {
            let node_index = tree_base + rel;
            let word_index = node_index << 2;
            let w0 = pack.node_words[word_index];
            let w1 = pack.node_words[word_index + 1];
            let enc: u16 = if (w0 & CATEGORICAL_MASK) != 0 {
                let c = features[row_offset + (w0 & 0xff) as usize] as i64;
                if c < 0 {
                    if let Some(d) = diag.as_deref_mut() {
                        d.cat_miss_nodes += 1;
                    }
                    (w1 & 0xffff) as u16
                } else {
                    let begin = pack.cat_boundaries[cat_base + (w1 >> 16) as usize] as usize;
                    let end = pack.cat_boundaries[cat_base + (w1 >> 16) as usize + 1] as usize;
                    let word = begin + ((c as u32) >> 5) as usize;
                    if word < end && ((pack.cat_words[word] >> (c as u32 & 31)) & 1) == 1 {
                        (w0 >> 16) as u16
                    } else {
                        if let Some(d) = diag.as_deref_mut() {
                            d.cat_miss_nodes += 1;
                        }
                        (w1 & 0xffff) as u16
                    }
                }
            } else {
                let fval = features[row_offset + (w0 & 0xff) as usize];
                let threshold = pack.node_thresholds[node_index << 1];
                if let Some(d) = diag.as_deref_mut() {
                    if fval == threshold {
                        d.numeric_equal_nodes += 1;
                    }
                    if threshold.abs() >= 1e-30 {
                        let gap = (fval - threshold).abs();
                        d.min_numeric_threshold_gap = Some(match d.min_numeric_threshold_gap {
                            Some(cur) if cur <= gap => cur,
                            _ => gap,
                        });
                    }
                }
                if fval <= threshold {
                    (w0 >> 16) as u16
                } else {
                    (w1 & 0xffff) as u16
                }
            };
            if (enc & LEAF_FLAG) != 0 {
                sum += pack.leaves[leaf_base + (enc & LEAF_INDEX_MASK) as usize] as f64;
                break;
            }
            rel = enc as usize;
        }
    }
    sum
}

/// 走一棵树，返回（树内叶序号，访问节点数）。用于诊断/单测。
pub fn walk_tree(
    pack: &PackViews,
    features: &[f32],
    row_offset: usize,
    tree_index: usize,
) -> (usize, u32) {
    let tree_base = pack.tree_node_off[tree_index] as usize;
    let cat_base = pack.tree_cat_off[tree_index] as usize;
    let node_words = &pack.node_words;
    let thresholds = &pack.node_thresholds;
    let cat_boundaries = &pack.cat_boundaries;
    let cat_words = &pack.cat_words;
    let mut rel = 0usize;
    let mut nodes_visited = 0u32;
    loop {
        let node_index = tree_base + rel;
        let word_index = node_index << 2;
        let w0 = node_words[word_index];
        let w1 = node_words[word_index + 1];
        nodes_visited += 1;
        let enc: u16 = if (w0 & CATEGORICAL_MASK) != 0 {
            let c = features[row_offset + (w0 & 0xff) as usize] as i64;
            if c < 0 {
                (w1 & 0xffff) as u16
            } else {
                let begin = cat_boundaries[cat_base + (w1 >> 16) as usize] as usize;
                let end = cat_boundaries[cat_base + (w1 >> 16) as usize + 1] as usize;
                let word = begin + ((c as u32) >> 5) as usize;
                if word < end && ((cat_words[word] >> (c as u32 & 31)) & 1) == 1 {
                    (w0 >> 16) as u16
                } else {
                    (w1 & 0xffff) as u16
                }
            }
        } else {
            let fval = features[row_offset + (w0 & 0xff) as usize] as f64;
            if fval <= thresholds[node_index << 1] {
                (w0 >> 16) as u16
            } else {
                (w1 & 0xffff) as u16
            }
        };
        if (enc & LEAF_FLAG) != 0 {
            return ((enc & LEAF_INDEX_MASK) as usize, nodes_visited);
        }
        rel = enc as usize;
    }
}

/// 单行求值（行内按树序），返回原始 margin。调试/小批量用。
pub fn evaluate_row(pack: &PackViews, features: &[f32], row_offset: usize) -> f64 {
    let mut sum = 0.0f64;
    for t in 0..pack.n_trees() {
        let (leaf, _) = walk_tree(pack, features, row_offset, t);
        sum += pack.leaves[pack.tree_leaf_off[t] as usize + leaf] as f64;
    }
    sum
}

/// 对 `row_count` 行做批量求值，结果写入 `out`（每行一个 margin）。
pub fn evaluate_rows(
    pack: &PackViews,
    features: &[f32],
    row_count: usize,
    out: &mut [f64],
) -> crate::error::Result<()> {
    let n_features = pack.n_features();
    if features.len() != row_count * n_features {
        return Err(crate::error::OcrError::FeatureShape(format!(
            "特征矩阵形状不符：{} != {} × {}",
            features.len(),
            row_count,
            n_features
        )));
    }
    if out.len() < row_count {
        return Err(crate::error::OcrError::FeatureShape(format!(
            "输出缓冲区过小：{} < {}",
            out.len(),
            row_count
        )));
    }
    for v in out[..row_count].iter_mut() {
        *v = 0.0;
    }
    for t in 0..pack.n_trees() {
        let tree_base = pack.tree_node_off[t] as usize;
        let leaf_base = pack.tree_leaf_off[t] as usize;
        let cat_base = pack.tree_cat_off[t] as usize;
        for (r, out_r) in out.iter_mut().enumerate().take(row_count) {
            let row_offset = r * n_features;
            let mut rel = 0usize;
            loop {
                let node_index = tree_base + rel;
                let word_index = node_index << 2;
                let w0 = pack.node_words[word_index];
                let w1 = pack.node_words[word_index + 1];
                let enc: u16 = if (w0 & CATEGORICAL_MASK) != 0 {
                    let c = features[row_offset + (w0 & 0xff) as usize] as i64;
                    if c < 0 {
                        (w1 & 0xffff) as u16
                    } else {
                        let begin = pack.cat_boundaries[cat_base + (w1 >> 16) as usize] as usize;
                        let end = pack.cat_boundaries[cat_base + (w1 >> 16) as usize + 1] as usize;
                        let word = begin + ((c as u32) >> 5) as usize;
                        if word < end && ((pack.cat_words[word] >> (c as u32 & 31)) & 1) == 1 {
                            (w0 >> 16) as u16
                        } else {
                            (w1 & 0xffff) as u16
                        }
                    }
                } else {
                    let fval = features[row_offset + (w0 & 0xff) as usize] as f64;
                    if fval <= pack.node_thresholds[node_index << 1] {
                        (w0 >> 16) as u16
                    } else {
                        (w1 & 0xffff) as u16
                    }
                };
                if (enc & LEAF_FLAG) != 0 {
                    *out_r += pack.leaves[leaf_base + (enc & LEAF_INDEX_MASK) as usize] as f64;
                    break;
                }
                rel = enc as usize;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigmoid_matches_reference() {
        assert!((sigmoid(0.0) - 0.5).abs() < 1e-15);
        assert!((sigmoid(1.0) - 0.7310585786300049).abs() < 1e-12);
        assert!((sigmoid(-1.0) - 0.2689414213699951).abs() < 1e-12);
        assert!((sigmoid(40.0) - 1.0).abs() < 1e-15);
        assert!(sigmoid(-40.0) < 1e-15);
    }
}
