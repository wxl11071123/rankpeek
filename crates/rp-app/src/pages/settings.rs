//! 设置页（旧版 RP 1.6.1 一比一；工位8）。
//!
//! 旧入口（旧版 SettingsView.vue）与本页实现状态：
//! 1. 检查更新及下载校验。
//! 2. 常用设置：
//!    - 默认战绩模式（下拉 + 保存）→ 写旧版键 settings.match.defaultQueueMode；
//!    - 清理缓存（普通/深度）→ 清新版缓存目录并回报删除文件数/字节数；
//!    - 外观主题（深色/浅色）→ 旧版行为不变。
//! 3. 本地 AI 服务商：已接工位3 rp-business::ai::provider（Provider 配置/多 Key/
//!    测试连接/刷新模型），配置落 <ui_root>/user-store/rp-business/ai/provider.json；
//!    Key 只显示掩码，明文不进 UI/日志。
//! 4. 关于 RankPeek：版本/应用内反馈入口（仅在明确提交时发送）。
//! 5. 支持 RankPeek：支付宝/微信赞赏码点击放大（旧版弹窗）。
//! 6. 旧版设置页没有「隐私模式」「语言切换」入口：按一比一不新增。
//!    - 隐私模式：旧版是 localStorage rankpeek.privacyMode + 各名字展示页脱敏，
//!      新版见 crate::privacy（掩码 API + settings.privacy.mode 持久化），页面接线由
//!      工位2/4 使用方负责；
//!    - 语言：旧版仅在首次启动按系统语言自动检测（zh*→zh-CN 否则 en-US），
//!      新版见 settings_store::detect_system_lang / load_or_detected，无切换入口。
//! 7. 旧版 i18n 里还有「数据管理/快捷键/相关链接」文案键，但 1.6.1 的模板未渲染这些
//!    区块，按一比一不出现。

use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, TextEdit, Ui, Vec2,
};

use rp_business::ai::provider::{
    default_provider_profiles, list_models, test_provider, AiProviderKey, AiProviderProfile,
    AiProviderSettings, AiProviderStore, ListAiProviderModelsRequest, SaveAiProviderKeyRequest,
    SaveAiProviderSettingsRequest, TestAiProviderRequest,
};
use rp_business::ai::AiError;
use rp_business::http::UreqTransport;
use rp_business::update::UpdateChecker;

use crate::assets::UiAssets;
use crate::settings_store::{self, CacheClearMode, SettingsStore, DEFAULT_QUEUE_MODES};
use crate::theme::{self, Palette, ThemeChoice};

use super::Action;

/// 产品版本（与旧版 1.6.1 对齐；更新清单也按它比较）。
pub const PRODUCT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Provider 配置在 user-store 里的子目录（工位3 约定的存放位置）。
pub const PROVIDER_AUX_SUBDIR: &str = "user-store/rp-business";

/// 一条带成功/失败状态的消息。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    ok: bool,
    text: String,
}

impl Status {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            ok: true,
            text: text.into(),
        }
    }

    fn err(text: impl Into<String>) -> Self {
        Self {
            ok: false,
            text: text.into(),
        }
    }
}

/// AI 表单（与旧版 aiProviderForm 字段一一对应）。
#[derive(Debug, Clone, PartialEq)]
struct AiForm {
    enabled: bool,
    provider_id: String,
    base_url: String,
    model: String,
    api_key_id: Option<String>,
    /// 本次新输入的明文 Key（保存后清空，不回显）。
    api_key_input: String,
    web_search: bool,
    deep_thinking: bool,
}

impl AiForm {
    fn from_settings(settings: &AiProviderSettings) -> Self {
        Self {
            enabled: settings.enabled,
            provider_id: settings.provider_id.clone(),
            base_url: settings.base_url.clone(),
            model: settings.model.clone(),
            api_key_id: settings.api_key_id.clone(),
            api_key_input: String::new(),
            web_search: settings.web_search_enabled,
            deep_thinking: settings.deep_thinking_enabled,
        }
    }

    fn to_save_request(&self) -> SaveAiProviderSettingsRequest {
        let has_new_key = !self.api_key_input.trim().is_empty();
        SaveAiProviderSettingsRequest {
            enabled: self.enabled,
            provider_id: self.provider_id.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: has_new_key.then(|| self.api_key_input.trim().to_owned()),
            api_key_id: self.api_key_id.clone(),
            save_api_key: has_new_key,
            web_search_enabled: self.web_search,
            deep_thinking_enabled: self.deep_thinking,
            // 用户指令：设置页已删除成本配置块，不写 pricing。
            pricing: None,
        }
    }

    fn to_test_request(&self) -> TestAiProviderRequest {
        let has_new_key = !self.api_key_input.trim().is_empty();
        TestAiProviderRequest {
            provider_id: self.provider_id.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: has_new_key.then(|| self.api_key_input.trim().to_owned()),
            api_key_id: self.api_key_id.clone(),
        }
    }

    fn to_models_request(&self) -> ListAiProviderModelsRequest {
        let has_new_key = !self.api_key_input.trim().is_empty();
        ListAiProviderModelsRequest {
            provider_id: self.provider_id.clone(),
            base_url: self.base_url.clone(),
            api_key: has_new_key.then(|| self.api_key_input.trim().to_owned()),
            api_key_id: self.api_key_id.clone(),
        }
    }
}

/// 服务商错误 → 用户文案（旧前端把 AI_PROVIDER_NOT_CONFIGURED 映射成中文）。
fn ai_error_text(error: &AiError) -> String {
    match error {
        AiError::NotConfigured => "请先在设置里配置 AI 服务商和 API Key。".to_owned(),
        other => other.to_string(),
    }
}

/// AI 后台任务忙状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AiBusy {
    Testing,
    Models,
}

/// AI 后台任务结果。
enum AiEvent {
    Tested(rp_business::ai::AiProviderTestResponse),
    Models(Result<Vec<String>, String>),
}

/// 缓存清理结果事件。
struct CacheEvent {
    report: settings_store::CacheClearReport,
    mode: CacheClearMode,
}

/// 赞赏码弹窗。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SponsorId {
    Alipay,
    Wechat,
}

impl SponsorId {
    fn label(self) -> &'static str {
        match self {
            Self::Alipay => "支付宝",
            Self::Wechat => "微信",
        }
    }

    fn hint(self) -> &'static str {
        "扫码支持 RankPeek 的持续维护。"
    }
}

/// 设置页跨帧状态。
pub struct SettingsUiState {
    loaded: bool,
    store: SettingsStore,
    provider_store: AiProviderStore,
    default_queue_mode: u32,
    queue_status: Option<String>,
    cache_busy: Option<CacheClearMode>,
    ai: AiForm,
    saved: AiProviderSettings,
    profiles: Vec<AiProviderProfile>,
    keys: Vec<AiProviderKey>,
    models: Vec<String>,
    ai_status: Option<Status>,
    ai_busy: Option<AiBusy>,
    add_key_open: bool,
    key_name: String,
    key_value: String,
    key_status: Option<String>,
    feedback_open: bool,
    feedback_message: String,
    feedback_contact: String,
    feedback_status: Option<String>,
    feedback_rx: Option<Receiver<Result<(), String>>>,
    available: Option<rp_business::update::UpdateInfo>,
    download_rx: Option<Receiver<Result<std::path::PathBuf, String>>>,
    downloaded: Option<std::path::PathBuf>,
    pack_rx: Option<Receiver<Result<String, String>>>,
    sponsor: Option<SponsorId>,
    about_brand: Option<AboutBrandTextures>,
    update_checking: bool,
    update_status: Option<String>,
    custom_model_input: bool,
    ai_rx: Option<Receiver<AiEvent>>,
    cache_rx: Option<Receiver<CacheEvent>>,
    update_rx: Option<Receiver<Box<rp_business::update::UpdateCheckOutcome>>>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        // 与首页及报告生成共用新版配置目录，
        // 否则设置页保存的 Provider 首页读不到（NotConfigured/一直 Running）。
        let aux = settings_store::ai_paths().user_aux_dir();
        Self {
            loaded: false,
            store: SettingsStore::new(),
            provider_store: AiProviderStore::default_in(&aux),
            default_queue_mode: 0,
            queue_status: None,
            cache_busy: None,
            ai: AiForm {
                enabled: false,
                provider_id: "deepseek".to_owned(),
                base_url: "https://api.deepseek.com".to_owned(),
                model: "deepseek-v4-flash".to_owned(),
                api_key_id: None,
                api_key_input: String::new(),
                web_search: false,
                deep_thinking: false,
            },
            saved: AiProviderSettings::default_settings(),
            profiles: Vec::new(),
            keys: Vec::new(),
            models: Vec::new(),
            ai_status: None,
            ai_busy: None,
            add_key_open: false,
            key_name: String::new(),
            key_value: String::new(),
            key_status: None,
            feedback_open: false,
            feedback_message: String::new(),
            feedback_contact: String::new(),
            feedback_status: None,
            feedback_rx: None,
            available: None,
            download_rx: None,
            downloaded: None,
            pack_rx: None,
            sponsor: None,
            about_brand: None,
            update_checking: false,
            update_status: None,
            custom_model_input: false,
            ai_rx: None,
            cache_rx: None,
            update_rx: None,
        }
    }
}

