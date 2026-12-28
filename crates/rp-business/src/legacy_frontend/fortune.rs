//! 首页「抽个签」每日占卜（旧 renderer/utils/homeInsights.ts + views/HomeView.vue 移植）。
//!
//! 旧版语义（逐行对照 homeInsights.ts）：
//! - 抽签池 50 条（FORTUNE_POOL，当前全是 neutral 文案标签）；
//! - 当天已抽过 → 直接返回当天缓存结果（alreadyDrawn=true），不消耗随机数；
//! - 否则排除「最近 7 条历史」里的 id，候选为空则退回全池；
//! - index = floor(random() * pool.length) % pool.length；
//! - 历史追加当天条目并只保留最近 14 条；按账号 key 持久化（旧版 localStorage `rankpeek.home.fortune.<accountKey>`）。
//!
//! 与旧版唯一的刻意差异（任务书要求「按日期+账号确定」）：旧版用 Math.random()，
//! 新版默认用 sha256(accountKey|date|salt|counter) 派生 [0,1) 随机数，保证同一账号同一天结果可复现；
//! 选择逻辑本身（近 7 日去重 / 14 条历史 / 当天缓存）保持不变，并与旧 JS 注入 RNG 对拍。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::time::{format_local_date, now_ms};

/// 抽签文案池（旧 FORTUNE_POOL，顺序/文案/音色是 UI 契约）。
pub const FORTUNE_POOL: [Fortune; 50] = [
    Fortune::new("omen-1", "河道剑魔"),
    Fortune::new("omen-2", "/mute all"),
    Fortune::new("omen-3", "龙魂听牌"),
    Fortune::new("omen-4", "这个贾克斯"),
    Fortune::new("omen-5", "辅助给盾"),
    Fortune::new("omen-6", "弹幕开庭"),
    Fortune::new("omen-7", "飞雷神"),
    Fortune::new("omen-8", "上单出山"),
    Fortune::new("omen-9", "水晶没碎"),
    Fortune::new("omen-10", "主播开麦"),
    Fortune::new("omen-11", "一级设计"),
    Fortune::new("omen-12", "若有怜花意"),
    Fortune::new("omen-13", "问号慎点"),
    Fortune::new("omen-14", "大龙不语"),
    Fortune::new("omen-15", "补刀成神"),
    Fortune::new("omen-16", "天雷地火"),
    Fortune::new("omen-17", "对面也急"),
    Fortune::new("omen-18", "视野藏刀"),
    Fortune::new("omen-19", "回家洗澡"),
    Fortune::new("omen-20", "中单游走"),
    Fortune::new("omen-21", "切片预定"),
    Fortune::new("omen-22", "野辅联动"),
    Fortune::new("omen-23", "排位还债"),
    Fortune::new("omen-24", "登峰造極境"),
    Fortune::new("omen-25", "AD等三件"),
    Fortune::new("omen-26", "导播给慢放"),
    Fortune::new("omen-27", "双日凌空"),
    Fortune::new("omen-28", "打野读秒"),
    Fortune::new("omen-29", "最后一把"),
    Fortune::new("omen-30", "不破不立"),
    Fortune::new("omen-31", "赛后比伤害"),
    Fortune::new("omen-32", "解说席沉默"),
    Fortune::new("omen-33", "下路四包二"),
    Fortune::new("omen-34", "/remake"),
    Fortune::new("omen-35", "三打一被反杀"),
    Fortune::new("omen-36", "队友CBA"),
    Fortune::new("omen-37", "素材局"),
    Fortune::new("omen-38", "版本低语"),
    Fortune::new("omen-39", "老龙点名"),
    Fortune::new("omen-40", "慢刀割肉"),
    Fortune::new("omen-41", "闪现向前"),
    Fortune::new("omen-42", "妮蔻藏兵"),
    Fortune::new("omen-43", "打他蛋"),
    Fortune::new("omen-44", "弹幕别急"),
    Fortune::new("omen-45", "天神下凡"),
    Fortune::new("omen-46", "节目效果"),
    Fortune::new("omen-47", "队友像人"),
    Fortune::new("omen-48", "重铸荣光"),
    Fortune::new("omen-49", "翻过这座山"),
    Fortune::new("omen-50", "红眼镜"),
];

