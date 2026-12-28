//! 界面设置持久化：复用旧版 user-store JSON 结构，写到**新的**用户目录。
//!
//! - 读取：`rp_store::UserStore::from_file`（旧版 schema，未知字段原样保留）；
//! - 写入：只更新 `settings.ui` 子对象与 `metadata.updatedAt`，其余字段原样写回；
//! - 位置：`%LOCALAPPDATA%\RankPeek-Rust\user-store\rankpeek-user-store.json`
//!   （可用 `RANKPEEK_UI_DATA_ROOT` 覆盖）。**不读写旧版数据目录**。
//!
//! 首版持久化字段：界面语言 / 主题 / 数据源 / 低频心跳开关。

use std::path::{Path, PathBuf};

use rp_core::now_unix_ms;
#[cfg(test)]
use rp_store::UserStore;
use serde::{Deserialize, Serialize};

use crate::data::{DemoScenario, SourceKind};
use crate::i18n::Lang;
use crate::theme::ThemeChoice;

/// 新用户数据根覆盖环境变量。
pub const UI_DATA_ROOT_ENV: &str = "RANKPEEK_UI_DATA_ROOT";

/// 窗口位置/大小（逻辑点，屏幕坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowBounds {
    /// 窗口左上角 x（屏幕坐标）。
    pub x: f32,
    /// 窗口左上角 y（屏幕坐标）。
    pub y: f32,
    /// 内容区宽度。
    pub width: f32,
    /// 内容区高度。
    pub height: f32,
}

impl WindowBounds {
    /// 合理性校验（防止保存 0 尺寸/越界值导致下次启动不可见）。
    pub fn valid(self) -> bool {
        let finite = self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite();
        finite
            && self.width >= 800.0
            && self.height >= 500.0
            && self.width <= 10_000.0
            && self.height <= 10_000.0
            && self.x > -20_000.0
            && self.y > -20_000.0
    }

    /// `with_inner_size` 参数。
    pub fn size(self) -> [f32; 2] {
        [self.width, self.height]
    }

    /// `with_position` 参数。
    pub fn position(self) -> [f32; 2] {
        [self.x, self.y]
    }
}

/// 持久化的界面设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiSettings {
    /// 界面语言：`zh` / `en`。
    #[serde(default = "default_lang")]
    pub lang: String,
    /// 主题：`dark` / `light` / `system`。
    #[serde(default = "default_theme")]
    pub theme: String,
    /// 数据源：`lcu` / `mock`。
    #[serde(default = "default_source")]
    pub source: String,
    /// 低频心跳（旧字段；新版本用 `heartbeat_secs`，保留用于兼容旧设置文件）。
    #[serde(default = "default_heartbeat")]
    pub heartbeat: bool,
    /// 心跳间隔秒数（0 = 关闭；`None` 表示旧设置文件，回退 `heartbeat`）。
    #[serde(default)]
    pub heartbeat_secs: Option<u64>,
    /// Mock 演示状态。
    #[serde(default = "default_demo")]
    pub demo: String,
    /// Mock 自动轮播开关。
    #[serde(default)]
    pub demo_auto: bool,
    /// 界面缩放（1.0 = 100%）。
    #[serde(default = "default_zoom")]
    pub zoom: f32,
    /// 窗口位置/大小（None = 首次启动用默认值）。
    #[serde(default)]
    pub window: Option<WindowBounds>,
    /// 侧栏宽度（旧版可拖 200-340，默认 252）。
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
}

fn default_lang() -> String {
    "zh".to_owned()
}
fn default_theme() -> String {
    "dark".to_owned()
}
fn default_source() -> String {
    "lcu".to_owned()
}
fn default_heartbeat() -> bool {
    true
}
fn default_demo() -> String {
    "closed".to_owned()
}
fn default_zoom() -> f32 {
    1.0
}
fn default_sidebar_width() -> f32 {
    252.0
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            lang: default_lang(),
            theme: default_theme(),
            source: default_source(),
            heartbeat: default_heartbeat(),
            heartbeat_secs: None,
            demo: default_demo(),
            demo_auto: false,
            zoom: default_zoom(),
            window: None,
            sidebar_width: default_sidebar_width(),
        }
    }
}

impl UiSettings {
    /// 从 App 当前状态构造。
    #[allow(clippy::too_many_arguments)]
    pub fn from_app(
        lang: Lang,
        theme: ThemeChoice,
        source: SourceKind,
        heartbeat_secs: u64,
        demo: DemoScenario,
        demo_auto: bool,
        zoom: f32,
    ) -> Self {
        Self {
            lang: lang.code().split('-').next().unwrap_or("zh").to_owned(),
            theme: theme.code().to_owned(),
            source: source.code().to_owned(),
            heartbeat: heartbeat_secs > 0,
            heartbeat_secs: Some(heartbeat_secs),
            demo: demo.code().to_owned(),
            demo_auto,
            zoom: zoom.clamp(0.5, 3.0),
            window: None,
            sidebar_width: default_sidebar_width(),
        }
    }