impl SettingsUiState {
    /// 验收钩子（无输入取证用）：等价于点设置页「保存」默认战绩模式。
    ///
    /// 由 app 首帧按 RANKPEEK_ACCEPTANCE_ACTION=settings-save-queue:<mode> 调用一次；
    /// 正常产品路径不触发。写入成功/失败都会写用户日志（按 §5 证据要求记录）。
    pub fn acceptance_save_default_queue_mode(&mut self, mode: u32) -> Result<(), String> {
        self.ensure_loaded();
        self.default_queue_mode = settings_store::normalize_queue_mode(mode as i64);
        let result = self.store.save_default_queue_mode(self.default_queue_mode);
        match &result {
            Ok(()) => crate::logs::log(format!(
                "[acceptance] settings save defaultQueueMode={} path={}",
                self.default_queue_mode,
                self.store.path().display()
            )),
            Err(error) => crate::logs::log(format!(
                "[acceptance] settings save defaultQueueMode failed: {error}"
            )),
        }
        result
    }

    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let app = self.store.load_app();
        self.default_queue_mode = app.default_queue_mode;
        self.profiles = default_provider_profiles();
        self.saved = self.provider_store.get_settings();
        self.ai = AiForm::from_settings(&self.saved);
        self.custom_model_input = self.ai.model.trim().is_empty();
        self.reload_keys();
    }

    fn reload_keys(&mut self) {
        self.keys = self
            .provider_store
            .list_keys(&self.ai.provider_id, &self.ai.base_url);
        if let Some(selected) = self.ai.api_key_id.clone() {
            if !self.keys.iter().any(|key| key.id == selected) {
                self.ai.api_key_id = None;
            }
        }
    }

    fn profile(&self) -> Option<&AiProviderProfile> {
        self.profiles
            .iter()
            .find(|profile| profile.id == self.ai.provider_id)
    }

    fn supports_web_search(&self) -> bool {
        self.profile()
            .map(|profile| profile.supports_web_search)
            .unwrap_or(true)
    }

    fn supports_deep_thinking(&self) -> bool {
        self.profile()
            .map(|profile| profile.supports_deep_thinking)
            .unwrap_or(true)
    }

    fn save_default_queue_mode(&mut self) {
        match self.store.save_default_queue_mode(self.default_queue_mode) {
            Ok(()) => {
                let label = settings_store::queue_mode_label(self.default_queue_mode);
                self.queue_status = Some(format!(
                    "已保存：{label}（settings.match.defaultQueueMode）"
                ));
            }
            Err(error) => self.queue_status = Some(format!("保存失败：{error}")),
        }
    }

    fn start_cache_clear(&mut self, mode: CacheClearMode) {
        if self.cache_busy.is_some() {
            return;
        }
        self.cache_busy = Some(mode);
        let (tx, rx) = channel();
        self.cache_rx = Some(rx);
        let root = settings_store::ui_data_root();
        std::thread::spawn(move || {
            let report = settings_store::clear_cache(&root, mode);
            let _ = tx.send(CacheEvent { report, mode });
        });
    }

    fn check_connection(&mut self) {
        match self.provider_store.resolve_runnable() {
            Ok(runnable) => {
                self.ai_status = Some(Status::ok(format!(
                    "本地 AI 配置可用：{} / {}（Key 已保存，只在生成时读取）",
                    runnable.provider_id, runnable.model
                )));
            }
            Err(AiError::NotConfigured) => {
                self.ai_status = Some(Status::err("本地 AI 配置不完整：请先保存服务商与 API Key"));
            }
            Err(error) => {
                self.ai_status = Some(Status::err(format!(
                    "本地 AI 配置不可用：{}",
                    ai_error_text(&error)
                )));
            }
        }
    }

    fn save_ai(&mut self) {
        match self
            .provider_store
            .save_settings(&self.ai.to_save_request())
        {
            Ok(settings) => {
                self.saved = settings;
                self.ai = AiForm::from_settings(&self.saved);
                self.custom_model_input = self.ai.model.trim().is_empty();
                self.reload_keys();
                self.ai_status = Some(Status::ok("AI 配置已保存"));
            }
            Err(error) => {
                self.ai_status = Some(Status::err(format!("保存失败：{}", ai_error_text(&error))));
            }
        }
    }

    fn start_test_connection(&mut self) {
        if self.ai_busy.is_some() {
            return;
        }
        self.ai_busy = Some(AiBusy::Testing);
        let request = self.ai.to_test_request();
        let store = self.provider_store.clone();
        let (tx, rx) = channel();
        self.ai_rx = Some(rx);
        std::thread::spawn(move || {
            let response = test_provider(UreqTransport::new(), &store, &request);
            let _ = tx.send(AiEvent::Tested(response));
        });
    }

    fn start_refresh_models(&mut self) {
        if self.ai_busy.is_some() {
            return;
        }
        self.ai_busy = Some(AiBusy::Models);
        let request = self.ai.to_models_request();
        let store = self.provider_store.clone();
        let (tx, rx) = channel();
        self.ai_rx = Some(rx);
        std::thread::spawn(move || {
            let result = list_models(UreqTransport::new(), &store, &request)
                .map(|response| response.models)
                .map_err(|error| ai_error_text(&error));
            let _ = tx.send(AiEvent::Models(result));
        });
    }

    fn save_new_key(&mut self) {
        let request = SaveAiProviderKeyRequest {
            provider_id: self.ai.provider_id.clone(),
            base_url: self.ai.base_url.clone(),
            name: self.key_name.trim().to_owned(),
            api_key: self.key_value.trim().to_owned(),
        };
        match self.provider_store.save_key(&request) {
            Ok(key) => {
                self.ai.api_key_id = Some(key.id.clone());
                self.add_key_open = false;
                self.key_name.clear();
                self.key_value.clear();
                self.key_status = None;
                self.reload_keys();
                self.save_ai();
                self.ai_status = Some(Status::ok("API Key 已保存"));
            }
            Err(error) => {
                self.key_status = Some(format!("保存失败：{}", ai_error_text(&error)));
            }
        }
    }

    fn delete_selected_key(&mut self) {
        let Some(id) = self.ai.api_key_id.clone() else {
            self.ai_status = Some(Status::err("请先选择一个已保存的 Key"));
            return;
        };
        match self.provider_store.delete_key(&id) {
            Ok(()) => {
                self.ai.api_key_id = None;
                self.reload_keys();
                self.ai_status = Some(Status::ok("API Key 已删除"));
            }
            Err(error) => {
                self.ai_status = Some(Status::err(format!("删除失败：{}", ai_error_text(&error))));
            }
        }
    }

    pub(crate) fn start_update_check(&mut self) {
        if self.update_checking {
            return;
        }
        let config = crate::cloud::update_config();
        if !config.configured() {
            self.update_status =
                Some("未配置更新源（需 RANKPEEK_UPDATE_MANIFEST_URLS），无法检查更新".to_owned());
            return;
        }
        self.update_checking = true;
        self.update_status = None;
        let (tx, rx) = channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            let checker = UpdateChecker::new(UreqTransport::new(), config).with_cache(
                rp_business::cache::FileCache::new(
                    crate::settings_store::ui_data_root().join("updates/v2"),
                ),
            );
            let outcome = checker.check(PRODUCT_VERSION);
            let _ = tx.send(Box::new(outcome));
        });
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if let Some(rx) = self.ai_rx.take() {
            match rx.try_recv() {
                Ok(event) => {
                    self.handle_ai_event(event);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.ai_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.ai_busy = None;
                }
            }
        }
        if let Some(rx) = self.cache_rx.take() {
            match rx.try_recv() {
                Ok(event) => {
                    self.cache_busy = None;
                    let _ = event.mode;
                    actions.push(Action::ShowToast(event.report.summary()));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.cache_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.cache_busy = None;
                }
            }
        }
        use std::sync::mpsc::TryRecvError;
        if let Some(rx) = self.feedback_rx.take() {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.feedback_message.clear();
                    self.feedback_contact.clear();
                    self.feedback_status = Some("反馈已收到，谢谢！".into());
                }
                Ok(Err(e)) => self.feedback_status = Some(e),
                Err(TryRecvError::Empty) => self.feedback_rx = Some(rx),
                Err(_) => self.feedback_status = Some("发送中断，请重试".into()),
            }
        }
        if let Some(rx) = self.pack_rx.take() {
            match rx.try_recv() {
                Ok(Ok(msg) | Err(msg)) => actions.push(Action::ShowToast(msg)),
                Err(TryRecvError::Empty) => self.pack_rx = Some(rx),
                Err(_) => actions.push(Action::ShowToast("海斗更新中断".into())),
            }
        }
        if let Some(rx) = self.download_rx.take() {
            match rx.try_recv() {
                Ok(Ok(path)) => {
                    self.downloaded = Some(path);
                    self.update_status = Some("已校验，点击后退出 RP 并打开安装向导".into());
                }
                Ok(Err(e)) => self.update_status = Some(e),
                Err(TryRecvError::Empty) => self.download_rx = Some(rx),
                Err(_) => self.update_status = Some("下载中断，请重试".into()),
            }
        }
        if let Some(rx) = self.update_rx.take() {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.update_checking = false;
                    self.update_status = Some(update_result_text(&outcome));
                    if let Some(update) = &outcome.update {
                        if !outcome.stale
                            && (crate::cloud::can_download(update)
                                || crate::storage_bootstrap::is_portable())
                        {
                            actions.push(Action::ShowToast(format!(
                                "发现 RankPeek v{}，可在设置中查看",
                                update.version
                            )));
                        }
                    }
                    self.available = outcome
                        .update
                        .filter(|info| !outcome.stale && crate::cloud::can_download(info));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.update_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.update_checking = false;
                    self.update_status = Some("检查失败：更新检查线程异常退出".to_owned());
                }
            }
        }
        if self.ai_busy.is_some()
            || self.cache_busy.is_some()
            || self.update_checking
            || self.feedback_rx.is_some()
            || self.pack_rx.is_some()
            || self.download_rx.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    fn handle_ai_event(&mut self, event: AiEvent) {
        self.ai_busy = None;
        match event {
            AiEvent::Tested(response) => {
                if response.configured {
                    self.ai_status = Some(Status::ok(response.message));
                } else if response.message.contains("configure") {
                    self.ai_status = Some(Status::err(ai_error_text(&AiError::NotConfigured)));
                } else {
                    self.ai_status = Some(Status::err(response.message));
                }
            }
            AiEvent::Models(Ok(models)) => {
                if models.is_empty() {
                    self.ai_status = Some(Status::err("模型列表为空，可手动填写模型"));
                    return;
                }
                if !models.iter().any(|model| model == &self.ai.model) {
                    self.ai.model = models[0].clone();
                }
                self.models = models;
                self.custom_model_input = false;
                self.ai_status = Some(Status::ok("模型列表已刷新"));
            }
            AiEvent::Models(Err(error)) => {
                self.custom_model_input = true;
                self.ai_status = Some(Status::err(format!(
                    "无法获取模型列表，可手动填写：{error}"
                )));
            }
        }
    }
}

/// 更新检查结果文案（对应旧版 updateCheckResult 三种结果）。
fn update_result_text(outcome: &rp_business::update::UpdateCheckOutcome) -> String {
    if outcome.stale {
        return "暂时离线，请联网后重新检查".into();
    }
    if let Some(info) = &outcome.update {
        return if crate::storage_bootstrap::is_portable() {
            format!("发现 v{}，便携版请手动更换", info.version)
        } else if crate::cloud::can_download(info) {
            format!("发现新版本 v{}", info.version)
        } else {
            "更新来源或校验信息不完整".into()
        };
    }
    if let Some(remote) = &outcome.remote_version {
        return format!("已是最新版本（远端 v{remote}）");
    }
    if !outcome.configured {
        return "未配置更新源（需 RANKPEEK_UPDATE_MANIFEST_URLS），无法检查更新".to_owned();
    }
    let first_error = outcome
        .errors
        .first()
        .cloned()
        .unwrap_or_else(|| "未知错误".to_owned());
    format!("检查失败，请稍后再试：{first_error}")
}

/// 渲染设置页。
pub fn render(ctx: &mut super::PageCtx<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let p = *ctx.p;
    let ui = &mut *ctx.ui;
    let assets = ctx.assets;
    let theme_choice = ctx.theme;
    let state = &mut *ctx.settings;

    state.ensure_loaded();

    // 旧版各段间距：.settings-section margin-bottom 30 / h2 margin-bottom 12；
    // 列内行距 14 经与 page_header 推进量(+64)配合，命中标签字形 154 与卡片顶 182。
    ui.spacing_mut().item_spacing.y = 14.0;
    // 旧版 .settings-view max-width: 880px；父内容区宽 1087（app.rs 见 1095-8）→ 居中后
    // 列左 380、右 1259（旧 08-settings 实测卡片 380..1259）。此前用 877 导致整列窄 3px，
    // 右对齐控件整体左移 2px（检查更新/保存/主题容器）。
    let column_width = ui.available_width().min(880.0);
    let horizontal_pad = ((ui.available_width() - column_width) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(horizontal_pad);
        ui.allocate_ui_with_layout(
            Vec2::new(column_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                page_header(ui, &p, state);
                // page_header 内部已把游标推进到旧版「常用设置」标签位置。
                section_label(ui, &p, "常用设置");
                common_card(ui, &p, state, theme_choice, &mut actions);
                // 旧版 card 底 435 → AI 卡顶 466，间距 31（列行距 14 + 这里 17）。
                ui.add_space(17.0);
                ai_card(ui, &p, state);
                about_card(ui, &p, assets, state);
                support_card(ui, &p, assets, state);
            },
        );
    });
    dialogs(ui, &p, assets, state);
    actions
}

