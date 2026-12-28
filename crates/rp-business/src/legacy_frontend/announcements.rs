//! 公告中心/启动公告（旧 renderer/services/rankpeekCloudClient.ts + components/AnnouncementCenter.vue 移植）。
//!
//! 旧版语义：
//! - GET `/app/announcements?version&platform&locale&channel=stable`（信封 `{success,data:[...]}`），
//!   失败静默返回空数组（公告是可选功能，不能影响启动）；
//! - GET `/app/announcements/archive?...&limit=20` 拉归档；
//! - 已读/忽略状态存 localStorage，两个集合各自只保留最近 80 个 id；
//!   特殊公告 id `__update__` 永不记已读/忽略；
//! - 未读 = 未 read 且未 dismissed（面板打开时全部标记已读）；
//! - 启动弹窗只弹 `display === 'modal'` 且未 dismissed 的公告。
//!
//! Rust 版：base URL 由 `RANKPEEK_CLOUD_API_BASE_URL` 注入（**默认不配置 = 不请求真实云端**，
//! 走本地夹具 `RANKPEEK_ANNOUNCEMENT_FIXTURE`）；请求走 `HttpTransport`，测试用 MockTransport；
//! 已读/忽略状态落 `<dataRoot>/user-store/rp-business/announcements.json`（本 crate 自有用户态文件）。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

use crate::http::{HttpRequest, HttpTransport};

/// 公告 API base URL 环境变量（不配置则只用本地夹具，不请求真实云端）。
pub const CLOUD_API_BASE_URL_ENV: &str = "RANKPEEK_CLOUD_API_BASE_URL";
/// 本地公告夹具路径环境变量（离线模式）。
pub const ANNOUNCEMENT_FIXTURE_ENV: &str = "RANKPEEK_ANNOUNCEMENT_FIXTURE";
/// 特殊公告 id：更新公告，永不记已读/忽略（旧版同口径）。
pub const UPDATE_ANNOUNCEMENT_ID: &str = "__update__";
/// 已读/忽略集合最大保留条数。
pub const ANNOUNCEMENT_ID_CAP: usize = 80;

/// 公告级别。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnouncementLevel {
    /// 普通。
    #[default]
    Info,
    /// 重要。
    Warning,
    /// 紧急。
    Critical,
}

impl AnnouncementLevel {
    /// 旧版 UI 中文标签（普通/重要/紧急）。
    pub fn label(self) -> &'static str {
        match self {
            AnnouncementLevel::Info => "普通",
            AnnouncementLevel::Warning => "重要",
            AnnouncementLevel::Critical => "紧急",
        }
    }

    /// 从字符串解析；未知按 info（旧版落默认值）。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
            "warning" => AnnouncementLevel::Warning,
            "critical" => AnnouncementLevel::Critical,
            _ => AnnouncementLevel::Info,
        }
    }
}

impl<'de> Deserialize<'de> for AnnouncementLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(deserializer)?;
        Ok(Self::parse(raw.as_deref()))
    }
}

/// 展示方式：panel=只进铃铛面板（默认）；modal=启动弹窗。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnouncementDisplay {
    /// 铃铛面板。
    #[default]
    Panel,
    /// 启动弹窗。
    Modal,
}

impl AnnouncementDisplay {
    /// 从字符串解析；未知按 panel（服务端默认）。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
            "modal" => AnnouncementDisplay::Modal,
            _ => AnnouncementDisplay::Panel,
        }
    }
}

impl<'de> Deserialize<'de> for AnnouncementDisplay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(deserializer)?;
        Ok(Self::parse(raw.as_deref()))
    }
}

/// 一条公告（字段与旧 RankPeekAnnouncement 一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Announcement {
    /// 公告 id。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 正文（纯文本，可能含换行/列表；UI 用 `parse_announcement_body` 分层渲染）。
    pub body: String,
    /// 级别。
    pub level: AnnouncementLevel,
    /// 外链。
    pub link_url: Option<String>,
    /// 开始时间（ISO 字符串）。
    pub starts_at: Option<String>,
    /// 结束时间（ISO 字符串）。
    pub ends_at: Option<String>,
    /// 展示方式。
    pub display: AnnouncementDisplay,
    /// 是否更新公告。
    pub is_update: bool,
    /// 创建时间（ISO 字符串）。
    pub created_at: Option<String>,
}

