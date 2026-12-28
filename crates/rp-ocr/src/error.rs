//! rp-ocr 统一错误类型。

/// OCR / 推荐运行时的错误。
#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("pack 不足 96 字节 header：{0} 字节")]
    PackTruncated(usize),
    #[error("magic 不是 RPPK：0x{0:08x}")]
    PackMagic(u32),
    #[error("不支持的 pack 格式版本：{0}")]
    PackFormatVersion(u16),
    #[error("未知 pack kind：{0}")]
    PackKind(u16),
    #[error("pack 布局错误：{0}")]
    PackLayout(String),
    #[error("pack payload sha256 不匹配（stored={stored} computed={computed}）")]
    PackSha256 { stored: String, computed: String },
    #[error("特征形状错误：{0}")]
    FeatureShape(String),
    #[error("请求非法：{0}")]
    BadRequest(String),
    #[error("候选装备索引越界：{0}")]
    CandidateOutOfRange(u32),
    #[error("数据表形状错误：{0}")]
    TablesShape(String),
    #[error("模型目录缺少文件：{0}")]
    MissingFile(String),
    #[error("模型权重形状不一致：{0}")]
    ModelShape(String),
    #[error("模型不可用：{0}")]
    ModelUnavailable(String),
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),
}

/// 便捷 Result。
pub type Result<T> = std::result::Result<T, OcrError>;