fn page_header(ui: &mut Ui, p: &Palette, state: &mut SettingsUiState) {
    // 旧版 08-settings 测量（窗口坐标，内容区顶 y=62）：
    // - H1「设置」字形 68..95（高约 28，字号约 30）；
    // - 副标题字形 112..124；常用设置标签字形 154..165；卡片顶 182；
    // - 检查更新按钮 bbox 1158,66..1259,106 = 102x41，右边缘贴列右；CSS padding 11x22、
    //   font 14/650、radius 8、**无 box-shadow**（旧截图外侧逐像素差为 0）。
    // 其他页（首页/对战/战绩/AI/海斗）首元素都在 y=62，与旧版一致 => 差异只在设置页 header，
    // 不是 app.rs 的内容区 padding。egui 大字号 Label 有约 0.56em 的行内上留白（font34 时
    // 19px），直接往标题上叠了 19px，故这里用绝对 rect + painter/Label 放置，并按旧版字形位置
    // 显式校准（下表的 + 偏移经本轮截图测量得到，见 docs/reports/round3-settings-user-overrides.md）。
    let header_rect = ui.available_rect_before_wrap();
    // 注意：ui.put 内部是 centered_and_justified 布局，会把小尺寸 Label 在宽 rect 里居中
    // （曾导致标题横向居中 +170px）；这里改用 top_down(Align::Min) 的 scope，始终左对齐。
    let title_rect = egui::Rect::from_min_size(
        egui::pos2(header_rect.left() - 2.0, header_rect.top() - 13.0),
        Vec2::new(400.0, 46.0),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(title_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.label(RichText::new("设置").font(theme::bold(30.0)).color(p.text));
        },
    );
    let subtitle_rect = egui::Rect::from_min_size(
        egui::pos2(header_rect.left() - 2.0, header_rect.top() + 36.0),
        Vec2::new(700.0, 20.0),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(subtitle_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.label(
                RichText::new("管理本地 AI、战绩偏好、缓存和外观。")
                    .font(theme::font(13.0))
                    .color(p.text_secondary),
            );
        },
    );
    // 旧版 .page-header-update-button：padding 11px 22px、border none、radius 8、font 14/650，
    // hover brightness(1.12)、active translateY(1px)、无外阴影（CSS 未定义 box-shadow）。
    let label = if state.downloaded.is_some() {
        "退出并安装"
    } else if state.download_rx.is_some() {
        "下载中…"
    } else if state.available.is_some() {
        "下载更新"
    } else if state.update_checking {
        "检查中…"
    } else {
        "检查更新"
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::bold(14.0), Color32::WHITE);
    // 旧版按钮 bbox 102x41、顶边 y=66（= header_rect.top()-7，本页内容顶 73）。
    let button_size = Vec2::new((galley.size().x + 44.0).max(102.0), 41.0);
    let button_rect = egui::Rect::from_min_size(
        egui::pos2(header_rect.right() - button_size.x, header_rect.top() - 7.0),
        button_size,
    );
    let response = ui
        .scope_builder(egui::UiBuilder::new().max_rect(button_rect), |ui| {
            update_check_button(ui, p, galley)
        })
        .inner;
    if response.clicked() && state.cache_busy.is_none() {
        if let (Some(file), Some(info)) = (state.downloaded.take(), &state.available) {
            match crate::cloud::install(info, &file) {
                Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                Err(e) => state.update_status = Some(e),
            }
        } else if state.download_rx.is_none() {
            if let Some(info) = state.available.clone() {
                let (tx, rx) = channel();
                state.download_rx = Some(rx);
                state.update_status = Some("正在下载并校验安装包".into());
                std::thread::spawn(move || {
                    let _ = tx.send(crate::cloud::download(info));
                });
            } else {
                state.start_update_check();
            }
        }
    }
    if let Some(status) = &state.update_status {
        ui.painter().text(
            egui::pos2(button_rect.left() - 10.0, button_rect.center().y),
            egui::Align2::RIGHT_CENTER,
            status,
            theme::font(11.0),
            p.text_secondary,
        );
    }
    let pack_rect = egui::Rect::from_min_size(
        egui::pos2(header_rect.right() - 116.0, header_rect.top() + 35.0),
        Vec2::new(116.0, 22.0),
    );
    if state.pack_rx.is_some() {
        ui.put(pack_rect, egui::Label::new("海斗数据更新中…"));
    } else if ui
        .put(pack_rect, egui::Button::new("更新海斗数据").frame(false))
        .clicked()
    {
        let (tx, rx) = channel();
        state.pack_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::recommend_update::refresh());
        });
    }
    // 把布局游标推进到「常用设置」标签的目标位置（旧版字形 154 → label rect 约 146.7）；
    // 之后 section_label 用普通布局绘制，卡片顶边随旧版 182。
    let section_top = header_rect.top() + 64.0;
    ui.advance_cursor_after_rect(egui::Rect::from_min_max(
        header_rect.min,
        egui::pos2(header_rect.right(), section_top),
    ));
}
fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::bold(13.0))
            .color(p.text_secondary),
    );
}

/// 旧版设置页控件风格：下拉/输入=卡片同色透明底 + 1px 边框 + 8px 圆角，
/// 控件高 40px，文本 13 半粗。
fn apply_control_style(ui: &mut Ui, p: &Palette) {
    let mut style: egui::Style = (**ui.style()).clone();
    let paint = |widget: &mut egui::style::WidgetVisuals, fill: Color32| {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, p.border);
        widget.corner_radius = CornerRadius::same(8);
    };
    paint(&mut style.visuals.widgets.inactive, p.card);
    paint(&mut style.visuals.widgets.hovered, p.elevated);
    paint(&mut style.visuals.widgets.active, p.elevated);
    paint(&mut style.visuals.widgets.open, p.card);
    style.spacing.interact_size.y = 40.0;
    ui.set_style(style);
}

fn common_card(
    ui: &mut Ui,
    p: &Palette,
    state: &mut SettingsUiState,
    theme_choice: ThemeChoice,
    actions: &mut Vec<Action>,
) {
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        // 旧版 .settings-list 无内边距，行内边距各 18px；此前 4px 内边距使每行整体下移。
        .inner_margin(Margin::symmetric(20, 0));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        // 旧版三行由边框/内边距决定间距，没有额外的 16px 行距；控件高 40。
        ui.spacing_mut().item_spacing.y = 0.0;
        apply_control_style(ui, p);
        setting_row(ui, p, 47.0, |ui| {
            ui.vertical(|ui| {
                // 旧版 h3→p 间距 6px（加行盒后字形间距约 14px），此处 9 校准到字形 232。
                ui.spacing_mut().item_spacing.y = 9.0;
                row_title(ui, p, "默认战绩模式");
                row_desc(ui, p, "进入战绩页时默认筛选的队列。");
                if let Some(status) = &state.queue_status {
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(status)
                            .font(theme::font(10.0))
                            .color(p.text_tertiary),
                    );
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // 旧版 08-settings 测量：保存按钮 88x40（1151..1238），下拉框 261 宽（879..1139），
                // 两者间距 12。
                if primary_button(ui, p, "保存", 88.0).clicked() {
                    state.save_default_queue_mode();
                }
                ui.add_space(1.0);
                egui::ComboBox::from_id_salt("rp-settings-default-queue")
                    .selected_text(
                        RichText::new(settings_store::queue_mode_label(state.default_queue_mode))
                            .font(theme::font(13.0))
                            .color(p.text),
                    )
                    .width(261.0)
                    .show_ui(ui, |ui| {
                        for (mode, label) in DEFAULT_QUEUE_MODES {
                            ui.selectable_value(&mut state.default_queue_mode, *mode, *label);
                        }
                    });
            });
        });
        divider(ui, p);
        setting_row(ui, p, 49.0, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 9.0;
                row_title(ui, p, "清理缓存");
                row_desc(
                    ui,
                    p,
                    "遇到数据异常、头像不刷新、战绩不同步时可以清理缓存。",
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(state.cache_busy.is_none() && state.download_rx.is_none() && !state.update_checking, |ui| {
                    let deep_label = if state.cache_busy == Some(CacheClearMode::Deep) {
                        "清理中..."
                    } else {
                        "深度清理"
                    };
                    if outline_button(ui, p, deep_label, 88.0)
                        .on_hover_text(
                            "额外清理战绩、时间线、素材缓存和已下载的更新安装包。保留设置、复盘和旧库原件。",
                        )
                        .clicked()
                    {
                        state.downloaded=None;
                        state.start_cache_clear(CacheClearMode::Deep);
                    }
                    ui.add_space(10.0);
                    let normal_label = if state.cache_busy == Some(CacheClearMode::Normal) {
                        "清理中..."
                    } else {
                        "普通清理"
                    };
                    if outline_button(ui, p, normal_label, 88.0)
                        .on_hover_text("清理 RankPeek 临时缓存；适合头像不刷新、战绩不同步的情况。")
                        .clicked()
                    {
                        state.start_cache_clear(CacheClearMode::Normal);
                    }
                });
            });
        });
        divider(ui, p);
        setting_row(ui, p, 48.0, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 9.0;
                row_title(ui, p, "外观主题");
                row_desc(ui, p, "选择 RankPeek 的显示风格。");
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                theme_switch(ui, p, theme_choice, actions);
            });
        });
    });
}

