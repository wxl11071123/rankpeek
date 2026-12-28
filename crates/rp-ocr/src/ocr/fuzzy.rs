//! 模糊解码（对应旧版 hextech/fuzzyDecode.ts）。
//!
//! 在约束解码之上，允许「切分位数与名字字数对不上」和「个别字读错」：
//! 把格子序列与名字字符序列做带 gap 的动态规划对齐，每个 gap 记一次惩罚，
//! 只在 gap 数 <= maxGaps 时才算合法候选；分数仍按匹配字数归一，门槛与严格解码一致。

use std::collections::HashMap;

/// 不计分的字符：标点和空格（位置固定、信息量低，模型对窄笔画判别力弱）。
pub const SKIP_CHARS: &[char] = &[
    '，', '。', '！', '？', '、', '；', '：', '…', '—', '·', '「', '」', '『', '』', '（', '）',
    '《', '》', ' ', '-', '_',
];

/// 判断一个字符是否不计分。
pub fn is_skip_char(ch: char) -> bool {
    SKIP_CHARS.contains(&ch)
}

/// 对齐结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlignResult {
    /// 匹配上的字数。
    pub matched: usize,
    /// 总 gap 数（插入 + 删除）。
    pub gaps: u32,
    /// 求和后的对数概率（含 gap 惩罚）。
    pub total: f64,
    /// total / matched。
    pub avg: f64,
}

const NEG: f64 = -1e9;

/// 单个候选名字与格子序列的对齐全过程。
pub fn align_name(
    lp_arr: &[Option<&[f32]>],
    name: &str,
    char_index: &HashMap<String, usize>,
    gap_penalty: f64,
    max_gaps: u32,
) -> Option<AlignResult> {
    let nc = lp_arr.len();
    let chars: Vec<char> = name.chars().collect();
    let nk = chars.len();
    if nc == 0 || nk == 0 {
        return None;
    }
    if (nc as i64 - nk as i64).unsigned_abs() as u32 > max_gaps {
        return None;
    }
    let mut total = vec![NEG; nk + 1];
    let mut gaps = vec![0u32; nk + 1];
    let mut matched = vec![0u32; nk + 1];
    total[0] = 0.0;
    let mut next_total = vec![NEG; nk + 1];
    let mut next_gaps = vec![0u32; nk + 1];
    let mut next_matched = vec![0u32; nk + 1];
    for lp in lp_arr.iter() {
        next_total.fill(NEG);
        next_gaps.fill(0);
        next_matched.fill(0);
        for j in 0..=nk {
            if total[j] <= NEG {
                continue;
            }
            // (1) 这一格当 gap（多出来的格子）
            let g = gaps[j] + 1;
            if g <= max_gaps && total[j] + gap_penalty > next_total[j] {
                next_total[j] = total[j] + gap_penalty;
                next_gaps[j] = g;
                next_matched[j] = matched[j];
            }
            // (2) 这一格匹配下一个字符
            if j < nk {
                let ch = chars[j];
                if is_skip_char(ch) {
                    // 标点：不计分，但占位（对齐要正确推进）
                    if total[j] > next_total[j + 1] {
                        next_total[j + 1] = total[j];
                        next_gaps[j + 1] = gaps[j];
                        next_matched[j + 1] = matched[j];
                    }
                } else if let Some(ci) = char_index.get(&ch.to_string()).copied() {
                    if let Some(lp) = lp {
                        let v = total[j] + lp[ci] as f64;
                        if v > next_total[j + 1] {
                            next_total[j + 1] = v;
                            next_gaps[j + 1] = gaps[j];
                            next_matched[j + 1] = matched[j] + 1;
                        }
                    }
                }
            }
        }
        total.copy_from_slice(&next_total);
        gaps.copy_from_slice(&next_gaps);
        matched.copy_from_slice(&next_matched);
    }
    // 收尾：名字里剩下的字符全部当 gap
    let mut best: Option<AlignResult> = None;
    for j in 0..=nk {
        if total[j] <= NEG {
            continue;
        }
        let rest = (nk - j) as u32;
        let g = gaps[j] + rest;
        if g > max_gaps {
            continue;
        }
        let t = total[j] + rest as f64 * gap_penalty;
        let m = matched[j];
        if m == 0 {
            continue;
        }
        let avg = t / m as f64;
        if best.is_none_or(|cur| avg > cur.avg) {
            best = Some(AlignResult {
                matched: m as usize,
                gaps: g,
                total: t,
                avg,
            });
        }
    }
    best
}