/// 公告查询参数（旧 RankPeekAnnouncementQuery）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnouncementQuery {
    /// 客户端版本。
    pub version: String,
    /// 平台（win32 等）。
    pub platform: String,
    /// 语言（zh-CN 等）。
    pub locale: String,
    /// 频道（stable/beta）。
    pub channel: String,
}

impl Default for AnnouncementQuery {
    fn default() -> Self {
        Self {
            version: "0.0.0".to_string(),
            platform: "win32".to_string(),
            locale: "zh-CN".to_string(),
            channel: "stable".to_string(),
        }
    }
}

/// 公告客户端配置。
#[derive(Debug, Clone)]
pub struct AnnouncementConfig {
    /// 云端 base URL；`None` = 离线，只读夹具。
    pub base_url: Option<String>,
    /// 离线夹具路径（base_url 为空时使用）。
    pub fixture_path: Option<PathBuf>,
    /// 查询参数。
    pub query: AnnouncementQuery,
    /// 归档拉取条数（旧版默认 20、上限 50）。
    pub archive_limit: usize,
    /// 出站 User-Agent。
    pub user_agent: String,
    /// 请求超时。
    pub request_timeout: std::time::Duration,
    /// 响应体上限。
    pub max_body_bytes: usize,
}

impl Default for AnnouncementConfig {
    fn default() -> Self {
        Self {
            base_url: None,
            fixture_path: None,
            query: AnnouncementQuery::default(),
            archive_limit: 20,
            user_agent: format!("RankPeek/{}", crate::APP_VERSION),
            request_timeout: std::time::Duration::from_secs(8),
            max_body_bytes: 4 * 1024 * 1024,
        }
    }
}

impl AnnouncementConfig {
    /// 从环境变量读取：base URL + 夹具路径（都不配 = 完全离线且无数据）。
    pub fn from_env() -> Self {
        let mut config = Self::default();
        if let Ok(base_url) = std::env::var(CLOUD_API_BASE_URL_ENV) {
            let base_url = base_url.trim().trim_end_matches('/');
            if !base_url.is_empty() {
                config.base_url = Some(base_url.to_string());
            }
        }
        if let Ok(fixture) = std::env::var(ANNOUNCEMENT_FIXTURE_ENV) {
            if !fixture.trim().is_empty() {
                config.fixture_path = Some(PathBuf::from(fixture.trim()));
            }
        }
        config
    }

    /// 配置云端 base URL（测试/联调用）。
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        let base_url = base_url.into();
        let base_url = base_url.trim().trim_end_matches('/');
        self.base_url = if base_url.is_empty() {
            None
        } else {
            Some(base_url.to_string())
        };
        self
    }

    /// 配置离线夹具。
    pub fn with_fixture(mut self, path: impl Into<PathBuf>) -> Self {
        self.fixture_path = Some(path.into());
        self
    }

    /// 覆盖查询参数。
    pub fn with_query(mut self, query: AnnouncementQuery) -> Self {
        self.query = query;
        self
    }

    /// 是否配置了云端地址（否则走离线夹具）。
    pub fn is_online(&self) -> bool {
        self.base_url.is_some()
    }

    /// 组装请求 URL（供测试/排查；UI 不需要直接调用）。",
    pub fn endpoint(&self, path: &str) -> String {
        let base = self.base_url.as_deref().unwrap_or_default();
        let query = &self.query;
        let mut url = format!(
            "{base}{path}?version={}&platform={}&locale={}&channel={}",
            encode_query(&query.version),
            encode_query(&query.platform),
            encode_query(&query.locale),
            encode_query(&query.channel)
        );
        if path.ends_with("/archive") {
            url.push_str(&format!("&limit={}", self.archive_limit.clamp(1, 50)));
        }
        url
    }
}

/// 公告状态（已读/忽略，持久化）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AnnouncementState {
    /// 已读 id（最多 80 条）。
    pub read: Vec<String>,
    /// 已忽略 id（最多 80 条）。
    pub dismissed: Vec<String>,
}