/// 运势音色（旧 FortuneTone；当前池全部 neutral）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FortuneTone {
    /// 吉。
    Good,
    /// 中。
    Neutral,
    /// 凶。
    Bad,
}

/// 一条抽签文案。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Fortune {
    /// id（持久化用）。
    pub id: &'static str,
    /// 文案标签（UI 展示）。
    pub label: &'static str,
    /// 音色。
    pub tone: FortuneTone,
    /// 补充文案（旧池均为空串）。
    pub text: &'static str,
}

impl Fortune {
    const fn new(id: &'static str, label: &'static str) -> Self {
        Self {
            id,
            label,
            tone: FortuneTone::Neutral,
            text: "",
        }
    }
}

/// 抽签历史条目（持久化）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FortuneHistoryEntry {
    /// 本地日期 YYYY-MM-DD。
    pub date: String,
    /// 抽到的 fortune id。
    pub fortune_id: String,
}

/// 抽签记录（持久化；旧 localStorage 结构）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FortuneRecord {
    /// 历史（最多 14 条）。
    pub history: Vec<FortuneHistoryEntry>,
}

/// 抽签结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FortuneDraw {
    /// 抽到（或当天已抽到的）文案。
    pub fortune: Fortune,
    /// 更新后的记录。
    pub record: FortuneRecord,
    /// 是否当天已抽过（缓存命中）。
    pub already_drawn: bool,
}

/// 抽签存储错误。
#[derive(Debug, thiserror::Error)]
pub enum FortuneError {
    /// 文件 IO 错误。
    #[error("fortune io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 原始错误。
        #[source]
        source: io::Error,
    },
}

/// 旧 `getTodayKey`：本地日期 YYYY-MM-DD。
///
/// 旧前端用浏览器本地时区；Rust 侧由调用方传入 UTC 偏移分钟数（如 Asia/Shanghai = 480）。
pub fn get_today_key(epoch_ms: i64, utc_offset_minutes: i32) -> String {
    format_local_date(epoch_ms, utc_offset_minutes)
}

/// 便捷入口：当前时间（UTC 日期；旧版本地时区由调用方按需传 offset）。
pub fn current_today_key(utc_offset_minutes: i32) -> String {
    get_today_key(now_ms(), utc_offset_minutes)
}

/// 旧 `getFortuneById`。
pub fn get_fortune_by_id(id: &str) -> Option<Fortune> {
    FORTUNE_POOL
        .iter()
        .copied()
        .find(|fortune| fortune.id == id)
}

/// 旧 `getCurrentFortune`：当天的缓存结果。
pub fn get_current_fortune(record: &FortuneRecord, today_key: &str) -> Option<Fortune> {
    record
        .history
        .iter()
        .find(|entry| entry.date == today_key)
        .and_then(|entry| get_fortune_by_id(&entry.fortune_id))
}

/// 旧 `drawDailyFortune` 的选择逻辑（注入 RNG，便于与旧 JS 对拍）。
pub fn draw_daily_fortune_with_rng(
    record: &FortuneRecord,
    today_key: &str,
    mut random: impl FnMut() -> f64,
) -> FortuneDraw {
    if let Some(current) = get_current_fortune(record, today_key) {
        return FortuneDraw {
            fortune: current,
            record: record.clone(),
            already_drawn: true,
        };
    }

    let recent_ids: Vec<&str> = record
        .history
        .iter()
        .rev()
        .take(7)
        .map(|entry| entry.fortune_id.as_str())
        .collect();
    let candidates: Vec<Fortune> = FORTUNE_POOL
        .iter()
        .copied()
        .filter(|fortune| !recent_ids.contains(&fortune.id))
        .collect();
    let pool: Vec<Fortune> = if candidates.is_empty() {
        FORTUNE_POOL.to_vec()
    } else {
        candidates
    };
    let index = ((random() * pool.len() as f64).floor() as usize) % pool.len();
    let fortune = pool[index];

    let mut history = record.history.clone();
    history.push(FortuneHistoryEntry {
        date: today_key.to_string(),
        fortune_id: fortune.id.to_string(),
    });
    let keep_from = history.len().saturating_sub(14);
    let history = history.split_off(keep_from);
    FortuneDraw {
        fortune,
        record: FortuneRecord { history },
        already_drawn: false,
    }
}