    /// 新壳构建持久化设置（旧版 7 入口；不含语言/缩放切换）。
    pub fn from_shell(theme: ThemeChoice, source: SourceKind, sidebar_width: f32) -> Self {
        Self {
            theme: theme.code().to_owned(),
            source: source.code().to_owned(),
            sidebar_width: sidebar_width.clamp(200.0, 340.0),
            ..Self::default()
        }
    }

    /// 解析语言（未知值回退中文）。
    pub fn lang(&self) -> Lang {
        Lang::parse(&self.lang).unwrap_or_default()
    }

    /// 解析主题（未知值回退深色）。
    pub fn theme(&self) -> ThemeChoice {
        ThemeChoice::parse(&self.theme).unwrap_or_default()
    }

    /// 解析数据源（未知值回退真实 LCU）。
    pub fn source(&self) -> SourceKind {
        SourceKind::parse(&self.source).unwrap_or_default()
    }

    /// 从 JSON 值解析（兼容旧设置文件；仅测试使用）。
    #[cfg(test)]
    pub fn from_json_value(value: serde_json::Value) -> Option<Self> {
        serde_json::from_value(value).ok()
    }

    /// 心跳间隔秒数（0 = 关闭；兼容旧 `heartbeat` 布尔字段）。
    pub fn heartbeat_secs(&self) -> u64 {
        match self.heartbeat_secs {
            Some(secs) => secs.min(3600),
            None => {
                if self.heartbeat {
                    5
                } else {
                    0
                }
            }
        }
    }

    /// 解析 Mock 演示状态。
    pub fn demo(&self) -> DemoScenario {
        DemoScenario::parse(&self.demo).unwrap_or_default()
    }

    /// 解析界面缩放（夹在 0.5..3.0）。
    pub fn zoom(&self) -> f32 {
        self.zoom.clamp(0.5, 3.0)
    }

    /// 窗口位置/大小（不合法时忽略）。
    pub fn window_bounds(&self) -> Option<WindowBounds> {
        self.window.filter(|bounds| bounds.valid())
    }

    /// 侧栏宽度（夹在 200-340）。
    pub fn sidebar_width(&self) -> f32 {
        self.sidebar_width.clamp(200.0, 340.0)
    }
}

/// 界面设置存储。
pub struct SettingsStore {
    path: PathBuf,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsStore {
    /// 新用户目录下的 user-store 路径。
    pub fn new() -> Self {
        Self {
            path: ui_data_root()
                .join("user-store")
                .join("rankpeek-user-store.json"),
        }
    }

    /// 指定 user-store 文件路径（仅测试/隔离环境使用）。
    #[cfg(test)]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 配置文件路径（验收/诊断展示用）。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 读取设置；文件不存在或损坏时返回 `None`（使用默认值）。
    ///
    /// 直接从原始 JSON 取值（不经 rp_store 类型化往返），写回时保留旧文件里的
    /// 未知字段与显式 `null`（例如旧版 tagConfigs[].good=null）。
    pub fn load(&self) -> Option<UiSettings> {
        let value = self.read_ui_value()?;
        serde_json::from_value(value).ok()
    }

    /// 保存设置（原子写：先写临时文件再替换）。
    pub fn save(&self, settings: &UiSettings) -> Result<(), String> {
        let value = serde_json::to_value(settings).map_err(|error| error.to_string())?;
        self.save_section("ui", value)
    }

    /// 原始根 JSON（文件不存在/损坏时返回带旧版骨架的空对象，不落盘）。
    fn read_root(&self) -> serde_json::Value {
        let Ok(bytes) = std::fs::read(&self.path) else {
            return new_root_value();
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|_| new_root_value())
    }

    /// 读取 settings.ui 原始值（缺文件/缺段返回 None）。
    fn read_ui_value(&self) -> Option<serde_json::Value> {
        if !self.path.exists() {
            return None;
        }
        self.read_root().get("settings")?.get("ui").cloned()
    }

    /// 写回根 JSON（原子写：临时文件 + 同目录 rename；Windows 先删旧文件）。
    fn write_root(&self, value: &serde_json::Value) -> Result<(), String> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "invalid settings path".to_owned())?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let json = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|error| error.to_string())?;
        if self.path.exists() {
            std::fs::remove_file(&self.path).map_err(|error| error.to_string())?;
        }
        std::fs::rename(&tmp, &self.path).map_err(|error| error.to_string())
    }
}

/// 新建 user-store 的旧版骨架（schemaVersion/settings/tagConfigs/metadata）。
fn new_root_value() -> serde_json::Value {
    serde_json::json!({
        "schemaVersion": 1,
        "settings": {},
        "tagConfigs": [],
        "metadata": {}
    })
}