impl AnnouncementState {
    /// 是否已读（`__update__` 恒 false）。
    pub fn is_read(&self, id: &str) -> bool {
        if id == UPDATE_ANNOUNCEMENT_ID {
            return false;
        }
        self.read.iter().any(|stored| stored == id)
    }

    /// 是否已忽略（`__update__` 恒 false）。
    pub fn is_dismissed(&self, id: &str) -> bool {
        if id == UPDATE_ANNOUNCEMENT_ID {
            return false;
        }
        self.dismissed.iter().any(|stored| stored == id)
    }

    /// 标记已读（`__update__` 不记）。
    pub fn mark_read(&mut self, id: &str) {
        push_capped(&mut self.read, id);
    }

    /// 标记忽略（`__update__` 不记）。
    pub fn dismiss(&mut self, id: &str) {
        push_capped(&mut self.dismissed, id);
    }
}

fn push_capped(ids: &mut Vec<String>, id: &str) {
    let id = id.trim();
    if id.is_empty() || id == UPDATE_ANNOUNCEMENT_ID || ids.iter().any(|stored| stored == id) {
        return;
    }
    ids.push(id.to_string());
    if ids.len() > ANNOUNCEMENT_ID_CAP {
        let excess = ids.len() - ANNOUNCEMENT_ID_CAP;
        ids.drain(0..excess);
    }
}

/// 公告状态存储（`<dataRoot>/user-store/rp-business/announcements.json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnouncementStateStore {
    path: PathBuf,
}

impl AnnouncementStateStore {
    /// 指定状态文件路径。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 状态文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 读取状态；缺失/损坏回退空状态（旧 localStorage 安全读取同口径）。
    pub fn load(&self) -> AnnouncementState {
        let Ok(bytes) = fs::read(&self.path) else {
            return AnnouncementState::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// 原子写入状态。
    pub fn save(&self, state: &AnnouncementState) -> Result<(), AnnouncementError> {
        let parent = self
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        fs::create_dir_all(&parent).map_err(|error| AnnouncementError::Io {
            path: parent.to_string_lossy().into_owned(),
            source: error,
        })?;
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|error| AnnouncementError::InvalidState(error.to_string()))?;
        let file_name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "announcements.json".to_string());
        let temp = parent.join(format!(".{file_name}.tmp"));
        fs::write(&temp, &bytes).map_err(|error| AnnouncementError::Io {
            path: temp.to_string_lossy().into_owned(),
            source: error,
        })?;
        if self.path.exists() {
            fs::remove_file(&self.path).map_err(|error| AnnouncementError::Io {
                path: self.path.to_string_lossy().into_owned(),
                source: error,
            })?;
        }
        fs::rename(&temp, &self.path).map_err(|error| AnnouncementError::Io {
            path: self.path.to_string_lossy().into_owned(),
            source: error,
        })
    }

    /// 载入 → 修改 → 落盘。
    pub fn update(
        &self,
        mutate: impl FnOnce(&mut AnnouncementState),
    ) -> Result<AnnouncementState, AnnouncementError> {
        let mut state = self.load();
        mutate(&mut state);
        self.save(&state)?;
        Ok(state)
    }
}

/// 公告错误。
#[derive(Debug, Error)]
pub enum AnnouncementError {
    /// 文件 IO 错误。
    #[error("announcement io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 原始错误。
        #[source]
        source: std::io::Error,
    },
    /// 状态 JSON 错误。
    #[error("announcement state error: {0}")]
    InvalidState(String),
}

fn encode_query(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(*byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

/// 公告正文分块（旧 AnnouncementCenter.parseAnnouncementBody：标题/小标题/条目/正文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementBlock {
    /// 类型：title/heading/item/text。
    pub kind: String,
    /// 文本。
    pub text: String,
}

/// 旧 `parseAnnouncementBody`：按行分层，不解析 HTML/Markdown（远程内容不直接当 HTML 渲染）。
pub fn parse_announcement_body(raw: Option<&str>) -> Vec<AnnouncementBlock> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let mut blocks = Vec::new();
    for line in raw.split('\n') {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(item) = strip_list_item(text) {
            blocks.push(AnnouncementBlock {
                kind: "item".to_string(),
                text: item.to_string(),
            });
            continue;
        }
        if is_heading(text) {
            blocks.push(AnnouncementBlock {
                kind: "heading".to_string(),
                text: text.trim_end_matches(['：', ':']).trim().to_string(),
            });
            continue;
        }
        if is_version_title(text) {
            blocks.push(AnnouncementBlock {
                kind: "title".to_string(),
                text: text.trim_end_matches(['：', ':']).trim().to_string(),
            });
            continue;
        }
        blocks.push(AnnouncementBlock {
            kind: "text".to_string(),
            text: text.to_string(),
        });
    }
    blocks
}