fn ai_card(ui: &mut Ui, p: &Palette, state: &mut SettingsUiState) {
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(20, 24));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        // 旧版 AI 卡内各块由显式间距控制（没有全局 16px 行距）；控件高 40。
        ui.spacing_mut().item_spacing.y = 0.0;
        apply_control_style(ui, p);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    RichText::new("本地 AI 服务商")
                        .font(theme::bold(20.0))
                        .color(p.text),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new("选择 OpenAI 兼容服务商，API Key 只保存在本机用户目录。")
                        .font(theme::font(14.0))
                        .color(p.text_secondary),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // 旧版顺序（右→左）：检查连接（最右）、再「启用 AI 分析」开关。
                if outline_button(ui, p, "检查连接", 84.0)
                    .on_hover_text("检查本机已保存的 Provider 配置是否完整（不发起网络请求）")
                    .clicked()
                {
                    state.check_connection();
                }
                ui.add_space(8.0);
                let mut enabled = state.ai.enabled;
                toggle(ui, p, &mut enabled, "启用 AI 分析");
                state.ai.enabled = enabled;
            });
        });
        ui.add_space(12.0);
        // 服务商 / 模型（旧版：第一行两个标签 + 最右「刷新模型」；第二行两个等宽下拉框）。
        ui.horizontal(|ui| {
            label_text(ui, p, "服务商");
            ui.add_space(16.0);
            label_text(ui, p, "模型");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(state.ai_busy.is_none(), |ui| {
                    let label = if state.ai_busy == Some(AiBusy::Models) {
                        "刷新中…"
                    } else {
                        "刷新模型"
                    };
                    if small_button(ui, p, label, 84.0)
                        .on_hover_text("从服务商拉取模型列表（GET /models）")
                        .clicked()
                    {
                        state.start_refresh_models();
                    }
                });
            });
        });
        // 旧版 .ai-form-grid：两列 1fr + gap16；卡片内宽 832 → 每个下拉 408。
        // 此前固定 420: 420+16+420=856 超出卡片内宽 840，会把整个设置列撑宽 24px
        // （连带 ai/about/support 卡右边缘 1283 vs 旧 1259）。改为按可用宽度动态计算。
        let spacing = ui.spacing().item_spacing.x;
        let combo_width = ((ui.available_width() - 16.0 - spacing * 2.0) / 2.0).max(200.0);
        ui.horizontal(|ui| {
            let mut selected = state.ai.provider_id.clone();
            egui::ComboBox::from_id_salt("rp-settings-provider")
                .selected_text(
                    RichText::new(
                        state
                            .profile()
                            .map(|profile| profile.label.clone())
                            .unwrap_or_else(|| selected.clone()),
                    )
                    .font(theme::font(12.0))
                    .color(p.text),
                )
                .width(combo_width)
                .show_ui(ui, |ui| {
                    for profile in &state.profiles {
                        ui.selectable_value(&mut selected, profile.id.clone(), &profile.label);
                    }
                });
            if selected != state.ai.provider_id {
                state.ai.provider_id = selected;
                let default_base = state
                    .profile()
                    .map(|profile| profile.default_base_url.clone())
                    .unwrap_or_default();
                if !default_base.is_empty() {
                    state.ai.base_url = default_base;
                }
                state.models.clear();
                state.custom_model_input = true;
                state.reload_keys();
            }
            ui.add_space(16.0);
            if !state.custom_model_input {
                egui::ComboBox::from_id_salt("rp-settings-model")
                    .selected_text(
                        RichText::new(state.ai.model.clone())
                            .font(theme::font(12.0))
                            .color(p.text),
                    )
                    .width(combo_width)
                    .show_ui(ui, |ui| {
                        if state.models.is_empty() {
                            let current = state.ai.model.clone();
                            ui.selectable_value(&mut state.ai.model, current.clone(), current);
                        }
                        for model in state.models.clone() {
                            ui.selectable_value(&mut state.ai.model, model.clone(), model);
                        }
                    });
            } else {
                input_box(ui, p, &mut state.ai.model, 420.0);
            }
        });
        ui.add_space(14.0);
        label_text(ui, p, "Base URL");
        ui.add_space(6.0);
        base_url_input(ui, p, &mut state.ai.base_url);
        ui.add_space(12.0);
        // API Key 行。
        ui.horizontal(|ui| {
            label_text(ui, p, "API Key");
            ui.add_space(8.0);
            if outline_button(ui, p, "添加 Key", 76.0).clicked() {
                state.add_key_open = true;
            }
            if let Some(url) = state
                .profile()
                .and_then(|profile| profile.api_key_url.clone())
            {
                ui.add_space(8.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("点击跳转服务商 API 官网")
                                .font(theme::font(11.0))
                                .color(p.accent),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(4))
                        .min_size(Vec2::new(120.0, 20.0)),
                    )
                    .on_hover_text(url.clone())
                    .clicked()
                {
                    // 旧版点击后在系统浏览器打开服务商 Key 申请页。
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if outline_danger_button(ui, p, "删除", 72.0).clicked() {
                    state.delete_selected_key();
                }
                ui.add_space(10.0);
                let selected_text = if state.keys.is_empty() {
                    "请先添加 Key".to_owned()
                } else if let Some(id) = &state.ai.api_key_id {
                    state
                        .keys
                        .iter()
                        .find(|key| &key.id == id)
                        .map(key_label)
                        .unwrap_or_else(|| "未保存".to_owned())
                } else {
                    "未保存".to_owned()
                };
                egui::ComboBox::from_id_salt("rp-settings-api-key")
                    .selected_text(
                        RichText::new(selected_text)
                            .font(theme::font(12.0))
                            .color(p.text_secondary),
                    )
                    .width(300.0)
                    .show_ui(ui, |ui| {
                        for key in &state.keys {
                            let text = key_label(key);
                            ui.selectable_value(&mut state.ai.api_key_id, Some(key.id.clone()), text);
                        }
                    });
            });
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if state.supports_web_search() {
                let mut web_search = state.ai.web_search;
                toggle(ui, p, &mut web_search, "启用联网");
                state.ai.web_search = web_search;
            } else {
                ui.add_enabled_ui(false, |ui| {
                    let mut off = false;
                    toggle(ui, p, &mut off, "启用联网");
                });
            }
            ui.add_space(24.0);
            if state.supports_deep_thinking() {
                let mut deep_thinking = state.ai.deep_thinking;
                toggle(ui, p, &mut deep_thinking, "启用深度思考");
                state.ai.deep_thinking = deep_thinking;
            } else {
                ui.add_enabled_ui(false, |ui| {
                    let mut off = false;
                    toggle(ui, p, &mut off, "启用深度思考");
                });
            }
        });
        ui.add_space(10.0);
        for notice in [
            "AI 分析依赖 OpenAI 兼容的 response_format=json_object；自定义厂商不支持时会在测试连接或使用时提示失败。",
            "联网搜索/深度思考不一定能提高分析效果，反而会增加 token 用量，不建议打开。",
            "部分厂商联网搜索时不支持输出结构化 JSON，系统会对不支持的厂商禁用；如果 AI 分析报错，请关闭联网搜索后重试。",
        ] {
            ui.label(
                RichText::new(notice)
                    .font(theme::font(10.0))
                    .color(p.text_tertiary),
            );
        }
        // 用户指令（2026-12-01）：删除「AI 成本单价」整块（旧版有此块，属有意差异；
        // 设置保存时 pricing 传 None，AI 分析页不再按自定义单价计算成本）。
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if primary_button(ui, p, "保存 AI 配置", 110.0).clicked() {
                state.save_ai();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if state.ai_busy == Some(AiBusy::Testing) {
                    "测试中…"
                } else {
                    "测试连接"
                };
                ui.add_enabled_ui(state.ai_busy.is_none(), |ui| {
                    if outline_button(ui, p, label, 92.0)
                        .on_hover_text("向当前 Provider 发一次真实的 /chat/completions 请求")
                        .clicked()
                    {
                        state.start_test_connection();
                    }
                });
            });
        });
        if let Some(status) = &state.ai_status {
            ui.add_space(8.0);
            status_label(ui, p, status);
        }
    });
}

const SHOWCASE_LINES: [&str; 3] = [
    "RANKPEEK · 对战信息 · 标签分析 · 赛后复盘 ·",
    "英雄池 · 近期状态 · 局内侦察 · 数据标签 ·",
    "MATCH SCOUT · USER TAGS · POST GAME ·",
];

/// 关于卡品牌素材（深/浅主题各一套：亮牌深标记 / 暗牌亮标记）。
struct AboutBrandTextures {
    symbol_dark: egui::TextureHandle,
    symbol_light: egui::TextureHandle,
    eye_dark: egui::TextureHandle,
    eye_light: egui::TextureHandle,
}

impl AboutBrandTextures {
    fn load(ctx: &egui::Context) -> Self {
        Self {
            symbol_dark: load_png_texture(
                ctx,
                "rp-settings/symbol-black",
                include_bytes!("../../assets/old-ui/brand/rankpeek-symbol-black.png"),
            ),
            symbol_light: load_png_texture(
                ctx,
                "rp-settings/symbol-white",
                include_bytes!("../../assets/old-ui/brand/rankpeek-symbol-white.png"),
            ),
            eye_dark: load_png_texture(
                ctx,
                "rp-settings/eye-black",
                include_bytes!("../../assets/old-ui/brand/rankpeek-eye-black.png"),
            ),
            eye_light: load_png_texture(
                ctx,
                "rp-settings/eye-white",
                include_bytes!("../../assets/old-ui/brand/rankpeek-eye-white.png"),
            ),
        }
    }
}

fn load_png_texture(ctx: &egui::Context, name: &str, bytes: &[u8]) -> egui::TextureHandle {
    ctx.load_texture(name, decode_png_rgba(bytes), egui::TextureOptions::LINEAR)
}

/// 解 PNG 为 egui RGBA 图像（旧版品牌资源为 1024px 透明 PNG）。
fn decode_png_rgba(bytes: &[u8]) -> egui::ColorImage {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let Ok(mut reader) = decoder.read_info() else {
        return egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]);
    };
    let Some(size) = reader.output_buffer_size() else {
        return egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]);
    };
    let mut buffer = vec![0u8; size];
    let Ok(info) = reader.next_frame(&mut buffer) else {
        return egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]);
    };
    let pixels = (info.width as usize) * (info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buffer[..pixels * 4].to_vec(),
        png::ColorType::Rgb => buffer[..pixels * 3]
            .chunks_exact(3)
            .flat_map(|px| [px[0], px[1], px[2], 0xff])
            .collect(),
        png::ColorType::GrayscaleAlpha => buffer[..pixels * 2]
            .chunks_exact(2)
            .flat_map(|px| [px[0], px[0], px[0], px[1]])
            .collect(),
        png::ColorType::Grayscale => buffer[..pixels]
            .iter()
            .flat_map(|&value| [value, value, value, 0xff])
            .collect(),
        png::ColorType::Indexed => {
            return egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 0]);
        }
    };
    egui::ColorImage::from_rgba_unmultiplied([info.width as usize, info.height as usize], &rgba)
}

fn uv_full() -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
}

fn rounded_inset(y: f32, height: f32, radius: f32) -> f32 {
    let r = radius.min(height / 2.0);
    if y < r {
        let dy = r - y;
        r - (r * r - dy * dy).sqrt()
    } else if y > height - r {
        let dy = y - (height - r);
        r - (r * r - dy * dy).sqrt()
    } else {
        0.0
    }
}

/// 圆角矩形外、外接矩形内的四角用底色覆盖（egui 只有矩形 clip，避免内容从圆角外溢出）。
fn mask_outside_rounded(painter: &egui::Painter, rect: egui::Rect, radius: f32, fill: Color32) {
    let height = rect.height();
    let r = radius.min(height / 2.0).min(rect.width() / 2.0);
    let rows = r.ceil() as i32;
    for i in 0..rows {
        let inset = rounded_inset(i as f32, height, r);
        if inset <= 0.0 {
            continue;
        }
        let y_top = rect.top() + i as f32 + 0.5;
        let y_bottom = rect.bottom() - i as f32 - 0.5;
        for y in [y_top, y_bottom] {
            painter.line_segment(
                [
                    egui::pos2(rect.left(), y),
                    egui::pos2(rect.left() + inset, y),
                ],
                Stroke::new(1.0, fill),
            );
            painter.line_segment(
                [
                    egui::pos2(rect.right() - inset, y),
                    egui::pos2(rect.right(), y),
                ],
                Stroke::new(1.0, fill),
            );
        }
    }
}

/// 按圆角区域叠加半透明底色（近似 CSS .about-card 的 opacity:.92：0.92*内容+0.08*页面底色）。
fn overlay_opacity_rounded(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    color: Color32,
    alpha: u8,
) {
    let height = rect.height();
    let r = radius.min(height / 2.0).min(rect.width() / 2.0);
    let rows = height.ceil() as i32;
    let tint = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
    for i in 0..rows {
        let inset = rounded_inset(i as f32, height, r);
        let y = rect.top() + i as f32 + 0.5;
        painter.line_segment(
            [
                egui::pos2(rect.left() + inset, y),
                egui::pos2(rect.right() - inset, y),
            ],
            Stroke::new(1.0, tint),
        );
    }
}

/// 竖向线性渐变 + 圆角：逐行画水平线段并按圆角内缩（旧版 CSS linear-gradient + border-radius）。
fn paint_vertical_gradient_rounded(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    top: Color32,
    bottom: Color32,
) {
    let height = rect.height().max(1.0);
    let rows = height.ceil() as i32;
    for i in 0..rows {
        let t = i as f32 / (rows.max(2) - 1) as f32;
        let color = theme::blend(bottom, top, ((1.0 - t) * 255.0) as u8);
        let inset = rounded_inset(i as f32, height, radius);
        painter.line_segment(
            [
                egui::pos2(rect.left() + inset, rect.top() + i as f32 + 0.5),
                egui::pos2(rect.right() - inset, rect.top() + i as f32 + 0.5),
            ],
            Stroke::new(1.0, color),
        );
    }
}