/// 确定性抽签：同一 account_key + 本地日期必得同一结果（任务书要求）。
///
/// 种子 = sha256(accountKey | todayKey | ":rankpeek-home-fortune" | counter)，取前 8 字节构造 [0,1)。
pub fn draw_daily_fortune(
    record: &FortuneRecord,
    today_key: &str,
    account_key: &str,
) -> FortuneDraw {
    let mut counter: u64 = 0;
    draw_daily_fortune_with_rng(record, today_key, || {
        let random = deterministic_random(account_key, today_key, counter);
        counter = counter.saturating_add(1);
        random
    })
}

fn deterministic_random(account_key: &str, today_key: &str, counter: u64) -> f64 {
    let mut hasher = Sha256::new();
    hasher.update(account_key.as_bytes());
    hasher.update(b"|");
    hasher.update(today_key.as_bytes());
    hasher.update(b":rankpeek-home-fortune|");
    hasher.update(counter.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    let value = u64::from_le_bytes(bytes) >> 11;
    value as f64 / ((1_u64 << 53) as f64)
}

/// 抽签持久化（本 crate 自有用户态目录，不动 rp-store 的 user-store.json）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FortuneStore {
    root: PathBuf,
}

impl FortuneStore {
    /// 指定存储目录（通常是 `BusinessPaths::user_aux_dir()/fortune`）。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 存储目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 某个账号的记录文件路径（账号 key 只以 sha256 前缀落文件名，避免明文 puuid）。
    pub fn record_path(&self, account_key: &str) -> PathBuf {
        self.root
            .join(format!("{}.json", account_hash(account_key)))
    }

    /// 读取记录；文件缺失/损坏一律回退空记录（旧 localStorage safeReadJson 同口径）。
    pub fn load(&self, account_key: &str) -> FortuneRecord {
        let path = self.record_path(account_key);
        let Ok(bytes) = fs::read(&path) else {
            return FortuneRecord::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// 原子写入记录。
    pub fn save(&self, account_key: &str, record: &FortuneRecord) -> Result<(), FortuneError> {
        fs::create_dir_all(&self.root).map_err(|error| FortuneError::Io {
            path: self.root.to_string_lossy().into_owned(),
            source: error,
        })?;
        let path = self.record_path(account_key);
        let bytes = serde_json::to_vec_pretty(record).map_err(|error| FortuneError::Io {
            path: path.to_string_lossy().into_owned(),
            source: io::Error::other(error.to_string()),
        })?;
        write_atomic(&path, &bytes).map_err(|error| FortuneError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })
    }

    /// 每日一次抽签：当天已抽返回缓存；否则确定性抽取并落盘。
    pub fn draw(&self, account_key: &str, today_key: &str) -> Result<FortuneDraw, FortuneError> {
        let record = self.load(account_key);
        let draw = draw_daily_fortune(&record, today_key, account_key);
        if !draw.already_drawn {
            self.save(account_key, &draw.record)?;
        }
        Ok(draw)
    }
}

fn account_hash(account_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(account_key.as_bytes());
    let digest = hasher.finalize();
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "fortune.json".to_string());
    let temp = parent.join(format!(".{file_name}.tmp"));
    fs::write(&temp, bytes)?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    fs::rename(&temp, path)
}