/// 模糊打分结果。
#[derive(Debug, Clone, PartialEq)]
pub struct FuzzyScored {
    pub name: String,
    pub avg: f64,
    pub second: f64,
    pub n: usize,
    pub gaps: u32,
    pub matched: usize,
}

/// 在所有候选名字里做模糊打分，返回最优与次优的 avg。
pub fn score_fuzzy(
    lp_arr: &[Option<&[f32]>],
    all_names: &[String],
    char_index: &HashMap<String, usize>,
    gap_penalty: f64,
    max_gaps: u32,
) -> Option<FuzzyScored> {
    let mut best: Option<FuzzyScored> = None;
    let mut runner_up = f64::NEG_INFINITY;
    for nm in all_names {
        let Some(r) = align_name(lp_arr, nm, char_index, gap_penalty, max_gaps) else {
            continue;
        };
        match &mut best {
            None => {
                best = Some(FuzzyScored {
                    name: nm.clone(),
                    avg: r.avg,
                    second: 0.0,
                    n: lp_arr.len(),
                    gaps: r.gaps,
                    matched: r.matched,
                });
            }
            Some(cur) => {
                if r.avg > cur.avg {
                    runner_up = runner_up.max(cur.avg);
                    *cur = FuzzyScored {
                        name: nm.clone(),
                        avg: r.avg,
                        second: 0.0,
                        n: lp_arr.len(),
                        gaps: r.gaps,
                        matched: r.matched,
                    };
                } else if r.avg > runner_up {
                    runner_up = r.avg;
                }
            }
        }
    }
    if let Some(cur) = best.as_mut() {
        cur.second = runner_up;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(chars: &[&str]) -> HashMap<String, usize> {
        chars
            .iter()
            .enumerate()
            .map(|(i, c)| ((*c).to_string(), i))
            .collect()
    }

    #[test]
    fn align_exact_match() {
        // 两格、名字两字，每格 logP 都是 -0.1 / -0.2
        let lp0 = vec![-0.1f32, -5.0, -5.0];
        let lp1 = vec![-5.0, -0.2, -5.0];
        let arr: Vec<Option<&[f32]>> = vec![Some(&lp0), Some(&lp1)];
        let idx = index(&["甲", "乙"]);
        let r = align_name(&arr, "甲乙", &idx, -5.0, 2).expect("align");
        assert_eq!(r.matched, 2);
        assert_eq!(r.gaps, 0);
        // 单字 logP 是 f32，转 f64 求和后与 -0.15 有 ~6e-9 的舍入差。
        assert!((r.avg - (-0.15)).abs() < 1e-6);
    }

    #[test]
    fn align_allows_one_gap() {
        // 3 格、名字 2 字：多一格 → 1 个 gap
        let lp0 = vec![-0.1f32, -5.0];
        let lp1 = vec![-5.0, -0.2];
        let lp2 = vec![-5.0, -5.0];
        let arr: Vec<Option<&[f32]>> = vec![Some(&lp0), Some(&lp1), Some(&lp2)];
        let idx = index(&["甲", "乙"]);
        let r = align_name(&arr, "甲乙", &idx, -5.0, 2).expect("align");
        assert_eq!(r.matched, 2);
        assert_eq!(r.gaps, 1);
    }

    #[test]
    fn align_rejects_too_many_gaps() {
        let lp = vec![-0.1f32];
        let arr: Vec<Option<&[f32]>> = vec![Some(&lp)];
        let idx = index(&["甲"]);
        assert!(align_name(&arr, "甲乙丙丁", &idx, -5.0, 2).is_none());
    }
}