fn strip_list_item(text: &str) -> Option<&str> {
    let mut chars = text.chars();
    let first = chars.next()?;
    if !matches!(first, '·' | '•' | '-' | '*' | '+') {
        return None;
    }
    let rest = chars.as_str().trim_start();
    if rest.is_empty() {
        return None;
    }
    Some(rest)
}

fn is_heading(text: &str) -> bool {
    if !(text.ends_with('：') || text.ends_with(':')) {
        return false;
    }
    if text.contains(char::is_whitespace) {
        return false;
    }
    let len = text.chars().count();
    (1..=14).contains(&len)
}

fn is_version_title(text: &str) -> bool {
    let mut chars = text.trim_start().chars().peekable();
    if matches!(chars.peek(), Some('v' | 'V')) {
        chars.next();
    }
    let mut leading_digits = 0_usize;
    while matches!(chars.peek(), Some(ch) if ch.is_ascii_digit()) {
        leading_digits += 1;
        chars.next();
    }
    if leading_digits == 0 {
        return false;
    }
    let mut groups = 0_usize;
    while matches!(chars.peek(), Some('.')) {
        chars.next();
        let mut digits = 0_usize;
        while matches!(chars.peek(), Some(ch) if ch.is_ascii_digit()) {
            digits += 1;
            chars.next();
        }
        if digits == 0 {
            return false;
        }
        groups += 1;
    }
    if groups == 0 {
        return false;
    }
    let rest: String = chars.collect();
    let rest = rest.trim_start();
    rest.starts_with("更新")
        || rest.starts_with("版本")
        || rest.starts_with("发布")
        || rest.starts_with("公告")
}

/// 带状态的公告视图（供 UI 列表/角标直接消费）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementView {
    /// 公告原文。
    #[serde(flatten)]
    pub announcement: Announcement,
    /// 是否已读。
    pub read: bool,
    /// 是否已忽略。
    pub dismissed: bool,
}

impl AnnouncementView {
    /// 是否未读（未读且未忽略，旧版角标口径）。
    pub fn is_unread(&self) -> bool {
        !self.read && !self.dismissed
    }
}

/// 一次刷新的数据来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnouncementSource {
    /// 云端接口。
    Network,
    /// 本地夹具（离线）。
    Fixture,
    /// 无数据（未配置且无夹具/请求失败）。
    Unavailable,
}

/// 一次刷新的结果（UI：未读数/列表/弹窗/归档都从这里取）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementSnapshot {
    /// 活跃公告（带已读/忽略标记）。
    pub active: Vec<AnnouncementView>,
    /// 归档公告（带标记；仅面板展示用）。
    pub archive: Vec<AnnouncementView>,
    /// 未读数（active 里未读且未忽略）。
    pub unread_count: usize,
    /// 启动弹窗候选（display=modal 且未忽略的第一条）。
    pub modal: Option<AnnouncementView>,
    /// 数据来源。
    pub source: AnnouncementSource,
    /// 非致命错误（请求失败等，公告功能不阻塞启动）。
    pub errors: Vec<String>,
    /// 刷新时间（Unix 毫秒）。
    pub fetched_at_ms: i64,
}

impl AnnouncementSnapshot {
    /// 空快照。
    pub fn empty(source: AnnouncementSource, fetched_at_ms: i64) -> Self {
        Self {
            active: Vec::new(),
            archive: Vec::new(),
            unread_count: 0,
            modal: None,
            source,
            errors: Vec::new(),
            fetched_at_ms,
        }
    }

