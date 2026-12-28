//! 海斗强化标题的极小字分类器（对应旧版 hextech/model.ts）。
//!
//! 模型是「认字」而不是「认强化」：输入 24x24=576 灰度，隐藏 192（ReLU），输出 606 个字符的
//! log-softmax；再用官方名字表约束解码拼出强化名。因此海斗更新时新强化 = 新组合 + 老字，
//! 只有出现全新汉字才需要加字表重训。
//!
//! 浮点口径与旧版 TS 逐位对齐：h/logits/lp 都是 f32 存储，但每次乘加用 f64 计算后再 round 到 f32
//! （JS 的 Number 是 f64，Float32Array 赋值时 round）。

use std::collections::HashMap;
use std::path::Path;

use crate::error::{OcrError, Result};

/// 输入像素数（24x24）。
pub const INPUT_PIXELS: usize = 576;

/// 载入后的模型权重与字表。
#[derive(Debug, Clone)]
pub struct OcrModel {
    /// 输入层：576 x n2，行优先（行 = 像素，列 = 隐藏单元）。
    pub w1: Vec<f32>,
    /// 输入层偏置：n2。
    pub b1: Vec<f32>,
    /// 隐藏层：n2 x nc，行优先（行 = 隐藏单元，列 = 字符）。
    pub w2: Vec<f32>,
    /// 输出层偏置：nc。
    pub b2: Vec<f32>,
    /// 606 个字符。
    pub chars: Vec<String>,
    char_index: HashMap<String, usize>,
    n1: usize,
    n2: usize,
    nc: usize,
}

impl OcrModel {
    /// 从模型目录载入（W1.f32 / b1.f32 / W2.f32 / b2.f32 / chars.json）。
    pub fn load_dir(dir: &Path) -> Result<Self> {
        let read_f32 = |name: &str| -> Result<Vec<f32>> {
            let path = dir.join(name);
            let bytes = std::fs::read(&path).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    OcrError::MissingFile(path.display().to_string())
                } else {
                    OcrError::Io(err)
                }
            })?;
            if !bytes.len().is_multiple_of(4) {
                return Err(OcrError::ModelShape(format!(
                    "{} 长度 {} 不是 4 的整数倍",
                    path.display(),
                    bytes.len()
                )));
            }
            Ok(bytes
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes(c.try_into().expect("4B")))
                .collect())
        };
        let w1 = read_f32("W1.f32")?;
        let b1 = read_f32("b1.f32")?;
        let w2 = read_f32("W2.f32")?;
        let b2 = read_f32("b2.f32")?;
        let chars_path = dir.join("chars.json");
        let chars: Vec<String> =
            serde_json::from_slice(&std::fs::read(&chars_path).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    OcrError::MissingFile(chars_path.display().to_string())
                } else {
                    OcrError::Io(err)
                }
            })?)?;
        Self::new(w1, b1, w2, b2, chars)
    }

    /// 用权重直接构造并校验形状。
    pub fn new(
        w1: Vec<f32>,
        b1: Vec<f32>,
        w2: Vec<f32>,
        b2: Vec<f32>,
        chars: Vec<String>,
    ) -> Result<Self> {
        let n1 = INPUT_PIXELS;
        let n2 = b1.len();
        let nc = b2.len();
        if n2 == 0 || nc == 0 {
            return Err(OcrError::ModelShape("隐藏层或输出层为空".into()));
        }
        if w1.len() != n1 * n2 {
            return Err(OcrError::ModelShape(format!(
                "W1 长度 {} != {} x {}",
                w1.len(),
                n1,
                n2
            )));
        }
        if w2.len() != n2 * nc {
            return Err(OcrError::ModelShape(format!(
                "W2 长度 {} != {} x {}",
                w2.len(),
                n2,
                nc
            )));
        }
        if chars.len() != nc {
            return Err(OcrError::ModelShape(format!(
                "字表长度 {} != 输出维度 {}",
                chars.len(),
                nc
            )));
        }
        let mut char_index = HashMap::with_capacity(nc);
        for (i, ch) in chars.iter().enumerate() {
            if ch.is_empty() {
                return Err(OcrError::ModelShape(format!("字表第 {i} 项为空")));
            }
            char_index.entry(ch.clone()).or_insert(i);
        }
        for (name, values) in [("W1", &w1), ("b1", &b1), ("W2", &w2), ("b2", &b2)] {
            if let Some((i, _)) = values.iter().enumerate().find(|(_, v)| !v.is_finite()) {
                return Err(OcrError::ModelShape(format!("{name} 第 {i} 项不是有限数")));
            }
        }
        Ok(Self {
            w1,
            b1,
            w2,
            b2,
            chars,
            char_index,
            n1,
            n2,
            nc,
        })
    }

    /// 输入像素数。
    pub fn input_pixels(&self) -> usize {
        self.n1
    }

    /// 隐藏单元数。
    pub fn hidden(&self) -> usize {
        self.n2
    }

    /// 字符数。
    pub fn classes(&self) -> usize {
        self.nc
    }

    /// 字符 -> 下标。
    pub fn char_index(&self, ch: &str) -> Option<usize> {
        self.char_index.get(ch).copied()
    }

    /// 前向计算，结果写进 lp（log-softmax，复用缓冲区，热路径零分配）。
    ///
    /// h/logits/lp 由调用方提供以复用；长度分别应为 hidden/classes/classes。
    // 热循环按索引遍历（行优先/连续访问），不改成迭代器。
    #[allow(clippy::needless_range_loop)]
    pub fn forward_log_prob(
        &self,
        x: &[f32],
        h: &mut [f32],
        logits: &mut [f32],
        lp: &mut [f32],
    ) -> Result<()> {
        if x.len() != self.n1 {
            return Err(OcrError::FeatureShape(format!(
                "输入向量长度 {} != {}",
                x.len(),
                self.n1
            )));
        }
        if h.len() < self.n2 || logits.len() < self.nc || lp.len() < self.nc {
            return Err(OcrError::FeatureShape("前向缓冲区过小".into()));
        }
        let n2 = self.n2;
        let nc = self.nc;
        h[..n2].copy_from_slice(&self.b1[..n2]);
        // 循环交换 + 稀疏跳过：内层走 j（连续），x_i==0 直接跳过。
        for i in 0..self.n1 {
            let xi = x[i];
            if xi == 0.0 {
                continue;
            }
            let base = i * n2;
            let xi64 = xi as f64;
            for j in 0..n2 {
                h[j] = (h[j] as f64 + xi64 * self.w1[base + j] as f64) as f32;
            }
        }
        for value in h[..n2].iter_mut() {
            if *value < 0.0 {
                *value = 0.0;
            }
        }
        logits[..nc].copy_from_slice(&self.b2[..nc]);
        for j in 0..n2 {
            let hj = h[j];
            if hj == 0.0 {
                continue;
            }
            let base = j * nc;
            let hj64 = hj as f64;
            for k in 0..nc {
                logits[k] = (logits[k] as f64 + hj64 * self.w2[base + k] as f64) as f32;
            }
        }
        let mut mx = f32::NEG_INFINITY;
        for k in 0..nc {
            if logits[k] > mx {
                mx = logits[k];
            }
        }
        let mut sum = 0.0f64;
        for k in 0..nc {
            let value = ((logits[k] - mx) as f64).exp() as f32;
            lp[k] = value;
            sum += value as f64;
        }
        let lse = sum.ln();
        for k in 0..nc {
            lp[k] = ((logits[k] as f64 - mx as f64) - lse) as f32;
        }
        Ok(())
    }

    /// 便利版前向（测试/离线脚本用，内部自行分配缓冲区）。
    pub fn forward(&self, x: &[f32]) -> Result<Vec<f32>> {
        let mut h = vec![0.0f32; self.n2];
        let mut logits = vec![0.0f32; self.nc];
        let mut lp = vec![0.0f32; self.nc];
        self.forward_log_prob(x, &mut h, &mut logits, &mut lp)?;
        Ok(lp)
    }
}