/// 左右渐隐遮罩（旧版 .showcase-backdrop::after 的 horizontal fade）。
fn paint_horizontal_fade(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let width = 40;
    for i in 0..width {
        let t = i as f32 / width as f32;
        let alpha = (color.a() as f32 * (1.0 - t)) as u8;
        let faded = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
        let x = i as f32;
        painter.line_segment(
            [
                egui::pos2(rect.left() + x, rect.top()),
                egui::pos2(rect.left() + x, rect.bottom()),
            ],
            Stroke::new(1.0, faded),
        );
        painter.line_segment(
            [
                egui::pos2(rect.right() - x, rect.top()),
                egui::pos2(rect.right() - x, rect.bottom()),
            ],
            Stroke::new(1.0, faded),
        );
    }
}

/// 径向光晕（旧版 .showcase-center-mark::before 的 radial-gradient + blur 近似）。
fn paint_radial_glow(painter: &egui::Painter, center: egui::Pos2, radius: f32, alpha: u8) {
    // 用互不重叠的环带近似 CSS radial-gradient（若用同心实心圆叠加，中心 alpha 会累积到接近不透明，
    // 旧版 rgba(255,255,255,.92)×opacity .56 的有效中心透明度只有 ~0.52）。
    let steps = 28;
    let ring = radius / steps as f32;
    for i in 0..steps {
        let t = (i as f32 + 0.5) / steps as f32;
        let r = radius * t;
        let a = (alpha as f32 * (1.0 - t).powf(1.5)) as u8;
        if a == 0 {
            continue;
        }
        painter.circle_stroke(
            center,
            r.max(ring * 0.5),
            Stroke::new(
                ring + 0.8,
                Color32::from_rgba_unmultiplied(255, 255, 255, a),
            ),
        );
    }
}

fn about_card(ui: &mut Ui, p: &Palette, _assets: &UiAssets, state: &mut SettingsUiState) {
    // 旧版 .about-card：grid 120px | minmax(0,1fr) | 248px、gap24、padding24、opacity .92；
    // 左 .app-logo 120x120 padding12 radius28（深主题浅底+黑 symbol，浅主题暗底+白 symbol）；
    // 中 .app-info h3 20 / p 13 / .version 12 mono / .about-links 13/600（hover accent）；
    // 右 .app-showcase 248x144 padding 18/20 radius28（渐变底 + 三行滚动背景字 + 中心 eye 154）；
    // 背景动画旧版 24s 线性 -34%，这里按 24s 循环并在展示牌可见时请求重绘。
    ui.add_space(4.0);
    ui.label(
        RichText::new("关于 RANKPEEK")
            .font(theme::bold(13.0))
            .color(p.text_secondary),
    );
    if state.about_brand.is_none() {
        state.about_brand = Some(AboutBrandTextures::load(ui.ctx()));
    }
    let light = p.bg.r() > 128;
    let card_fill = theme::blend(p.bg, p.card, 235); // 旧版 .about-card opacity .92 近似
    let frame = egui::Frame::new()
        .fill(card_fill)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(24));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 144.0), Sense::hover());
        let painter = ui.painter().clone();
        let brand = state.about_brand.as_ref().expect("about brand textures");
        let center_y = rect.center().y;
        let (tile_top, tile_bottom, tile_border) = if light {
            (
                Color32::from_rgb(5, 7, 15),
                Color32::from_rgb(13, 18, 32),
                Color32::from_rgba_unmultiplied(148, 163, 184, 46),
            )
        } else {
            (
                theme::blend(p.card, Color32::WHITE, 245),
                theme::blend(p.card, Color32::from_rgb(245, 247, 250), 235),
                Color32::from_rgba_unmultiplied(15, 23, 42, 20),
            )
        };
        // 左：120x120 圆角牌 + 原版 symbol。
        let logo_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 60.0, center_y),
            Vec2::splat(120.0),
        );
        paint_vertical_gradient_rounded(&painter, logo_rect, 28.0, tile_top, tile_bottom);
        let symbol = if light {
            &brand.symbol_light
        } else {
            &brand.symbol_dark
        };
        painter.image(
            symbol.id(),
            egui::Rect::from_center_size(logo_rect.center(), Vec2::splat(92.0)),
            uv_full(),
            Color32::WHITE,
        );
        // .about-card opacity:.92：整个卡内容再压 8% 页面底色（旧版左牌 luma 也会变暗）。
        overlay_opacity_rounded(&painter, logo_rect, 28.0, p.bg, 20);
        if !light {
            painter.rect_stroke(
                logo_rect,
                CornerRadius::same(28),
                Stroke::new(1.0, tile_border),
                egui::StrokeKind::Inside,
            );
        }
        // 右：248x144 展示牌（贴右 24 = 卡片 padding）。
        let showcase_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 124.0, center_y),
            Vec2::new(248.0, 144.0),
        );
        paint_vertical_gradient_rounded(&painter, showcase_rect, 28.0, tile_top, tile_bottom);
        let clip = painter.with_clip_rect(showcase_rect.shrink(1.0));
        // 三行背景字（旧版 16px/700、24s 线性 -34%，奇数行反向）。
        let time = ui.input(|input| input.time) as f32;
        let progress = (time % 24.0) / 24.0;
        let track_color = if light {
            theme::blend(tile_bottom, Color32::from_rgb(241, 245, 249), 33)
        } else {
            theme::blend(tile_bottom, Color32::from_rgb(15, 23, 42), 38)
        };
        let line_height = 19.0;
        let row_gap = 12.0;
        let rows_height = 3.0 * line_height + 2.0 * row_gap;
        for (index, line) in SHOWCASE_LINES.iter().enumerate() {
            let galley = clip.layout_no_wrap((*line).to_owned(), theme::bold(16.0), track_color);
            let line_width = galley.size().x;
            let track_width = 2.0 * line_width + 22.0;
            let reversed = index % 2 == 1;
            let shift = -0.34 * track_width * if reversed { 1.0 - progress } else { progress };
            let base_x = showcase_rect.left() + shift;
            let row_top = showcase_rect.center().y - rows_height / 2.0
                + index as f32 * (line_height + row_gap);
            let y = row_top + (line_height - galley.size().y) / 2.0;
            for copy in -1..=3 {
                clip.galley(
                    egui::pos2(base_x + copy as f32 * (line_width + 22.0), y),
                    galley.clone(),
                    track_color,
                );
            }
        }
        let fade = if light {
            Color32::from_rgba_unmultiplied(5, 7, 15, 112)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 56)
        };
        paint_horizontal_fade(&clip, showcase_rect, fade);
        // 旧版 radial-gradient rgba(255,255,255,.92) × opacity .56（浅色 0.16 × .56），
        // 之前 235/41 偏亮，且亮光会沿矩形 clip 外溢到圆角之外。
        paint_radial_glow(
            &clip,
            showcase_rect.center(),
            83.0,
            if light { 23 } else { 131 },
        );
        let eye = if light {
            &brand.eye_light
        } else {
            &brand.eye_dark
        };
        clip.image(
            eye.id(),
            egui::Rect::from_center_size(showcase_rect.center(), Vec2::splat(154.0)),
            uv_full(),
            Color32::WHITE,
        );
        // .about-card opacity:.92：展示牌内容（渐变/背景字/渐隐/光晕/eye）整体再压 8% 页面底色，
        // 旧版浅色展示牌因白底卡片被抬亮约 18 luma，这里等价烘焙。
        overlay_opacity_rounded(&painter, showcase_rect, 28.0, p.bg, 20);
        // egui 只有矩形 clip：内容会从 28px 圆角外露出矩形边。
        // 用卡片底色重新覆盖四角外区域，再重画 1px 圆角描边（旧版 overflow:hidden 的圆角效果）。
        mask_outside_rounded(&painter, showcase_rect, 28.0, card_fill);
        if !light {
            painter.rect_stroke(
                showcase_rect,
                CornerRadius::same(28),
                Stroke::new(1.0, tile_border),
                egui::StrokeKind::Inside,
            );
        }
        // 仅展示牌可见时按 60fps 请求重绘（否则不耗帧）。
        if ui.is_rect_visible(showcase_rect) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        }
        // 中间文字列：垂直居中，保持版本文案与应用内反馈入口。
        let info_x = logo_rect.right() + 24.0;
        let h3 = painter.layout_no_wrap("RankPeek".to_owned(), theme::bold(20.0), p.text);
        let tagline = painter.layout_no_wrap(
            "英雄联盟对局侦察工具".to_owned(),
            theme::font(13.0),
            p.text_secondary,
        );
        let version = painter.layout_no_wrap(
            format!("版本 {PRODUCT_VERSION}"),
            theme::font(12.0),
            p.text_tertiary,
        );
        let link_default =
            painter.layout_no_wrap("应用内反馈".to_owned(), theme::bold(13.0), p.text_secondary);
        let gap_tagline = 6.0;
        let gap_version = 8.0;
        let gap_links = 12.0;
        let stack_height = h3.size().y
            + gap_tagline
            + tagline.size().y
            + gap_version
            + version.size().y
            + gap_links
            + link_default.size().y;
        let mut y = center_y - stack_height / 2.0;
        painter.galley(egui::pos2(info_x, y), h3.clone(), p.text);
        y += h3.size().y + gap_tagline;
        painter.galley(egui::pos2(info_x, y), tagline.clone(), p.text_secondary);
        y += tagline.size().y + gap_version;
        painter.galley(egui::pos2(info_x, y), version.clone(), p.text_tertiary);
        y += version.size().y + gap_links;
        let link_rect = egui::Rect::from_min_size(egui::pos2(info_x, y), link_default.size());
        let link_response = ui.interact(
            link_rect,
            ui.scope_id().with("rp-about-feedback-link"),
            Sense::click(),
        );
        let link_hovered = link_response.hovered();
        let link_color = if link_hovered {
            p.accent
        } else {
            p.text_secondary
        };
        let link = painter.layout_no_wrap("应用内反馈".to_owned(), theme::bold(13.0), link_color);
        painter.galley(link_rect.min, link, link_color);
        if link_hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if link_response.clicked() {
            state.feedback_open = true;
        }
    });
}

fn support_card(ui: &mut Ui, p: &Palette, assets: &UiAssets, state: &mut SettingsUiState) {
    // 旧版 .support-card：grid 1fr auto、gap20、padding20；右侧 .support-options flex gap12；
    // .support-code-button 124px 宽、padding10、radius-md 8、bg-tertiary、border-subtle，hover 时
    // 边框 accent42% + bg secondary + 1px accent12%/16px accent14% 辉光；
    // .support-code-thumb 92x92 白底 radius-sm 5 padding6；label 12px/700 text-secondary。
    ui.add_space(4.0);
    ui.label(
        RichText::new("支持 RANKPEEK")
            .font(theme::bold(13.0))
            .color(p.text_secondary),
    );
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(20));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("支持 RankPeek")
                        .font(theme::bold(16.0))
                        .color(p.text),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("RankPeek 免费开源。如果它帮到了你，可以用赞赏支持后续维护。")
                        .font(theme::font(13.0))
                        .color(p.text_secondary),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // 旧版顺序（左→右）：支付宝、微信；right_to_left 先放微信（最右）再放支付宝。
                // 关掉横向 item_spacing，确保两卡间距严格 = add_space(12)（旧版 gap:12）。
                ui.spacing_mut().item_spacing.x = 0.0;
                if sponsor_card_button(ui, p, assets, SponsorId::Wechat).clicked() {
                    state.sponsor = Some(SponsorId::Wechat);
                }
                ui.add_space(12.0);
                if sponsor_card_button(ui, p, assets, SponsorId::Alipay).clicked() {
                    state.sponsor = Some(SponsorId::Alipay);
                }
            });
        });
    });
}