    /// 面板展示列表：归档非空时用「活跃 + 归档去重」（旧版 mergeAnnouncementLists 同口径）。
    pub fn panel_announcements(&self) -> Vec<AnnouncementView> {
        if self.archive.is_empty() {
            return self.active.clone();
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut merged = Vec::new();
        for view in self.active.iter().chain(self.archive.iter()) {
            if seen.insert(view.announcement.id.clone()) {
                merged.push(view.clone());
            }
        }
        merged
    }
}

/// 公告中心（拉取 + 已读/忽略状态 + UI 快照）。
pub struct AnnouncementCenter<T: HttpTransport> {
    http: T,
    config: AnnouncementConfig,
    state_store: AnnouncementStateStore,
    clock: std::sync::Arc<dyn crate::time::Clock>,
    last: std::sync::Mutex<Option<AnnouncementSnapshot>>,
}

impl<T: HttpTransport> AnnouncementCenter<T> {
    /// 组装公告中心。
    pub fn new(
        http: T,
        config: AnnouncementConfig,
        state_store: AnnouncementStateStore,
        clock: std::sync::Arc<dyn crate::time::Clock>,
    ) -> Self {
        Self {
            http,
            config,
            state_store,
            clock,
            last: std::sync::Mutex::new(None),
        }
    }

    /// 配置。
    pub fn config(&self) -> &AnnouncementConfig {
        &self.config
    }

    /// 传输层（测试里用来检查请求 URL/次数）。
    pub fn transport(&self) -> &T {
        &self.http
    }

    /// 状态存储。
    pub fn state_store(&self) -> &AnnouncementStateStore {
        &self.state_store
    }

    /// 拉取公告并刷新快照；请求失败不 panic、不阻塞启动。
    pub fn refresh(&self) -> AnnouncementSnapshot {
        let now = self.clock.now_ms();
        let source;
        let mut errors = Vec::new();
        let (active, archive) = if self.config.is_online() {
            source = AnnouncementSource::Network;
            let active = self.online_list(false, now, &mut errors);
            let archive = self.online_list(true, now, &mut errors);
            (active, archive)
        } else if let Some(fixture) = &self.config.fixture_path {
            source = AnnouncementSource::Fixture;
            match load_announcements_file(fixture) {
                Ok(announcements) => (announcements, Vec::new()),
                Err(error) => {
                    errors.push(error);
                    (Vec::new(), Vec::new())
                }
            }
        } else {
            source = AnnouncementSource::Unavailable;
            (Vec::new(), Vec::new())
        };
        // The user can dismiss or read an announcement while the network request runs.
        let state = self.state_store.load();
        let snapshot = build_snapshot(active, archive, &state, source, errors, now);
        *self.last.lock().expect("announcement cache lock") = Some(snapshot.clone());
        snapshot
    }

    /// 最近一次刷新结果（未刷新过返回 None；不发请求）。
    pub fn current(&self) -> Option<AnnouncementSnapshot> {
        self.last.lock().expect("announcement cache lock").clone()
    }

    /// 未读数（最近一次刷新；未刷新为 0）。
    pub fn unread_count(&self) -> usize {
        self.current()
            .map(|snapshot| snapshot.unread_count)
            .unwrap_or(0)
    }

    /// 启动弹窗候选（最近一次刷新；未刷新为 None）。
    pub fn modal(&self) -> Option<AnnouncementView> {
        self.current().and_then(|snapshot| snapshot.modal)
    }

    /// 标记单条已读并返回更新后的快照（列表/未读数立即变化）。
    pub fn mark_read(&self, id: &str) -> Result<AnnouncementSnapshot, AnnouncementError> {
        let state = self.state_store.update(|state| state.mark_read(id))?;
        Ok(self.recompose(state))
    }

    /// 忽略单条公告并返回更新后的快照。
    pub fn dismiss(&self, id: &str) -> Result<AnnouncementSnapshot, AnnouncementError> {
        let state = self.state_store.update(|state| state.dismiss(id))?;
        Ok(self.recompose(state))
    }

    /// 全部标记已读（旧版打开面板时调用）并返回更新后的快照。
    pub fn mark_all_read(&self) -> Result<AnnouncementSnapshot, AnnouncementError> {
        let Some(current) = self.current() else {
            return Ok(AnnouncementSnapshot::empty(
                AnnouncementSource::Unavailable,
                self.clock.now_ms(),
            ));
        };
        let ids: Vec<String> = current
            .active
            .iter()
            .map(|view| view.announcement.id.clone())
            .collect();
        let state = self.state_store.update(|state| {
            for id in &ids {
                state.mark_read(id);
            }
        })?;
        Ok(self.recompose(state))
    }