/// 新用户数据根（设置/迁移产物所在；`RANKPEEK_UI_DATA_ROOT` 可覆盖）。
pub fn ai_paths() -> rp_business::paths::BusinessPaths {
    rp_business::paths::BusinessPaths::new(ui_data_root())
}
pub fn migrate_ai() -> Result<(), rp_business::ai::AiError> {
    use rp_business::ai::provider::AiProviderStore;
    if crate::storage_bootstrap::is_portable()
        || (std::env::var_os(UI_DATA_ROOT_ENV).is_some()
            && std::env::var_os("RANKPEEK_LOCAL_DATA_ROOT").is_none())
    {
        return Ok(());
    }
    let old = rp_business::paths::BusinessPaths::from_env();
    AiProviderStore::default_in(&ai_paths().user_aux_dir())
        .migrate_from(&AiProviderStore::default_in(&old.user_aux_dir()))
}
pub fn ui_data_root() -> PathBuf {
    std::env::var_os(UI_DATA_ROOT_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| local_app_data().join("RankPeek-Rust"))
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

// ===========================================================================
// 旧版其它设置段（settings.match / settings.privacy）与设置页公用能力
// ===========================================================================
//
// 旧版 user-store 顶层是 settings.<section>.<key>：
// - settings.match.defaultQueueMode（旧版「默认战绩模式」，0 = 全部）；
// - settings.hextech.contributionEnabled（海斗贡献开关，本轮不接）；
// - 隐私模式旧版存在渲染进程 localStorage（rankpeek.privacyMode），新版等价持久化到
//   settings.privacy.mode（见 crate::privacy）。
// app.rs 的 persist_settings 只重写 settings.ui，不会覆盖这两个段。

/// 旧版支持的默认战绩模式（QUEUE_ID：420 单双排 / 440 灵活 / 430 匹配 / 450 极地 / 2400 海斗）。
pub const DEFAULT_QUEUE_MODES: &[(u32, &str)] = &[
    (0, "全部"),
    (420, "单双排"),
    (440, "灵活组排"),
    (430, "匹配"),
    (450, "极地大乱斗"),
    (2400, "海斗"),
];

/// 旧版合法模式集合（其它值按 0 处理，与旧版 normalizeMatchQueueMode 一致）。
pub fn normalize_queue_mode(value: i64) -> u32 {
    let value = u32::try_from(value).unwrap_or(0);
    if DEFAULT_QUEUE_MODES.iter().any(|(mode, _)| *mode == value) {
        value
    } else {
        0
    }
}

/// 模式标签（找不到回退「全部」）。
pub fn queue_mode_label(mode: u32) -> &'static str {
    DEFAULT_QUEUE_MODES
        .iter()
        .find(|(value, _)| *value == mode)
        .map(|(_, label)| *label)
        .unwrap_or("全部")
}

/// 一次设置读取的完整快照（ui + 旧版其它设置段）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppSettings {
    pub ui: UiSettings,
    /// settings.match.defaultQueueMode（0 = 全部）。
    pub default_queue_mode: u32,
    /// settings.privacy.mode（掩码昵称）；旧版默认关。
    pub privacy: crate::privacy::PrivacySettings,
}

/// 缓存清理模式（旧版普通清理 / 深度清理）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheClearMode {
    Normal,
    Deep,
}

impl CacheClearMode {
    /// 旧版按钮文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "普通清理",
            Self::Deep => "深度清理",
        }
    }
}

/// 缓存清理结果（页面按它显示，不伪造结果）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheClearReport {
    /// 是否普通清理。
    pub normal: bool,
    /// 删除的文件数。
    pub files: usize,
    /// 删除的字节数。
    pub bytes: u64,
    /// 失败项（存在时页面提示「部分缓存清理失败」）。
    pub errors: Vec<String>,
}

impl CacheClearReport {
    /// 是否全部成功。
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// 页面弹窗文案（对应旧版 buildCacheClearAlertMessage 的三种结果）。
    pub fn summary(&self) -> String {
        let what = if self.normal {
            "普通清理"
        } else {
            "深度清理"
        };
        if !self.ok() {
            format!(
                "{what}部分失败：已删除 {} 个文件（{:.1} MB），{} 项失败",
                self.files,
                self.bytes as f64 / (1024.0 * 1024.0),
                self.errors.len()
            )
        } else if self.files == 0 {
            format!("{what}完成：没有可清理的缓存")
        } else {
            format!(
                "{what}完成：删除 {} 个文件（{:.1} MB）",
                self.files,
                self.bytes as f64 / (1024.0 * 1024.0)
            )
        }
    }
}