/// 旧版 .support-code-button 自绘：124px 宽的小卡（整卡可点），内含 92px 白底码块 + 12px 标签。
fn sponsor_card_button(
    ui: &mut Ui,
    p: &Palette,
    assets: &UiAssets,
    sponsor: SponsorId,
) -> egui::Response {
    const WIDTH: f32 = 124.0;
    const THUMB: f32 = 92.0;
    const PAD: f32 = 10.0;
    const GAP: f32 = 8.0;
    let label = sponsor.label();
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::bold(12.0), p.text_secondary);
    let height = PAD * 2.0 + THUMB + GAP + galley.size().y;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(WIDTH, height), Sense::click());
    let hovered = response.hovered();
    let painter = ui.painter().clone();
    // hover：box-shadow 0 0 0 1px rgba(accent,.12) + 0 0 16px rgba(accent,.14) 近似。
    if hovered {
        accent_glow_rings(&painter, rect, 8, p.card, p.accent, 0.14, 8.0, 1.7, 16);
    }
    painter.rect_filled(
        rect,
        CornerRadius::same(8),
        if hovered { p.card } else { p.elevated },
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(
            1.0,
            if hovered {
                theme::tint(p.accent, 107)
            } else {
                p.border_subtle
            },
        ),
        egui::StrokeKind::Inside,
    );
    let thumb_rect = egui::Rect::from_min_size(
        egui::pos2(rect.center().x - THUMB / 2.0, rect.top() + PAD),
        Vec2::splat(THUMB),
    );
    painter.rect_filled(thumb_rect, CornerRadius::same(5), Color32::WHITE);
    let texture = match sponsor {
        SponsorId::Alipay => &assets.qr_alipay,
        SponsorId::Wechat => &assets.qr_wechat,
    };
    painter.image(
        texture.id(),
        thumb_rect.shrink(6.0),
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    painter.text(
        egui::pos2(
            rect.center().x,
            thumb_rect.bottom() + GAP + galley.size().y / 2.0,
        ),
        egui::Align2::CENTER_CENTER,
        label,
        theme::bold(12.0),
        p.text_secondary,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn dialogs(ui: &mut Ui, p: &Palette, assets: &UiAssets, state: &mut SettingsUiState) {
    if state.add_key_open {
        add_key_window(ui.ctx(), p, state);
    }
    if state.feedback_open {
        feedback_window(ui.ctx(), p, state);
    }
    if let Some(sponsor) = state.sponsor {
        sponsor_window(ui.ctx(), p, assets, sponsor, state);
    }
}

fn add_key_window(ctx: &egui::Context, p: &Palette, state: &mut SettingsUiState) {
    let mut open = true;
    egui::Window::new("添加 API Key")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(
                RichText::new("Key 只保存在本机用户目录；界面只显示掩码。")
                    .font(theme::font(11.0))
                    .color(p.text_secondary),
            );
            ui.add_space(12.0);
            label_text(ui, p, "Key 备注");
            ui.add_space(5.0);
            input_box(ui, p, &mut state.key_name, 420.0);
            ui.add_space(10.0);
            label_text(ui, p, "API Key");
            ui.add_space(5.0);
            egui::Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::singleline(&mut state.key_value)
                            .password(true)
                            .desired_width(420.0)
                            .font(theme::font(12.0))
                            .text_color(p.text)
                            .margin(Margin::ZERO),
                    );
                });
            if let Some(status) = &state.key_status {
                ui.add_space(8.0);
                ui.label(RichText::new(status).font(theme::font(11.0)).color(p.error));
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if primary_button(ui, p, "保存", 84.0).clicked() {
                    if state.key_value.trim().is_empty() {
                        state.key_status = Some("请先填写 API Key".to_owned());
                    } else {
                        state.save_new_key();
                    }
                }
                ui.add_space(10.0);
                if outline_button(ui, p, "取消", 72.0).clicked() {
                    state.add_key_open = false;
                    state.key_name.clear();
                    state.key_value.clear();
                    state.key_status = None;
                }
            });
        });
    if !open {
        state.add_key_open = false;
    }
}

/// 旧版反馈发送门槛：message.trim().length >= 3（Vue: feedbackForm.message.trim().length < 3 → disabled）。
fn feedback_can_submit(message: &str) -> bool {
    message.trim().chars().count() >= 3
}

fn feedback_window(ctx: &egui::Context, p: &Palette, state: &mut SettingsUiState) {
    // 旧版反馈弹窗（.settings-modal-panel width min(100%,460px)、header h2 18/p 13、
    // .settings-modal-form gap14 padding 0 22 18、.char-hint、footer 右对齐 取消+发送反馈）。
    let mut open = true;
    egui::Window::new("反馈给 RankPeek")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(
                RichText::new(
                    "这里会把你的文字反馈发送给维护者，用来定位问题和判断后续功能优先级。",
                )
                .font(theme::font(13.0))
                .color(p.text_secondary),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("反馈内容")
                        .font(theme::bold(12.0))
                        .color(p.text_secondary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let len = state.feedback_message.trim().encode_utf16().count();
                    let hint = if len == 0 {
                        "至少输入3个字符".to_owned()
                    } else {
                        format!("{len} / 2000")
                    };
                    ui.label(
                        RichText::new(hint)
                            .font(theme::font(11.0))
                            .color(if len >= 3 {
                                p.text_secondary
                            } else {
                                p.text_tertiary
                            }),
                    );
                });
            });
            ui.add_space(5.0);
            egui::Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.border_subtle))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let empty = state.feedback_message.is_empty();
                    let mut edit = TextEdit::multiline(&mut state.feedback_message).interactive(state.feedback_rx.is_none())
                        .desired_rows(5)
                        .desired_width(412.0)
                        .font(theme::font(13.0))
                        .text_color(p.text)
                        .margin(Margin::ZERO);
                    if empty {
                        edit = edit.hint_text("写下你遇到的问题、希望改进的地方，或任何使用感受。");
                    }
                    ui.add(edit);
                });
            ui.add_space(14.0);
            ui.label(
                RichText::new("联系方式（可选）")
                    .font(theme::bold(12.0))
                    .color(p.text_secondary),
            );
            ui.add_space(5.0);
            egui::Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.border_subtle))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let empty = state.feedback_contact.is_empty();
                    let mut edit = TextEdit::singleline(&mut state.feedback_contact).interactive(state.feedback_rx.is_none())
                        .desired_width(412.0)
                        .font(theme::font(13.0))
                        .text_color(p.text)
                        .margin(Margin::ZERO);
                    if empty {
                        edit = edit.hint_text("邮箱、QQ 或其他方便回复你的方式");
                    }
                    ui.add(edit);
                });
            ui.add_space(10.0);
            ui.label(
                RichText::new(
                    "发送内容包括反馈、联系方式、版本、平台、语言及随机安装标识。不上传日志或战绩。",
                )
                .font(theme::font(12.0))
                .color(p.text_tertiary),
            );
            if let Some(status) = &state.feedback_status {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(status)
                        .font(theme::bold(12.0))
                        .color(p.accent),
                );
            }
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_submit = state.feedback_rx.is_none()
                    && feedback_can_submit(&state.feedback_message);
                let submit =
                    egui::Button::new(RichText::new("发送反馈").font(theme::bold(13.0)).color(
                        if can_submit {
                            Color32::WHITE
                        } else {
                            theme::blend(p.card, p.text, 140)
                        },
                    ))
                    .fill(if can_submit { p.accent } else { p.elevated })
                    .corner_radius(CornerRadius::same(8))
                    .min_size(Vec2::new(96.0, 40.0));
                if ui.add_enabled(can_submit, submit).clicked() {
                    let (tx, rx) = channel();
                    state.feedback_rx = Some(rx);
                    state.feedback_status = Some("正在发送…".into());
                    let msg = state.feedback_message.clone();
                    let contact = state.feedback_contact.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::cloud::submit(&msg, &contact));
                    });
                }
                ui.add_space(10.0);
                if outline_button(ui, p, "取消", 72.0).clicked() {
                    state.feedback_open = false;
                }
            });
        });
    if !open {
        state.feedback_open = false;
    }
}

#[allow(deprecated)] // Area 使用稳定 Id::new（egui 0.37 标记 deprecated，但语义稳定）
fn sponsor_window(
    ctx: &egui::Context,
    p: &Palette,
    assets: &UiAssets,
    sponsor: SponsorId,
    state: &mut SettingsUiState,
) {
    // 旧版赞赏码弹窗：.settings-modal-overlay（rgba(0,0,0,.56) 全屏遮罩，点遮罩关闭）+
    // .support-modal-panel width min(100%,420px)（bg-secondary/border-subtle/radius-lg/大阴影）；
    // header h2 18/650 + 关闭按钮（30 高/radius-sm 5/bg-tertiary/border-subtle）；
    // body 白底 QR max 320（padding12、radius-md）+ 13px 提示文案。
    let screen = ctx.content_rect();
    let mut close = false;
    egui::Area::new(egui::Id::new("rp-sponsor-modal"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            let backdrop = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(143));
            let panel_size = Vec2::new(420.0, 437.0);
            let panel = egui::Rect::from_center_size(screen.center(), panel_size);
            // CSS box-shadow 0 24px 70px rgba(0,0,0,.38)：用多层暗色扩张近似。
            for step in (1..=24).rev() {
                let distance = step as f32;
                let falloff = (-(distance / 12.0).powf(1.5)).exp();
                let alpha = (0.38 * 0.5 * falloff * 255.0).max(1.0) as u8;
                ui.painter().rect_filled(
                    panel.expand(distance),
                    CornerRadius::same((12.0 + distance) as u8),
                    Color32::from_black_alpha(alpha),
                );
            }
            ui.painter()
                .rect_filled(panel, CornerRadius::same(12), p.card);
            ui.painter().rect_stroke(
                panel,
                CornerRadius::same(12),
                Stroke::new(1.0, p.border_subtle),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                egui::pos2(panel.left() + 22.0, panel.top() + 20.0),
                egui::Align2::LEFT_TOP,
                sponsor.label(),
                theme::bold(18.0),
                p.text,
            );
            let close_rect = egui::Rect::from_min_size(
                egui::pos2(panel.right() - 22.0 - 84.0, panel.top() + 18.0),
                Vec2::new(84.0, 30.0),
            );
            let close_response = ui.interact(
                close_rect,
                ui.scope_id().with("rp-sponsor-close"),
                Sense::click(),
            );
            let close_hovered = close_response.hovered();
            ui.painter()
                .rect_filled(close_rect, CornerRadius::same(5), p.elevated);
            ui.painter().rect_stroke(
                close_rect,
                CornerRadius::same(5),
                Stroke::new(
                    1.0,
                    if close_hovered {
                        theme::tint(p.accent, 102)
                    } else {
                        p.border_subtle
                    },
                ),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                close_rect.center(),
                egui::Align2::CENTER_CENTER,
                "关闭赞赏码",
                theme::bold(12.0),
                p.text,
            );
            if close_response.clicked() {
                close = true;
            }
            let qr_size = 320.0_f32
                .min(screen.width() * 0.72)
                .min(screen.height() * 0.72);
            let qr_rect = egui::Rect::from_min_size(
                egui::pos2(panel.center().x - qr_size / 2.0, panel.top() + 61.0),
                Vec2::splat(qr_size),
            );
            ui.painter()
                .rect_filled(qr_rect, CornerRadius::same(8), Color32::WHITE);
            let texture = match sponsor {
                SponsorId::Alipay => &assets.qr_alipay,
                SponsorId::Wechat => &assets.qr_wechat,
            };
            ui.painter().image(
                texture.id(),
                qr_rect.shrink(12.0),
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            ui.painter().text(
                egui::pos2(panel.center().x, qr_rect.bottom() + 20.0),
                egui::Align2::CENTER_CENTER,
                sponsor.hint(),
                theme::font(13.0),
                p.text_secondary,
            );
            if backdrop.clicked() {
                if let Some(position) = ui.input(|input| input.pointer.interact_pos()) {
                    if !panel.contains(position) {
                        close = true;
                    }
                }
            }
        });
    if close {
        state.sponsor = None;
    }
}