    fn recompose(&self, state: AnnouncementState) -> AnnouncementSnapshot {
        let now = self.clock.now_ms();
        let Some(previous) = self.current() else {
            return AnnouncementSnapshot::empty(AnnouncementSource::Unavailable, now);
        };
        let mut snapshot = build_snapshot(
            previous
                .active
                .into_iter()
                .map(|view| view.announcement)
                .collect(),
            previous
                .archive
                .into_iter()
                .map(|view| view.announcement)
                .collect(),
            &state,
            previous.source,
            previous.errors,
            now,
        );
        snapshot.fetched_at_ms = now;
        *self.last.lock().expect("announcement cache lock") = Some(snapshot.clone());
        snapshot
    }

    fn online_list(&self, archive: bool, now: i64, errors: &mut Vec<String>) -> Vec<Announcement> {
        use sha2::{Digest, Sha256};
        let path = if archive {
            "/app/announcements/archive"
        } else {
            "/app/announcements"
        };
        let key = format!("{:x}", Sha256::digest(self.config.endpoint(path)));
        let cache = crate::cache::FileCache::new(self.state_store.path().with_extension("lists"));
        match self.fetch_announcements(archive) {
            Ok(list) => {
                // Cache an empty response too, so a withdrawal cannot be resurrected.
                if let Ok(bytes) = serde_json::to_vec(&list) {
                    let _ = cache.put(
                        &key,
                        &bytes,
                        Some(std::time::Duration::from_secs(86400)),
                        now,
                    );
                }
                list
            }
            Err(err) => {
                errors.push(format!("{path} {err}"));
                let mut list: Vec<Announcement> = cache
                    .get(&key, now)
                    .ok()
                    .flatten()
                    .filter(|hit| {
                        !hit.expired && hit.entry.bytes.len() <= self.config.max_body_bytes
                    })
                    .and_then(|hit| serde_json::from_slice(&hit.entry.bytes).ok())
                    .unwrap_or_default();
                // Offline copies are for the panel only, never replay a startup modal.
                for item in &mut list {
                    item.display = AnnouncementDisplay::Panel;
                }
                list
            }
        }
    }

    fn fetch_announcements(&self, archive: bool) -> Result<Vec<Announcement>, String> {
        let path = if archive {
            "/app/announcements/archive"
        } else {
            "/app/announcements"
        };
        let request = HttpRequest {
            url: self.config.endpoint(path),
            user_agent: self.config.user_agent.clone(),
            timeout: self.config.request_timeout,
            max_body_bytes: self.config.max_body_bytes,
            headers: Vec::new(),
        };
        let response = self.http.get(&request).map_err(|error| error.to_string())?;
        if response.status != 200 {
            return Err(format!("HTTP {}", response.status));
        }
        parse_api_announcements(&response.body)
    }
}

fn build_snapshot(
    active: Vec<Announcement>,
    archive: Vec<Announcement>,
    state: &AnnouncementState,
    source: AnnouncementSource,
    errors: Vec<String>,
    fetched_at_ms: i64,
) -> AnnouncementSnapshot {
    let active: Vec<AnnouncementView> = active
        .into_iter()
        .map(|announcement| view_with_state(announcement, state))
        .collect();
    let archive: Vec<AnnouncementView> = archive
        .into_iter()
        .map(|announcement| view_with_state(announcement, state))
        .collect();
    let unread_count = active.iter().filter(|view| view.is_unread()).count();
    let modal = active
        .iter()
        .find(|view| view.announcement.display == AnnouncementDisplay::Modal && !view.dismissed)
        .cloned();
    AnnouncementSnapshot {
        active,
        archive,
        unread_count,
        modal,
        source,
        errors,
        fetched_at_ms,
    }
}

fn view_with_state(announcement: Announcement, state: &AnnouncementState) -> AnnouncementView {
    let read = state.is_read(&announcement.id);
    let dismissed = state.is_dismissed(&announcement.id);
    AnnouncementView {
        announcement,
        read,
        dismissed,
    }
}

fn parse_api_announcements(body: &[u8]) -> Result<Vec<Announcement>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|error| format!("公告响应不是 JSON: {error}"))?;
    let success = value
        .get("success")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !success {
        let message = value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("公告接口返回 success=false");
        return Err(message.to_string());
    }
    let data = value
        .get("data")
        .cloned()
        .unwrap_or(serde_json::Value::Array(Vec::new()));
    serde_json::from_value::<Vec<Announcement>>(data)
        .map_err(|error| format!("公告 data 解析失败: {error}"))
}