/// names.json 的一条定义。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct OcrNameDefinition {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub rarity: Option<String>,
}

/// 读 names.json：返回（去重名字表，名字 -> id 定义）。
///
/// 同名不同 id 视为歧义，不建立 id 映射（与旧版 readOcrNames 一致）。
pub fn read_ocr_names(dir: &Path) -> Result<(Vec<String>, HashMap<String, u32>)> {
    let path = dir.join("names.json");
    let rows: Vec<OcrNameDefinition> =
        serde_json::from_slice(&std::fs::read(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                OcrError::MissingFile(path.display().to_string())
            } else {
                OcrError::Io(err)
            }
        })?)?;
    let mut names: Vec<String> = Vec::new();
    let mut definitions: HashMap<String, u32> = HashMap::new();
    let mut ambiguous: Vec<String> = Vec::new();
    for row in rows {
        let name = row.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        if !names.contains(&name) {
            names.push(name.clone());
        }
        if row.id == 0 || ambiguous.contains(&name) {
            continue;
        }
        match definitions.get(&name) {
            Some(existing) if *existing != row.id => {
                ambiguous.push(name.clone());
                definitions.remove(&name);
            }
            _ => {
                definitions.insert(name, row.id);
            }
        }
    }
    Ok((names, definitions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_model() -> OcrModel {
        let w1 = vec![0.5f32; INPUT_PIXELS * 2];
        let b1 = vec![0.0f32; 2];
        let w2 = vec![0.1f32; 2 * 3];
        let b2 = vec![0.0f32; 3];
        OcrModel::new(w1, b1, w2, b2, vec!["a".into(), "b".into(), "c".into()]).expect("tiny model")
    }

    #[test]
    fn forward_outputs_log_probabilities() {
        let model = tiny_model();
        let x = vec![1.0f32; INPUT_PIXELS];
        let lp = model.forward(&x).expect("forward");
        assert_eq!(lp.len(), 3);
        let sum: f64 = lp.iter().map(|v| (*v as f64).exp()).sum();
        assert!((sum - 1.0).abs() < 1e-5, "概率和 {sum}");
        for v in &lp {
            assert!(v.is_finite() && *v <= 1e-6);
        }
    }

    #[test]
    fn rejects_bad_shapes() {
        assert!(OcrModel::new(
            vec![0.0; 10],
            vec![0.0; 2],
            vec![0.0; 6],
            vec![0.0; 3],
            vec!["a".into(), "b".into(), "c".into()]
        )
        .is_err());
        assert!(OcrModel::new(
            vec![0.0; INPUT_PIXELS * 2],
            vec![0.0; 2],
            vec![0.0; 6],
            vec![0.0; 3],
            vec!["a".into()]
        )
        .is_err());
    }
}