fn status_label(ui: &mut Ui, p: &Palette, status: &Status) {
    let color = if status.ok { p.text_secondary } else { p.error };
    ui.label(
        RichText::new(status.text.clone())
            .font(theme::font(11.0))
            .color(color),
    );
}

fn label_text(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::bold(13.0))
            .color(p.text_secondary),
    );
}

/// 旧版外观主题控件：一个 170x40 的圆角分段控件（同色底 + 1px 边框 + 10px 圆角），
/// 左「浅色模式」右「深色模式」，选中段为蓝色内嵌圆角块（inset 3px），文字 13 半粗。
/// 旧版 .theme-toggle（CSS）：display flex、gap 4、padding 4、border 1px var(--border-subtle)、
/// radius-md(8px)、background var(--bg-tertiary)。选项 .theme-option：min-height 34、padding 0 12、
/// border 1px transparent、radius-sm(5px)、font 13/650、非选中 color var(--text-secondary)、
/// active 为 accent 底 + #fff 字，**无 box-shadow**。共 2 个选项 → 容器 170x44。
fn theme_switch(ui: &mut Ui, p: &Palette, current: ThemeChoice, actions: &mut Vec<Action>) {
    let options = [
        (ThemeChoice::Light, "浅色模式"),
        (ThemeChoice::Dark, "深色模式"),
    ];
    let painter = ui.painter().clone();
    let mut option_width: f32 = 0.0;
    for (_, label) in options {
        let galley =
            painter.layout_no_wrap((*label).to_owned(), theme::bold(13.0), p.text_secondary);
        option_width = option_width.max(galley.size().x + 24.0 + 2.0);
    }
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(option_width * 2.0 + 4.0 + 8.0 + 2.0, 44.0),
        Sense::hover(),
    );
    painter.rect_filled(rect, CornerRadius::same(8), p.elevated);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, p.border_subtle),
        egui::StrokeKind::Inside,
    );
    // border 1 + padding 4 之后的内容区，高 34。
    let inner = rect.shrink(5.0);
    for (index, (choice, label)) in options.iter().enumerate() {
        let option_rect = egui::Rect::from_min_size(
            egui::pos2(
                inner.left() + index as f32 * (option_width + 4.0),
                inner.top(),
            ),
            Vec2::new(option_width, inner.height()),
        );
        let active = current == *choice;
        let color = if active {
            Color32::WHITE
        } else {
            p.text_secondary
        };
        if active {
            painter.rect_filled(option_rect, CornerRadius::same(5), p.accent);
        }
        let galley = painter.layout_no_wrap((*label).to_owned(), theme::bold(13.0), color);
        painter.galley(option_rect.center() - galley.size() * 0.5, galley, color);
        let response = ui.interact(
            option_rect,
            ui.scope_id().with(("rp-settings-theme-segment", index)),
            Sense::click(),
        );
        if response.clicked() {
            actions.push(Action::SetTheme(*choice));
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
}

fn setting_row(ui: &mut Ui, p: &Palette, content_min_height: f32, contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(0, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // 旧版 .setting-row: padding 18px 20px；列表无内边距；行高 84/85/84。
                // 实测旧版行内容高：18+48+18=84（第二行 85），故由调用方给内容最小高。
                ui.set_min_height(content_min_height);
                contents(ui);
            });
        });
    let _ = p;
}

fn divider(ui: &mut Ui, p: &Palette) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.left()..=rect.right(),
        ui.cursor().top(),
        Stroke::new(1.0, p.border_subtle),
    );
}

fn row_title(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(theme::bold(14.0)).color(p.text));
}

fn row_desc(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::font(13.0))
            .color(p.text_tertiary),
    );
}

/// 旧版 .page-header-update-button 自绘（CSS padding 11px 22px、radius 8、font 14/650、
/// hover filter brightness(1.12)、active 下移 1px、无外阴影）。
fn update_check_button(
    ui: &mut Ui,
    _p: &Palette,
    galley: std::sync::Arc<egui::Galley>,
) -> egui::Response {
    let size = Vec2::new((galley.size().x + 44.0).max(102.0), 41.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let pressed = response.is_pointer_button_down_on();
    // 旧版 CSS background: var(--accent-primary, var(--primary-color, #2f6fed))；
    // 旧版主题没有定义前两个变量 → 实际取 #2F6FED（比 --accent-color #2997FF 更深，
    // 08-settings 像素实测 (47,111,237)）。hover filter brightness(1.12)。
    let base = Color32::from_rgb(0x2f, 0x6f, 0xed);
    let fill = if response.hovered() {
        brighten(base)
    } else {
        base
    };
    let paint_rect = if pressed {
        rect.translate(Vec2::new(0.0, 1.0))
    } else {
        rect
    };
    ui.painter()
        .rect_filled(paint_rect, CornerRadius::same(8), fill);
    ui.painter().galley(
        paint_rect.center() - galley.size() * 0.5,
        galley,
        Color32::WHITE,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// 旧版 .primary-btn（含 .compact）：min-height 40、min-width 88、padding-inline 16、
/// radius-md 8px、1px 透明边框，box-shadow 0 0 14px rgba(accent, 0.22)（无 hover 规则，
/// disabled 时 opacity 0.55）。egui Button 画不了外阴影，这里按 CSS 自绘。
fn primary_button(ui: &mut Ui, p: &Palette, text: &str, min_width: f32) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::bold(13.0), Color32::WHITE);
    let size = Vec2::new((galley.size().x + 32.0).max(min_width), 40.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    accent_shadow(ui.painter(), rect, 8, p.card, p.accent);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(8), p.accent);
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, Color32::WHITE);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// 旧版 CSS box-shadow 0 0 14px rgba(accent, 0.22) 的近似：12 层向外扩张的圆角矩形，
/// 边缘透明度约为 0.11（模糊后一半），向外按高斯衰减。
fn accent_shadow(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: u8,
    bg: Color32,
    accent: Color32,
) {
    accent_glow_rings(painter, rect, radius, bg, accent, 0.22, 7.0, 1.7, 14);
}

/// CSS box-shadow 的通用近似：多层向外扩张的圆角矩形，边缘 alpha≈intensity*0.5，
/// 随距离按 exp(-(d/spread)^exponent) 衰减（sponsor hover 的 16px 辉光也用这个）。
#[allow(clippy::too_many_arguments)]
fn accent_glow_rings(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: u8,
    bg: Color32,
    accent: Color32,
    intensity: f32,
    spread: f32,
    exponent: f32,
    steps: i32,
) {
    for step in (1..=steps).rev() {
        let distance = step as f32;
        let falloff = (-(distance / spread).powf(exponent)).exp();
        let alpha = (intensity * 0.5 * falloff * 255.0).max(1.0) as u8;
        painter.rect_filled(
            rect.expand(distance),
            CornerRadius::same((radius as f32 + distance) as u8),
            theme::blend(bg, accent, alpha),
        );
    }
}

/// CSS filter: brightness(1.12)（检查更新按钮 hover 态）。
fn brighten(color: Color32) -> Color32 {
    let scale = |value: u8| ((value as f32 * 1.12).min(255.0)) as u8;
    Color32::from_rgb(scale(color.r()), scale(color.g()), scale(color.b()))
}

/// 旧版 .secondary-btn：min-height 40、padding-inline 18、radius-md 8、1px var(--border-subtle)、
/// background var(--bg-tertiary)；无 hover 规则，disabled 时 opacity 0.55。
fn outline_button(ui: &mut Ui, p: &Palette, text: &str, width: f32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).font(theme::bold(13.0)).color(p.text))
            .fill(p.elevated)
            .stroke(Stroke::new(1.0, p.border_subtle))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(width, 40.0)),
    )
}

/// 紧凑按钮（旧版「刷新模型」等小按钮约 26-28px 高）。
/// 旧版 .inline-action-btn（「刷新模型」「添加 Key」等）：min-height 26、padding 0 10、
/// radius-sm 5、1px var(--border-subtle)、bg var(--bg-tertiary)、font 12/650。
fn small_button(ui: &mut Ui, p: &Palette, text: &str, width: f32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).font(theme::bold(12.0)).color(p.text))
            .fill(p.elevated)
            .stroke(Stroke::new(1.0, p.border_subtle))
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(width, 26.0)),
    )
}

fn outline_danger_button(ui: &mut Ui, p: &Palette, text: &str, width: f32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).font(theme::bold(13.0)).color(p.error))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, theme::tint(p.error, 150)))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(width, 40.0)),
    )
}

/// 旧版开关：整块是有边框的圆角按钮（40px 高），左侧轨道 + 右侧标签。
fn toggle(ui: &mut Ui, p: &Palette, enabled: &mut bool, label: &str) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(180.0, 40.0), Sense::click());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(8), p.card);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    let track = egui::Rect::from_min_size(
        rect.left_center() + Vec2::new(14.0, -9.0),
        Vec2::new(34.0, 18.0),
    );
    ui.painter().rect_filled(
        track,
        CornerRadius::same(255),
        if *enabled {
            theme::blend(p.card, p.accent, 90)
        } else {
            p.elevated
        },
    );
    let knob_x = if *enabled {
        track.right() - 9.0
    } else {
        track.left() + 9.0
    };
    ui.painter().circle_filled(
        egui::pos2(knob_x, track.center().y),
        7.0,
        if *enabled {
            Color32::WHITE
        } else {
            p.text_tertiary
        },
    );
    ui.painter().text(
        rect.left_center() + Vec2::new(62.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        theme::bold(13.0),
        p.text,
    );
    if response.clicked() {
        *enabled = !*enabled;
    }
}

fn labeled_input(ui: &mut Ui, p: &Palette, label: &str, value: &mut String, width: f32) {
    ui.vertical(|ui| {
        ui.label(
            RichText::new(label)
                .font(theme::bold(11.0))
                .color(p.text_secondary),
        );
        ui.add_space(5.0);
        input_box(ui, p, value, width);
    });
}

fn base_url_input(ui: &mut Ui, p: &Palette, value: &mut String) {
    let id = ui.make_persistent_id("rp-ai-base-url");
    let focused = ui.memory(|memory| memory.has_focus(id));
    let border = if focused {
        p.accent
    } else if ui.visuals().dark_mode {
        p.border
    } else {
        Color32::from_rgb(0xd2, 0xd2, 0xd7)
    };
    ui.add(
        TextEdit::singleline(value)
            .id(id)
            .desired_width(ui.available_width())
            .min_size(Vec2::new(0.0, 40.0))
            .align(egui::Align2::LEFT_CENTER)
            .font(theme::bold(13.0))
            .text_color(p.text)
            .frame(
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin {
                        left: 12,
                        right: 12,
                        top: 0,
                        bottom: 4,
                    }),
            ),
    );
}