/// 新版子树里属于「可清理缓存」的路径（相对 ui_data_root）。
///
/// 普通清理：旧版=前端临时缓存 + 服务端查询缓存；新版对应 home-state.json + data/cache。
/// 深度清理：旧版额外清浏览器缓存与过期存储；新版额外清已下载的远端素材 data/assets。
/// 不清理：user-store（设置/标签）、reports（报告）、旧库原件、logs。
fn cache_targets(root: &Path, mode: CacheClearMode) -> Vec<PathBuf> {
    let mut targets = vec![
        root.join("home-state.json"),
        root.join("data").join("cache"),
    ];
    if mode == CacheClearMode::Deep {
        targets.push(root.join("data").join("assets"));
        targets.push(root.join("asset-cache"));
        targets.push(root.join("updates"));
        // Remove regenerable copies only if the separate original still exists.
        let copy = root.join("legacy-cache").join("rankpeek.db");
        if root == ui_data_root() && !crate::storage_bootstrap::is_portable() && copy.is_file() {
            let original = crate::legacy_matches::resolve_legacy_db();
            if original.is_file()
                && original
                    .canonicalize()
                    .is_ok_and(|p| copy.canonicalize().is_ok_and(|c| c != p))
                && original.file_name() == copy.file_name()
                && crate::legacy_matches::resolve_staging_dir() == root.join("legacy-cache")
            {
                for suffix in ["", "-shm", "-wal", "-journal"] {
                    targets.push(
                        root.join("legacy-cache")
                            .join(format!("rankpeek.db{suffix}")),
                    );
                }
            }
        }
    }
    targets
}

fn is_link(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    m.is_symlink()
}
fn safe_cache_path(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        && path
            .ancestors()
            .take_while(|p| *p != root)
            .all(|p| p.symlink_metadata().is_ok_and(|m| !is_link(&m)))
}
fn count_tree(path: &Path, report: &mut CacheClearReport) {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if is_link(&metadata) => {}
        Ok(metadata) if metadata.is_dir() => match std::fs::read_dir(path) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    count_tree(&entry.path(), report);
                }
            }
            Err(error) => report.errors.push(format!("{}: {error}", path.display())),
        },
        Ok(metadata) => {
            report.files += 1;
            report.bytes = report.bytes.saturating_add(metadata.len());
        }
        Err(error) => report.errors.push(format!("{}: {error}", path.display())),
    }
}

fn remove_target(path: &Path, report: &mut CacheClearReport) {
    if !path.exists() {
        return;
    }
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            report.files += 1;
            report.bytes = report.bytes.saturating_add(metadata.len());
            if let Err(error) = std::fs::remove_file(path) {
                report.errors.push(format!("{}: {error}", path.display()));
            }
        }
        Ok(_) => {
            count_tree(path, report);
            if let Err(error) = std::fs::remove_dir_all(path) {
                report.errors.push(format!("{}: {error}", path.display()));
            }
        }
        Err(error) => report.errors.push(format!("{}: {error}", path.display())),
    }
}

/// 清理缓存（root = ui_data_root；测试与隔离验收可传临时目录）。
pub fn clear_cache(root: &Path, mode: CacheClearMode) -> CacheClearReport {
    let mut report = CacheClearReport {
        normal: mode == CacheClearMode::Normal,
        ..Default::default()
    };
    for target in cache_targets(root, mode) {
        if target.exists() && safe_cache_path(root, &target) {
            remove_target(&target, &mut report);
        }
    }
    if mode == CacheClearMode::Deep {
        let db = root.join("match-history.sqlite3");
        if db.is_file() && safe_cache_path(root, &db) {
            let bytes = || db.metadata().map(|m| m.len()).unwrap_or(0);
            let before = bytes();
            match rp_store::match_cache::clear_cached_games(&db) {
                Ok(()) => {
                    report.bytes = report.bytes.saturating_add(before.saturating_sub(bytes()))
                }
                Err(e) => report.errors.push(format!("战绩缓存清理失败 {e}")),
            }
        }
    }
    report
}

/// 语言自动检测：与旧版 i18n 默认逻辑一致。
///
/// 旧版：localStorage 没有 rankpeek.locale 时用 navigator.language，zh 开头 → zh-CN，否则 en-US。
/// 新版：优先环境变量 RANKPEEK_LANG（验收/测试），否则 Windows 用户默认 UI 语言，
/// 非 Windows 用 LANG/LC_ALL。
pub fn detect_system_lang() -> Lang {
    if let Ok(value) = std::env::var("RANKPEEK_LANG") {
        if let Some(lang) = lang_from_tag(&value) {
            return lang;
        }
    }
    #[cfg(windows)]
    {
        // SAFETY: GetUserDefaultUILanguage 是 kernel32 的只读查询，参数为空、无别名/内存副作用。
        let lang_id = unsafe { windows_get_user_default_ui_language() };
        // 0x04 = 中文（LANG_CHINESE）。旧版只区分中文/英文。
        if lang_id & 0x03ff == 0x04 {
            Lang::Zh
        } else {
            Lang::En
        }
    }
    #[cfg(not(windows))]
    {
        for name in ["LANG", "LC_ALL", "LC_MESSAGES"] {
            if let Ok(value) = std::env::var(name) {
                if let Some(lang) = lang_from_tag(&value) {
                    return lang;
                }
            }
        }
        Lang::Zh
    }
}