fn load_announcements_file(path: &Path) -> Result<Vec<Announcement>, String> {
    let bytes = fs::read(path).map_err(|error| format!("读取公告夹具失败: {error}"))?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("公告夹具 JSON 错: {error}"))?;
    let data = if value.is_array() {
        value
    } else {
        value
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Array(Vec::new()))
    };
    serde_json::from_value::<Vec<Announcement>>(data)
        .map_err(|error| format!("公告夹具 data 解析失败: {error}"))
}

/// 别名：旧版组件函数名。
pub fn parse_announcement_blocks(raw: Option<&str>) -> Vec<AnnouncementBlock> {
    parse_announcement_body(raw)
}

/// 默认状态文件路径：`<user_aux_dir>/announcements.json`。
pub fn default_state_path(user_aux_dir: &Path) -> PathBuf {
    user_aux_dir.join("announcements.json")
}

/// 便捷入口：离线夹具模式（不请求真实云端）。
pub fn fixture_config(fixture: impl Into<PathBuf>) -> AnnouncementConfig {
    AnnouncementConfig::default().with_fixture(fixture)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announcement(id: &str, level: &str, display: &str) -> Announcement {
        Announcement {
            id: id.to_string(),
            title: format!("title-{id}"),
            body: "v1.6.1 更新\n分类：\n· 第一条\n正文".to_string(),
            level: AnnouncementLevel::parse(Some(level)),
            display: AnnouncementDisplay::parse(Some(display)),
            ..Announcement::default()
        }
    }

    #[test]
    fn levels_and_displays_are_tolerant() {
        assert_eq!(
            AnnouncementLevel::parse(Some("warning")),
            AnnouncementLevel::Warning
        );
        assert_eq!(
            AnnouncementLevel::parse(Some("critical")),
            AnnouncementLevel::Critical
        );
        assert_eq!(
            AnnouncementLevel::parse(Some("weird")),
            AnnouncementLevel::Info
        );
        assert_eq!(AnnouncementLevel::parse(None), AnnouncementLevel::Info);
        assert_eq!(
            AnnouncementDisplay::parse(Some("modal")),
            AnnouncementDisplay::Modal
        );
        assert_eq!(
            AnnouncementDisplay::parse(Some("panel")),
            AnnouncementDisplay::Panel
        );
        assert_eq!(
            AnnouncementDisplay::parse(Some("weird")),
            AnnouncementDisplay::Panel
        );
        assert_eq!(AnnouncementLevel::Warning.label(), "重要");
        assert_eq!(AnnouncementLevel::Critical.label(), "紧急");
        assert_eq!(AnnouncementLevel::Info.label(), "普通");
    }

    #[test]
    fn state_caps_ids_and_ignores_update_announcement() {
        let mut state = AnnouncementState::default();
        state.mark_read(UPDATE_ANNOUNCEMENT_ID);
        state.dismiss(UPDATE_ANNOUNCEMENT_ID);
        assert!(!state.is_read(UPDATE_ANNOUNCEMENT_ID));
        assert!(!state.is_dismissed(UPDATE_ANNOUNCEMENT_ID));
        assert!(state.read.is_empty());
        assert!(state.dismissed.is_empty());

        for index in 0..100 {
            state.mark_read(&format!("id-{index}"));
            state.mark_read(&format!("id-{index}"));
        }
        assert_eq!(state.read.len(), ANNOUNCEMENT_ID_CAP);
        assert!(state.read.contains(&"id-99".to_string()));
        assert!(!state.read.contains(&"id-0".to_string()));
    }

    #[test]
    fn body_blocks_match_old_parser() {
        let blocks = parse_announcement_body(Some(
            "v1.6.1 更新\n分类：\n· 第一条\n- 第二条\n正文第一段\n\n正文第二段",
        ));
        let kinds: Vec<&str> = blocks.iter().map(|block| block.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec!["title", "heading", "item", "item", "text", "text"]
        );
        assert_eq!(blocks[0].text, "v1.6.1 更新");
        assert_eq!(blocks[1].text, "分类");
        assert_eq!(blocks[2].text, "第一条");
        assert_eq!(blocks[3].text, "第二条");
        assert_eq!(blocks[4].text, "正文第一段");
        assert_eq!(blocks[5].text, "正文第二段");
        assert!(parse_announcement_body(None).is_empty());
        assert!(parse_announcement_body(Some("   \n  ")).is_empty());
    }

    #[test]
    fn version_title_detection() {
        assert!(is_version_title("v1.6.1 更新"));
        assert!(is_version_title("1.6.0 版本说明"));
        assert!(is_version_title("1.5.2 发布"));
        assert!(is_version_title("16.21 公告"));
        // 旧正则 ^v?\d+(\.\d+)+ 至少要求一个 .数字 组，所以 "1.6 更新" 也算版本标题
        assert!(is_version_title("1.6 更新"));
        assert!(!is_version_title("v1.6.1"));
        assert!(!is_version_title("更新"));
    }

    #[test]
    fn snapshot_builds_unread_and_modal() {
        let state = AnnouncementState::default();
        let active = vec![
            announcement("a", "info", "panel"),
            announcement("b", "warning", "modal"),
            announcement("__update__", "info", "panel"),
        ];
        let snapshot = build_snapshot(
            active.clone(),
            Vec::new(),
            &state,
            AnnouncementSource::Fixture,
            Vec::new(),
            1,
        );
        assert_eq!(snapshot.unread_count, 3);
        assert_eq!(
            snapshot
                .modal
                .as_ref()
                .map(|view| view.announcement.id.as_str()),
            Some("b")
        );
        assert_eq!(snapshot.panel_announcements().len(), 3);

        let mut state = AnnouncementState::default();
        state.mark_read("a");
        state.dismiss("b");
        let snapshot = build_snapshot(
            active,
            vec![announcement("old", "info", "panel")],
            &state,
            AnnouncementSource::Fixture,
            Vec::new(),
            2,
        );
        assert_eq!(snapshot.unread_count, 1);
        assert!(snapshot.modal.is_none());
        assert_eq!(snapshot.panel_announcements().len(), 4);
    }

    #[test]
    fn offline_announcement_is_panel_only_and_expires() {
        use crate::http::{mock::MockTransport, HttpResponse};
        use std::sync::Arc;
        let clock = Arc::new(crate::time::ManualClock::new(1000));
        let tmp = std::env::temp_dir().join(format!("rp-ann-v2-{}", std::process::id()));
        let http = MockTransport::new(vec![
            Ok(HttpResponse {
                status: 200,
                body: br#"{"success":true,"data":[{"id":"test","display":"modal"}]}"#.to_vec(),
            }),
            Ok(HttpResponse {
                status: 200,
                body: br#"{"success":true,"data":[]}"#.to_vec(),
            }),
        ]);
        let center = AnnouncementCenter::new(
            http,
            AnnouncementConfig::default().with_base_url("https://mock.invalid"),
            AnnouncementStateStore::new(tmp.join("state.json")),
            clock.clone(),
        );
        assert!(center.refresh().modal.is_some());
        let offline = center.refresh();
        assert_eq!(offline.active.len(), 1);
        assert!(offline.modal.is_none());
        clock.advance(86_400_001);
        assert!(center.refresh().active.is_empty());
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn endpoint_builds_query() {
        let config = AnnouncementConfig::default()
            .with_base_url("https://cloud.example/")
            .with_query(AnnouncementQuery {
                version: "1.6.1".to_string(),
                platform: "win32".to_string(),
                locale: "zh-CN".to_string(),
                channel: "stable".to_string(),
            });
        assert_eq!(
            config.endpoint("/app/announcements"),
            "https://cloud.example/app/announcements?version=1.6.1&platform=win32&locale=zh-CN&channel=stable"
        );
        assert!(config
            .endpoint("/app/announcements/archive")
            .ends_with("&limit=20"));
    }
}