fn input_box(ui: &mut Ui, p: &Palette, value: &mut String, width: f32) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 11))
        .show(ui, |ui| {
            ui.add(
                TextEdit::singleline(value)
                    .desired_width(width)
                    .font(theme::bold(13.0))
                    .text_color(p.text)
                    .margin(Margin::ZERO),
            );
        });
}

/// 旧版 formatLocalAiProviderApiKeyLabel 的等价实现：备注 + 掩码 Key（无明文）。
fn key_label(key: &AiProviderKey) -> String {
    let masked = key.api_key_masked.replace("...", "****");
    let name = key.name.trim();
    if name.is_empty() {
        return masked;
    }
    if !key.api_key_masked.is_empty() && name.contains(&key.api_key_masked) {
        return name.replace(&key.api_key_masked, &masked);
    }
    if !masked.is_empty() && name.contains(&masked) {
        return name.to_owned();
    }
    if masked.is_empty() {
        name.to_owned()
    } else {
        format!("{name} · {masked}")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// 反馈发送门槛与旧版一致：trim 后 <3 字符禁用（含空串/仅空格/2 字符），>=3 启用。
    #[test]
    fn feedback_submit_gate_matches_old_rule() {
        assert!(!feedback_can_submit(""));
        assert!(!feedback_can_submit("   "));
        assert!(!feedback_can_submit(" a "));
        assert!(!feedback_can_submit("ab"));
        assert!(feedback_can_submit("abc"));
        assert!(feedback_can_submit("  反馈内容  "));
        // 中文按字符计数（不是字节）。
        assert!(!feedback_can_submit("你好"));
        assert!(feedback_can_submit("你好啊"));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("rp-app-settings-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn sample_form() -> AiForm {
        let mut form = AiForm::from_settings(&AiProviderSettings::default_settings());
        form.enabled = true;
        form.provider_id = "custom-openai-compatible".to_owned();
        form.base_url = "http://127.0.0.1:8123/v1".to_owned();
        form.model = "mock-model".to_owned();
        form.api_key_input = "  sk-mock-1234567890  ".to_owned();
        form.web_search = false;
        form.deep_thinking = true;
        form
    }

    /// 表单 → 旧版 SaveAiProviderSettingsRequest 字段/价格归一化/新 Key 语义。
    #[test]
    fn ai_form_request_matches_old_contract() {
        let request = sample_form().to_save_request();
        assert!(request.enabled);
        assert_eq!(request.provider_id, "custom-openai-compatible");
        assert_eq!(request.base_url, "http://127.0.0.1:8123/v1");
        assert_eq!(request.model, "mock-model");
        assert_eq!(request.api_key.as_deref(), Some("sk-mock-1234567890"));
        assert!(request.save_api_key);
        assert!(!request.web_search_enabled);
        assert!(request.deep_thinking_enabled);
        // 用户指令：设置页不再写 pricing（删除成本配置块）。
        assert!(request.pricing.is_none());
        // JSON 字段名必须与旧后端 /api/v1/ai/settings 同形。
        let value = serde_json::to_value(&request).expect("json");
        for key in [
            "enabled",
            "providerId",
            "baseUrl",
            "model",
            "apiKey",
            "saveApiKey",
            "webSearchEnabled",
            "deepThinkingEnabled",
        ] {
            assert!(value.get(key).is_some(), "缺少字段 {key}");
        }
        // 字段在旧契约中可为 null；用户指令后不再写自定义价格。
        assert!(value
            .get("pricing")
            .map(|value| value.is_null())
            .unwrap_or(true));
        // 空 Key 输入时不携带 apiKey / saveApiKey=false。
        let mut empty = sample_form();
        empty.api_key_input = "   ".to_owned();
        let request = empty.to_save_request();
        assert!(request.api_key.is_none());
        assert!(!request.save_api_key);
    }

    /// 隔离数据目录里保存 Provider 配置 + 多 Key，重开 store 等价重启恢复；
    /// 公开视图只给掩码，明文 Key 只在解析后的 RunnableProvider 内存里。
    #[test]
    fn provider_config_restart_and_key_masking() {
        let dir = temp_dir("provider");
        let store = AiProviderStore::default_in(&dir);
        let saved = store
            .save_settings(&sample_form().to_save_request())
            .expect("save settings");
        assert!(saved.enabled);
        assert!(saved.api_key_saved);
        let masked = saved.api_key_masked.clone().expect("masked");
        assert_eq!(masked, "sk-****7890");
        assert!(!masked.contains("mock-1234567890"), "公开视图不能回显明文");
        assert!(saved.api_key_id.is_none());

        let key = store
            .save_key(&SaveAiProviderKeyRequest {
                provider_id: saved.provider_id.clone(),
                base_url: saved.base_url.clone(),
                name: "mock".to_owned(),
                api_key: "sk-mock-key-0001".to_owned(),
            })
            .expect("save key");
        assert_eq!(key.api_key_masked, "sk-****0001");
        assert!(key.api_key_masked.find("mock-key").is_none());

        // 模拟重启：同一目录重新构造 store，设置与 Key 都在。
        let restarted = AiProviderStore::default_in(&dir);
        let settings = restarted.get_settings();
        assert!(settings.enabled);
        assert_eq!(settings.provider_id, "custom-openai-compatible");
        assert_eq!(settings.base_url, "http://127.0.0.1:8123/v1");
        assert_eq!(settings.model, "mock-model");
        assert!(settings.pricing.is_none(), "新版不写 pricing");
        let keys = restarted.list_keys(&settings.provider_id, &settings.base_url);
        assert_eq!(keys.len(), 1);
        assert_eq!(key_label(&keys[0]), "mock · sk-****0001");

        // 旧版“未配置”语义：Key 未选中时 resolve_runnable 仍可解析已保存 Key（旧行为）。
        let runnable = restarted.resolve_runnable().expect("runnable");
        assert_eq!(runnable.api_key, "sk-mock-1234567890");
        assert_eq!(runnable.model, "mock-model");

        restarted.delete_key(&key.id).expect("delete key");
        assert!(restarted
            .list_keys(&settings.provider_id, &settings.base_url)
            .is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 更新检查结果文案覆盖旧版三种结果（可用/最新/失败）。
    #[test]
    fn update_result_text_matches_old_outcomes() {
        let base = rp_business::update::UpdateCheckOutcome {
            configured: false,
            current_version: PRODUCT_VERSION.to_owned(),
            remote_version: None,
            update: None,
            stale: false,
            sources_tried: 0,
            errors: Vec::new(),
            checked_at_ms: 0,
        };
        assert!(update_result_text(&base).contains("未配置更新源"));
        let latest = rp_business::update::UpdateCheckOutcome {
            configured: true,
            remote_version: Some("1.6.2".to_owned()),
            ..base.clone()
        };
        assert!(update_result_text(&latest).contains("已是最新版本"));
        let failed = rp_business::update::UpdateCheckOutcome {
            configured: true,
            errors: vec!["manifest 404".to_owned()],
            sources_tried: 1,
            ..base
        };
        let text = update_result_text(&failed);
        assert!(text.contains("检查失败") && text.contains("manifest 404"));
    }

    /// 服务商错误文案：未配置映射中文（旧前端本地化），其他保留错误信息。
    #[test]
    fn ai_error_messages_are_localized() {
        assert_eq!(
            ai_error_text(&AiError::NotConfigured),
            "请先在设置里配置 AI 服务商和 API Key。"
        );
        assert!(ai_error_text(&AiError::InvalidConfig("baseUrl".to_owned())).contains("baseUrl"));
    }

    /// 默认战绩模式选项与旧版 QUEUE_ID 一致（全部/420/440/430/450/2400）。
    #[test]
    fn default_queue_modes_match_old_ids() {
        let ids: Vec<u32> = DEFAULT_QUEUE_MODES.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec![0, 420, 440, 430, 450, 2400]);
        assert_eq!(settings_store::queue_mode_label(420), "单双排");
        assert_eq!(settings_store::queue_mode_label(9999), "全部");
    }

    /// Provider 表单 ↔ 工位3 客户端联调：起 rp-business 本地 mock 服务，走设置页同一套
    /// 保存配置 → 测试连接 → 刷新模型，请求应真实打到 /v1/chat/completions 与 /v1/models。
    ///
    /// 稳定性：Windows 上偶发 WSAECONNRESET(10054)（mock 服务端口/连接回收的瞬态错误），
    /// 这里用独立 mock 实例 + 串行 + 最多 3 次重试（每次新建实例/临时目录），避免并发测试闪断。
    #[test]
    fn provider_test_connection_against_local_mock_server() {
        let mut last_error = String::new();
        for attempt in 1..=3 {
            match provider_mock_roundtrip_once() {
                Ok(()) => return,
                Err(error) => {
                    last_error = format!("第 {attempt} 次: {error}");
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
        }
        panic!("Provider mock 联调 3 次均失败: {last_error}");
    }

    fn provider_mock_roundtrip_once() -> Result<(), String> {
        let server = rp_business::ai::mock_server::MockServer::spawn(
            rp_business::ai::mock_server::MockServerConfig {
                port: 0,
                require_auth: true,
                ..Default::default()
            },
        )
        .map_err(|error| format!("spawn mock server: {error}"))?;
        let dir = temp_dir("provider-mock");
        let store = AiProviderStore::default_in(&dir);
        let mut form = sample_form();
        form.provider_id = "custom-openai-compatible".to_owned();
        form.base_url = format!("{}/v1", server.base_url());
        form.model = "mock-model".to_owned();
        store
            .save_settings(&form.to_save_request())
            .map_err(|error| format!("save settings: {error}"))?;
        let tested = rp_business::ai::test_provider(
            rp_business::http::UreqTransport::new(),
            &store,
            &form.to_test_request(),
        );
        if !tested.configured {
            std::fs::remove_dir_all(&dir).ok();
            return Err(format!("test_provider: {}", tested.message));
        }
        let models = rp_business::ai::list_models(
            rp_business::http::UreqTransport::new(),
            &store,
            &form.to_models_request(),
        )
        .map_err(|error| format!("list_models: {error}"))?;
        if !models.models.iter().any(|model| model == "mock-model") {
            std::fs::remove_dir_all(&dir).ok();
            return Err(format!("模型列表缺少 mock-model: {:?}", models.models));
        }
        let paths: Vec<String> = server
            .requests()
            .into_iter()
            .map(|record| record.path)
            .collect();
        std::fs::remove_dir_all(&dir).ok();
        if !paths
            .iter()
            .any(|path| path.contains("/v1/chat/completions"))
        {
            return Err(format!("未收到 chat 请求: {paths:?}"));
        }
        if !paths.iter().any(|path| path.contains("/v1/models")) {
            return Err(format!("未收到 models 请求: {paths:?}"));
        }
        Ok(())
    }

    /// 验收钩子：等价点「保存」写 settings.match.defaultQueueMode（无 UI 输入）。
    #[test]
    fn acceptance_save_default_queue_mode_writes_old_key() {
        let mut state = SettingsUiState::default();
        let dir = temp_dir("acceptance-save");
        let path = dir.join("user-store").join("rankpeek-user-store.json");
        // 让状态使用隔离 store：直接构造内部字段（同模块测试可访问私有字段）。
        state.store = SettingsStore::at(&path);
        state.acceptance_save_default_queue_mode(420).expect("save");
        let saved = SettingsStore::at(&path).load_app();
        assert_eq!(saved.default_queue_mode, 420);
        state
            .acceptance_save_default_queue_mode(9999)
            .expect("save fallback");
        assert_eq!(SettingsStore::at(&path).load_app().default_queue_mode, 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