/// 旧版 navigator.language 判定：zh 开头 → 中文，否则英文（未知返回 None）。
pub fn lang_from_tag(tag: &str) -> Option<Lang> {
    let normalized = tag.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    if normalized.starts_with("zh") {
        Some(Lang::Zh)
    } else {
        Some(Lang::En)
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    #[link_name = "GetUserDefaultUILanguage"]
    fn windows_get_user_default_ui_language() -> u16;
}

impl SettingsStore {
    /// 读取完整设置快照（ui + 旧版其它段；缺省用默认值）。
    pub fn load_app(&self) -> AppSettings {
        let mut settings = AppSettings {
            ui: self.load().unwrap_or_default(),
            ..AppSettings::default()
        };
        let root = self.read_root();
        let Some(store) = root.get("settings").and_then(|value| value.as_object()) else {
            return settings;
        };
        if let Some(match_section) = store.get("match").and_then(|value| value.as_object()) {
            if let Some(value) = match_section
                .get("defaultQueueMode")
                .and_then(|value| value.as_i64())
            {
                settings.default_queue_mode = normalize_queue_mode(value);
            }
        }
        if let Some(privacy) = store.get("privacy") {
            if let Ok(parsed) = serde_json::from_value(privacy.clone()) {
                settings.privacy = parsed;
            }
        }
        settings
    }

    /// 首启读取：文件不存在时返回带「系统语言自动检测」的默认设置（旧版行为），
    /// 已存在则返回保存的设置（语言不再自动覆盖）。
    pub fn load_or_detected(&self) -> Option<UiSettings> {
        if self.path.exists() {
            return self.load();
        }
        Some(UiSettings {
            lang: detect_system_lang().code().to_owned(),
            ..UiSettings::default()
        })
    }

    /// 读取某个顶层设置段（不存在返回 None）。
    fn load_section(&self, name: &str) -> Option<serde_json::Value> {
        self.read_root().get("settings")?.get(name).cloned()
    }

    /// 原子写入一个顶层设置段（保留文件里其它所有字段/显式 null）。
    fn save_section(&self, name: &str, value: serde_json::Value) -> Result<(), String> {
        let mut root = self.read_root();
        if !root.is_object() {
            root = new_root_value();
        }
        let root_object = root.as_object_mut().expect("root object");
        root_object
            .entry("settings")
            .or_insert_with(|| serde_json::json!({}));
        let settings = root_object
            .get_mut("settings")
            .and_then(|settings| settings.as_object_mut())
            .expect("settings object");
        match value {
            serde_json::Value::Null => {
                settings.remove(name);
            }
            value => {
                settings.insert(name.to_owned(), value);
            }
        }
        let now = now_unix_ms() as i64;
        let metadata = root_object
            .entry("metadata")
            .or_insert_with(|| serde_json::json!({}));
        if let Some(metadata) = metadata.as_object_mut() {
            metadata
                .entry("createdAt")
                .or_insert_with(|| serde_json::json!(now));
            metadata.insert("updatedAt".to_owned(), serde_json::json!(now));
        }
        self.write_root(&root)
    }

    /// 保存默认战绩模式（旧版键 settings.match.defaultQueueMode，值是数字）。
    pub fn save_default_queue_mode(&self, mode: u32) -> Result<(), String> {
        let mode = normalize_queue_mode(mode as i64);
        self.save_section("match", serde_json::json!({ "defaultQueueMode": mode }))
    }

    /// 保存隐私模式（settings.privacy.mode）。
    pub fn save_privacy(&self, privacy: crate::privacy::PrivacySettings) -> Result<(), String> {
        let value = serde_json::to_value(privacy).map_err(|error| error.to_string())?;
        self.save_section("privacy", value)
    }

    /// 读取首页自动分析开关（旧版 localStorage rankpeek.home.aiCoachAutoAnalysis.<accountKey>
    /// 的等价持久化：settings.home.autoAnalysis.<accountKey>，缺省 false）。
    pub fn load_home_auto_analysis(&self, account_key: &str) -> bool {
        self.load_section("home")
            .and_then(|home| {
                home.get("autoAnalysis")
                    .and_then(|map| map.get(account_key))
                    .and_then(|value| value.as_bool())
            })
            .unwrap_or(false)
    }

    /// 保存首页自动分析开关（保留 settings.home 内其它字段）。
    pub fn save_home_auto_analysis(&self, account_key: &str, enabled: bool) -> Result<(), String> {
        let mut home = self
            .load_section("home")
            .unwrap_or_else(|| serde_json::json!({}));
        if !home.is_object() {
            home = serde_json::json!({});
        }
        let map = home
            .as_object_mut()
            .expect("home object")
            .entry("autoAnalysis")
            .or_insert_with(|| serde_json::json!({}));
        if !map.is_object() {
            *map = serde_json::json!({});
        }
        map.as_object_mut()
            .expect("autoAnalysis object")
            .insert(account_key.to_owned(), serde_json::json!(enabled));
        self.save_section("home", home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "rankpeek-ui-test-{tag}-{}-{}.json",
            std::process::id(),
            now_unix_ms()
        ));
        path
    }

    #[test]
    fn home_auto_analysis_per_account_roundtrip() {
        let path = temp_path("home-auto");
        let store = SettingsStore::at(&path);
        assert!(!store.load_home_auto_analysis("acc-a"));
        store
            .save_home_auto_analysis("acc-a", true)
            .expect("save a");
        assert!(store.load_home_auto_analysis("acc-a"));
        assert!(!store.load_home_auto_analysis("acc-b"));
        store
            .save_home_auto_analysis("acc-b", true)
            .expect("save b");
        store
            .save_home_auto_analysis("acc-a", false)
            .expect("save a off");
        assert!(!store.load_home_auto_analysis("acc-a"));
        assert!(store.load_home_auto_analysis("acc-b"));
    }

    #[test]
    fn roundtrip_keeps_unknown_fields() {
        let path = temp_path("roundtrip");
        let mut store = UserStore::default();
        store.settings.insert(
            "match".to_owned(),
            serde_json::json!({"defaultQueueMode": 420}),
        );
        store
            .metadata
            .insert("custom".to_owned(), serde_json::json!("keep"));
        std::fs::create_dir_all(path.parent().expect("temp dir")).expect("create dir");
        std::fs::write(&path, store.to_pretty_json_string().expect("serialize"))
            .expect("write fixture");

        let settings_store = SettingsStore::at(&path);
        let settings = UiSettings::from_app(
            Lang::En,
            ThemeChoice::Light,
            SourceKind::Mock,
            10,
            DemoScenario::Reconnecting,
            true,
            1.5,
        );
        settings_store.save(&settings).expect("save");
        let loaded = settings_store.load().expect("load");
        assert_eq!(loaded, settings);
        assert_eq!(loaded.lang(), Lang::En);
        assert_eq!(loaded.theme(), ThemeChoice::Light);
        assert_eq!(loaded.source(), SourceKind::Mock);
        assert_eq!(loaded.heartbeat_secs(), 10);
        assert_eq!(loaded.demo(), DemoScenario::Reconnecting);
        assert!(loaded.demo_auto);
        assert!((loaded.zoom() - 1.5).abs() < f32::EPSILON);

        let raw = std::fs::read_to_string(&path).expect("read back");
        assert!(raw.contains("defaultQueueMode"), "其它 settings 字段应保留");
        assert!(raw.contains("keep"), "未知 metadata 字段应保留");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_returns_none() {
        let path = temp_path("missing");
        assert!(SettingsStore::at(&path).load().is_none());
    }

    #[test]
    fn legacy_heartbeat_bool_is_migrated() {
        let legacy = UiSettings::from_json_value(serde_json::json!({
            "lang": "zh",
            "theme": "dark",
            "source": "lcu",
            "heartbeat": false
        }))
        .expect("legacy settings");
        assert_eq!(legacy.heartbeat_secs(), 0);
        assert_eq!(legacy.demo(), DemoScenario::ClientClosed);
        assert!(!legacy.demo_auto);
        assert!((legacy.zoom() - 1.0).abs() < f32::EPSILON);
        let enabled = UiSettings::from_json_value(serde_json::json!({
            "lang": "zh",
            "theme": "dark",
            "source": "lcu",
            "heartbeat": true
        }))
        .expect("legacy settings");
        assert_eq!(enabled.heartbeat_secs(), 5);
    }

    #[test]
    fn new_fields_roundtrip_through_json() {
        let settings = UiSettings::from_app(
            Lang::Zh,
            ThemeChoice::Dark,
            SourceKind::Lcu,
            30,
            DemoScenario::Connected,
            false,
            2.0,
        );
        let json = serde_json::to_string(&settings).expect("serialize");
        let parsed: UiSettings = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed.heartbeat_secs(), 30);
        assert_eq!(parsed.demo(), DemoScenario::Connected);
        assert!((parsed.zoom() - 2.0).abs() < f32::EPSILON);
    }

    #[test]
    fn window_bounds_roundtrip_and_validation() {
        let mut settings = UiSettings::from_app(
            Lang::Zh,
            ThemeChoice::Dark,
            SourceKind::Lcu,
            5,
            DemoScenario::ClientClosed,
            false,
            1.0,
        );
        let bounds = WindowBounds {
            x: 120.0,
            y: 80.0,
            width: 1280.0,
            height: 800.0,
        };
        settings.window = Some(bounds);
        let json = serde_json::to_string(&settings).expect("serialize");
        let parsed: UiSettings = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed.window_bounds(), Some(bounds));
        assert_eq!(
            parsed.window_bounds().expect("bounds").size(),
            [1280.0, 800.0]
        );

        let invalid = WindowBounds {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        let mut broken = parsed.clone();
        broken.window = Some(invalid);
        assert_eq!(broken.window_bounds(), None);
        // 旧设置文件没有 window 字段 → None。
        let legacy = UiSettings::from_json_value(serde_json::json!({
            "lang": "zh",
            "theme": "dark",
            "source": "lcu",
            "heartbeat": true
        }))
        .expect("legacy");
        assert_eq!(legacy.window_bounds(), None);
    }

    #[test]
    fn unknown_values_fall_back_to_defaults() {
        let settings = UiSettings {
            lang: "klingon".to_owned(),
            theme: "neon".to_owned(),
            source: "quantum".to_owned(),
            heartbeat: true,
            ..UiSettings::default()
        };
        assert_eq!(settings.lang(), Lang::Zh);
        assert_eq!(settings.theme(), ThemeChoice::Dark);
        assert_eq!(settings.source(), SourceKind::Lcu);
        assert_eq!(settings.heartbeat_secs(), 5);
        assert_eq!(settings.demo(), DemoScenario::ClientClosed);
    }

    /// 旧版 RP 1.6.1 真实 user-store 结构（settings.match/settings.hextech/未知字段/
    /// tagConfigs）读取与写回：只动对应段，其余原样保留（旧配置兼容验收）。
    #[test]
    fn app_settings_read_old_user_store_and_preserve_other_sections() {
        let path = temp_path("legacy-app-settings");
        std::fs::create_dir_all(path.parent().expect("temp dir")).expect("create dir");
        let legacy = serde_json::json!({
            "schemaVersion": 1,
            "settings": {
                "match": {"defaultQueueMode": 420},
                "hextech": {"contributionEnabled": false},
                "ui": {"lang": "zh", "theme": "light", "source": "lcu", "heartbeat": true}
            },
            "tagConfigs": [{"id": "default_streak_win", "name": "{N}连胜", "enabled": true}],
            "metadata": {"createdAt": 1781767534301_i64, "updatedAt": 1794294814993_i64}
        });
        std::fs::write(&path, serde_json::to_string_pretty(&legacy).expect("json"))
            .expect("write fixture");

        let store = SettingsStore::at(&path);
        let loaded = store.load_app();
        assert_eq!(loaded.default_queue_mode, 420, "旧版默认模式应读出");
        assert_eq!(loaded.ui.theme(), ThemeChoice::Light, "旧版 ui 设置应读出");
        assert!(!loaded.privacy.mode, "旧版没有隐私段，默认关");

        // 保存默认模式：settings.match 更新，hextech/tagConfigs/metadata.createdAt 保留。
        store.save_default_queue_mode(440).expect("save queue mode");
        // 保存隐私模式：新增 settings.privacy，其它段继续保留。
        store
            .save_privacy(crate::privacy::PrivacySettings { mode: true })
            .expect("save privacy");
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read back")).expect("parse");
        assert_eq!(raw["settings"]["match"]["defaultQueueMode"], 440);
        assert_eq!(raw["settings"]["hextech"]["contributionEnabled"], false);
        assert_eq!(raw["settings"]["privacy"]["mode"], true);
        assert_eq!(raw["tagConfigs"][0]["id"], "default_streak_win");
        assert_eq!(raw["metadata"]["createdAt"], 1781767534301_i64);
        assert!(raw["metadata"]["updatedAt"].as_i64().unwrap_or(0) > 0);

        // 重新读取等价重启：新 store 实例看到刚写入的值。
        let reopened = SettingsStore::at(&path).load_app();
        assert_eq!(reopened.default_queue_mode, 440);
        assert!(reopened.privacy.mode);
        assert_eq!(reopened.ui.theme(), ThemeChoice::Light);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn app_settings_defaults_when_sections_missing() {
        let path = temp_path("empty-app-settings");
        let loaded = SettingsStore::at(&path).load_app();
        assert_eq!(loaded.default_queue_mode, 0);
        assert!(!loaded.privacy.mode);
        // 缺文件时不会凭空创建。
        assert!(!path.exists());
    }

    #[test]
    fn queue_mode_normalization_matches_old() {
        assert_eq!(normalize_queue_mode(420), 420);
        assert_eq!(normalize_queue_mode(0), 0);
        for invalid in [1, 999, 4300, -1, i64::MAX] {
            assert_eq!(
                normalize_queue_mode(invalid),
                0,
                "非法值 {invalid} 回退全部"
            );
        }
        assert_eq!(queue_mode_label(0), "全部");
        assert_eq!(queue_mode_label(440), "灵活组排");
        assert_eq!(queue_mode_label(2400), "海斗");
        assert_eq!(queue_mode_label(777), "全部");
    }

    /// 隔离目录里普通/深度的真实清理范围：缓存删、账号/设置/报告/旧库只读副本保留。
    #[test]
    fn cache_clear_isolated_normal_and_deep() {
        let root = std::env::temp_dir().join(format!(
            "rankpeek-cache-test-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        let write = |relative: &str, bytes: &[u8]| {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            std::fs::write(&path, bytes).expect("write");
        };
        write("home-state.json", b"{}");
        write("data/cache/query.bin", &[0u8; 100]);
        write("data/assets/hero.png", &[0u8; 50]);
        write("user-store/rankpeek-user-store.json", b"{}");
        write("reports/report.json", b"{}");
        write("legacy-cache/rankpeek.db", b"db");
        write("updates/test.exe", b"exe");
        write("asset-cache/champion.png", b"png");

        let normal = clear_cache(&root, CacheClearMode::Normal);
        assert!(normal.ok(), "普通清理应无错误: {:?}", normal.errors);
        assert_eq!(normal.files, 2, "home-state + cache/query");
        assert_eq!(normal.bytes, 102);
        assert!(!root.join("home-state.json").exists());
        assert!(!root.join("data/cache").exists());
        assert!(
            root.join("data/assets/hero.png").exists(),
            "普通清理不动素材"
        );
        assert!(root.join("user-store/rankpeek-user-store.json").exists());
        assert!(root.join("reports/report.json").exists());
        assert!(root.join("legacy-cache/rankpeek.db").exists());

        let deep = clear_cache(&root, CacheClearMode::Deep);
        assert!(deep.ok(), "深度清理应无错误: {:?}", deep.errors);
        assert_eq!(deep.files, 3);
        assert!(!root.join("updates").exists() && !root.join("asset-cache").exists());
        assert!(!root.join("data/assets").exists(), "深度清理应删素材缓存");
        assert!(root.join("user-store/rankpeek-user-store.json").exists());
        assert!(root.join("legacy-cache/rankpeek.db").exists());
        assert!(
            deep.summary().contains("深度清理完成"),
            "{}",
            deep.summary()
        );

        // 再清一次：空结果如实说明，不报错。
        let again = clear_cache(&root, CacheClearMode::Deep);
        assert!(again.ok());
        assert_eq!(again.files, 0);
        assert!(again.summary().contains("没有可清理的缓存"));
        std::fs::remove_dir_all(&root).ok();
    }

    /// 语言自动检测：旧版 navigator.language 口径 + 首启检测/已保存不覆盖。
    #[test]
    fn language_detection_matches_old_behavior() {
        assert_eq!(lang_from_tag("zh-CN"), Some(Lang::Zh));
        assert_eq!(lang_from_tag("zh-TW"), Some(Lang::Zh));
        assert_eq!(lang_from_tag("en-US"), Some(Lang::En));
        assert_eq!(lang_from_tag("ja-JP"), Some(Lang::En));
        assert_eq!(lang_from_tag(""), None);

        // 首次启动（文件不存在）：返回系统检测语言，且不落盘。
        let path = temp_path("lang-detect");
        let detected = SettingsStore::at(&path)
            .load_or_detected()
            .expect("detected settings");
        assert!(matches!(detected.lang(), Lang::Zh | Lang::En));
        assert!(!path.exists());

        // 已有设置文件：保留保存的语言，不再自动覆盖。
        let store = SettingsStore::at(&path);
        let saved = UiSettings {
            lang: "en".to_owned(),
            ..UiSettings::default()
        };
        store.save(&saved).expect("save");
        assert_eq!(store.load_or_detected().expect("saved").lang(), Lang::En);
        let _ = std::fs::remove_file(&path);
    }

    /// 若本机存在旧版 1.6.1 真实 user-store（只读），验证能读取且写回只改对应段；
    /// 不存在时跳过（CI/新机器）。路径可用 RANKPEEK_LEGACY_USER_STORE 覆盖。
    #[test]
    fn real_legacy_user_store_is_read_compatible() {
        let path = std::env::var("RANKPEEK_LEGACY_USER_STORE")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(
                    r"C:\Users\ExampleUser\AppData\Roaming\RankPeek\user-store\rankpeek-user-store.json",
                )
            });
        if !path.exists() {
            eprintln!("[skip] 本机无旧版 user-store: {}", path.display());
            return;
        }
        let bytes = std::fs::read(&path).expect("read legacy");
        let original: serde_json::Value = serde_json::from_slice(&bytes).expect("legacy json");
        let dir = std::env::temp_dir().join(format!(
            "rp-app-legacy-real-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let copy = dir.join("rankpeek-user-store.json");
        std::fs::write(&copy, &bytes).expect("copy");
        let store = SettingsStore::at(&copy);
        let loaded = store.load_app();
        // 旧版真实文件里 settings.match.defaultQueueMode 必须合法读出（旧版默认 0）。
        assert!(DEFAULT_QUEUE_MODES
            .iter()
            .any(|(mode, _)| *mode == loaded.default_queue_mode));
        // 写回后旧文件其它字段（tagConfigs 显式 null / settings.hextech / metadata.createdAt）原样保留。
        store.save_default_queue_mode(420).expect("save");
        let updated: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&copy).expect("read back")).expect("parse");
        assert_eq!(updated["settings"]["match"]["defaultQueueMode"], 420);
        assert_eq!(
            updated["settings"]["hextech"],
            original["settings"]["hextech"]
        );
        assert_eq!(updated["tagConfigs"], original["tagConfigs"]);
        assert_eq!(
            updated["metadata"]["createdAt"],
            original["metadata"]["createdAt"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
