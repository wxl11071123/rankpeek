//! Local Haidou recommendations and overlay preferences.
mod builds;
pub(crate) mod sea;
use super::Action;
use crate::theme::{self, Palette};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2,
};

pub struct HextechUiState {
    pub(crate) sea: sea::Sea,
    pub(crate) portrait: Option<(u32, egui::ColorImage)>,
    builds: builds::Selection,
    floating_open: bool,
    pub overlay_settings: HextechOverlaySettings,
    overlay_settings_source: OverlaySettingsSource,
    overlay_settings_warning: Option<String>,
}
impl HextechUiState {
    pub(crate) fn close_overlay_settings(&mut self) {
        self.floating_open = false;
    }
    pub fn load() -> Self {
        let loaded = load_overlay_settings();
        Self {
            sea: sea::Sea::initial(),
            portrait: None,
            builds: Default::default(),
            floating_open: false,
            overlay_settings: loaded.settings,
            overlay_settings_source: loaded.source,
            overlay_settings_warning: loaded.warning,
        }
    }
    fn persist_overlay_settings(&self) -> Result<(), String> {
        save_overlay_settings_file(&self.overlay_settings).map(|_| ())
    }
}
fn hextech_ui_dir() -> std::path::PathBuf {
    crate::settings_store::ui_data_root().join("hextech")
}

const HEXTECH_CAPTURE_ENV: &str = "RANKPEEK_HEXTECH_CAPTURE";
/// 悬浮窗设置文件名（与旧版一致，便于沿用旧配置）。
const OVERLAY_SETTINGS_FILE_NAME: &str = "hextech-overlay.json";

/// 悬浮窗设置（旧版 main/hextechOverlaySettings.ts 的三个开关）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HextechOverlaySettings {
    /// 进入对局时自动显示局内贴片。
    pub auto_open: bool,
    /// 进入选人时自动显示助手侧栏。
    pub champ_select_auto_open: bool,
    /// 局内识别（WGC 抓帧/OCR）总开关。
    pub capture_enabled: bool,
    /// 多屏环境下保护占满显示器的游戏窗口。
    pub cursor_guard: bool,
    pub weights: rp_recommend::Weights,
}

impl Default for HextechOverlaySettings {
    fn default() -> Self {
        // 旧版作者决策 D1=A1（2026-10-23）：两个显示开关都默认开启。
        Self {
            auto_open: true,
            champ_select_auto_open: true,
            capture_enabled: true,
            cursor_guard: true,
            weights: Default::default(),
        }
    }
}

/// 悬浮窗设置来源（写进界面提示，便于排查「为什么默认弹/不弹」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlaySettingsSource {
    /// 读到本机设置文件。
    UserData,
    /// 从来没有设置文件（新装用户）。
    #[default]
    Default,
    /// 找到过文件但内容坏掉（已备份并回落默认值）。
    Corrupt,
}

impl OverlaySettingsSource {
    fn label(self) -> &'static str {
        match self {
            Self::UserData => "本机设置",
            Self::Default => "默认值",
            Self::Corrupt => "损坏已备份，默认值兜底",
        }
    }
}

/// 读设置文件的结果（含缺字段迁移/损坏备份信息）。
pub struct OverlaySettingsLoad {
    /// 最终生效设置。
    pub settings: HextechOverlaySettings,
    /// 来源。
    pub source: OverlaySettingsSource,
    /// 是否发生过损坏备份。
    pub corrupt: bool,
    /// 需要展示给用户的告警。
    pub warning: Option<String>,
    /// 实际生效路径（默认值/损坏时为 None）。
    pub path: Option<std::path::PathBuf>,
}

fn overlay_settings_path() -> std::path::PathBuf {
    hextech_ui_dir().join(OVERLAY_SETTINGS_FILE_NAME)
}

fn capture_disabled_by_env() -> bool {
    std::env::var(HEXTECH_CAPTURE_ENV)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "off" | "0" | "false" | "no"
            )
        })
        .unwrap_or(false)
}

/// 生效的局内识别开关（env 优先，与旧版 main.ts 一致）。
pub fn effective_capture_enabled(settings: &HextechOverlaySettings) -> bool {
    settings.capture_enabled && !capture_disabled_by_env()
}

fn backup_corrupt_overlay_settings(path: &std::path::Path, reason: &str) -> OverlaySettingsLoad {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(OVERLAY_SETTINGS_FILE_NAME);
    let backup = path.with_file_name(format!("{file_name}.corrupt-{}", rp_core::now_unix_ms()));
    let backup_note = match std::fs::rename(path, &backup) {
        Ok(()) => format!("已备份到 {}", backup.display()),
        Err(error) => format!("备份失败：{error}"),
    };
    OverlaySettingsLoad {
        settings: HextechOverlaySettings::default(),
        source: OverlaySettingsSource::Corrupt,
        corrupt: true,
        warning: Some(format!(
            "悬浮窗设置损坏（{reason}），{backup_note}；已使用默认值"
        )),
        path: None,
    }
}

/// 解析设置文件；缺字段用默认值补齐（1.3.0 及以前只有 autoOpen，迁移时 champSelectAutoOpen 跟随它）。
fn load_overlay_settings_from(path: &std::path::Path) -> OverlaySettingsLoad {
    let defaults = HextechOverlaySettings::default();
    let Ok(text) = std::fs::read_to_string(path) else {
        return OverlaySettingsLoad {
            settings: defaults,
            source: OverlaySettingsSource::Default,
            corrupt: false,
            warning: None,
            path: None,
        };
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return backup_corrupt_overlay_settings(path, "不是合法 JSON");
    };
    let Some(object) = value.as_object() else {
        return backup_corrupt_overlay_settings(path, "根节点不是对象");
    };
    let mut missing = false;
    let mut invalid = false;
    let mut read_bool = |key: &str, fallback: bool| match object.get(key) {
        None => {
            missing = true;
            fallback
        }
        Some(value) => match value.as_bool() {
            Some(value) => value,
            None => {
                invalid = true;
                fallback
            }
        },
    };
    let auto_open = read_bool("autoOpen", defaults.auto_open);
    // 老版本没有 champSelectAutoOpen：跟随 autoOpen（true→true / false→false）。
    let champ_select_auto_open = read_bool("champSelectAutoOpen", auto_open);
    let capture_enabled = read_bool("captureEnabled", defaults.capture_enabled);
    let cursor_guard = if object.contains_key("cursorGuard") {
        read_bool("cursorGuard", defaults.cursor_guard)
    } else {
        defaults.cursor_guard
    };
    if invalid {
        return backup_corrupt_overlay_settings(path, "开关键不是布尔值");
    }
    OverlaySettingsLoad {
        settings: HextechOverlaySettings {
            auto_open,
            champ_select_auto_open,
            capture_enabled,
            cursor_guard,
            weights: object
                .get("weights")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
        },
        source: OverlaySettingsSource::UserData,
        corrupt: false,
        warning: missing.then(|| "设置文件缺字段，已按旧版迁移规则补齐".to_string()),
        path: Some(path.to_path_buf()),
    }
}

fn load_overlay_settings() -> OverlaySettingsLoad {
    load_overlay_settings_from(&overlay_settings_path())
}

fn save_overlay_settings_file(
    settings: &HextechOverlaySettings,
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(hextech_ui_dir())
        .map_err(|error| format!("创建设置目录失败：{error}"))?;
    let path = overlay_settings_path();
    let mut text = serde_json::to_string_pretty(settings)
        .map_err(|error| format!("序列化悬浮窗设置失败：{error}"))?;
    text.push('\n');
    std::fs::write(&path, text).map_err(|error| format!("写入悬浮窗设置失败：{error}"))?;
    Ok(path)
}

/// 英雄搜索别名（旧版 championSearchAliases.ts 的 CHAMPION_SEARCH_ALIASES_BY_ID，173 条）。
const CHAMPION_SEARCH_ALIASES: &[(u64, &[&str])] = &[
    (1, &[r#"安妮"#, r#"火女"#]),
    (2, &[r#"奥拉夫"#]),
    (3, &[r#"加里奥"#, r#"石像"#]),
    (4, &[r#"卡牌"#, r#"崔斯特"#]),
    (5, &[r#"赵信"#, r#"信爷"#]),
    (6, &[r#"螃蟹"#, r#"厄加特"#]),
    (7, &[r#"妖姬"#, r#"乐芙兰"#]),
    (8, &[r#"吸血鬼"#, r#"血鬼"#, r#"弗拉基米尔"#]),
    (9, &[r#"稻草人"#, r#"末日"#, r#"费德提克"#]),
    (10, &[r#"天使"#, r#"凯尔"#]),
    (11, &[r#"剑圣"#, r#"易大师"#, r#"易"#]),
    (12, &[r#"牛头"#, r#"老牛"#, r#"阿利斯塔"#]),
    (13, &[r#"瑞兹"#, r#"流浪"#, r#"光头"#]),
    (14, &[r#"塞恩"#, r#"亡灵"#]),
    (15, &[r#"轮子妈"#, r#"希维尔"#]),
    (16, &[r#"奶妈"#, r#"星妈"#, r#"索拉卡"#]),
    (17, &[r#"提莫"#]),
    (18, &[r#"小炮"#, r#"崔丝塔娜"#]),
    (19, &[r#"狼人"#, r#"沃里克"#]),
    (20, &[r#"努努"#, r#"雪人"#, r#"努努和威朗普"#]),
    (21, &[r#"女枪"#, r#"赏金"#, r#"厄运小姐"#, r#"MF"#]),
    (22, &[r#"寒冰"#, r#"艾希"#]),
    (23, &[r#"蛮王"#, r#"泰达米尔"#]),
    (24, &[r#"武器"#, r#"贾克斯"#]),
    (25, &[r#"莫甘娜"#]),
    (26, &[r#"时光"#, r#"时光老头"#, r#"基兰"#]),
    (27, &[r#"炼金"#, r#"辛吉德"#]),
    (28, &[r#"寡妇"#, r#"伊芙琳"#]),
    (29, &[r#"老鼠"#, r#"图奇"#]),
    (30, &[r#"死歌"#, r#"卡尔萨斯"#]),
    (31, &[r#"大虫子"#, r#"虫子"#, r#"科加斯"#]),
    (32, &[r#"木木"#, r#"阿木木"#]),
    (33, &[r#"龙龟"#, r#"拉莫斯"#]),
    (34, &[r#"冰鸟"#, r#"凤凰"#, r#"艾尼维亚"#]),
    (35, &[r#"小丑"#, r#"萨科"#]),
    (36, &[r#"蒙多"#, r#"医生"#]),
    (37, &[r#"琴女"#, r#"娑娜"#]),
    (38, &[r#"卡萨丁"#, r#"卡萨"#]),
    (39, &[r#"女刀"#, r#"刀妹"#, r#"艾瑞莉娅"#]),
    (40, &[r#"风女"#, r#"迦娜"#]),
    (41, &[r#"船长"#, r#"普朗克"#]),
    (42, &[r#"飞机"#, r#"库奇"#]),
    (43, &[r#"扇子妈"#, r#"卡尔玛"#]),
    (44, &[r#"宝石"#, r#"塔里克"#]),
    (45, &[r#"小法"#, r#"维迦"#]),
    (48, &[r#"巨魔"#, r#"特朗德尔"#]),
    (50, &[r#"乌鸦"#, r#"斯维因"#]),
    (51, &[r#"女警"#, r#"凯特琳"#]),
    (53, &[r#"机器人"#, r#"布里茨"#]),
    (54, &[r#"石头人"#, r#"石头"#, r#"墨菲特"#]),
    (55, &[r#"卡特"#, r#"卡特琳娜"#, r#"不祥"#]),
    (56, &[r#"梦魇"#, r#"魔腾"#]),
    (57, &[r#"大树"#, r#"树精"#, r#"茂凯"#]),
    (58, &[r#"鳄鱼"#, r#"雷克顿"#]),
    (59, &[r#"皇子"#, r#"嘉文"#, r#"嘉文四世"#]),
    (60, &[r#"蜘蛛"#, r#"蜘蛛女"#, r#"伊莉丝"#]),
    (61, &[r#"发条"#, r#"奥莉安娜"#]),
    (62, &[r#"猴子"#, r#"悟空"#]),
    (63, &[r#"火男"#, r#"布兰德"#]),
    (64, &[r#"盲僧"#, r#"瞎子"#, r#"李青"#]),
    (67, &[r#"VN"#, r#"薇恩"#, r#"暗夜"#]),
    (68, &[r#"兰博"#]),
    (69, &[r#"蛇女"#, r#"卡西奥佩娅"#]),
    (72, &[r#"蝎子"#, r#"斯卡纳"#, r#"水晶先锋"#]),
    (74, &[r#"大头"#, r#"黑默丁格"#]),
    (75, &[r#"狗头"#, r#"内瑟斯"#]),
    (76, &[r#"豹女"#, r#"奈德丽"#]),
    (77, &[r#"乌迪尔"#]),
    (78, &[r#"波比"#]),
    (79, &[r#"古拉加斯"#]),
    (80, &[r#"潘森"#]),
    (81, &[r#"EZ"#, r#"伊泽"#, r#"伊泽瑞尔"#, r#"小黄毛"#]),
    (82, &[r#"铁男"#, r#"莫德"#, r#"莫德凯撒"#]),
    (83, &[r#"掘墓"#, r#"约里克"#]),
    (84, &[r#"阿卡丽"#, r#"阿卡莉"#]),
    (85, &[r#"凯南"#, r#"电耗子"#]),
    (86, &[r#"盖伦"#, r#"大宝剑"#]),
    (89, &[r#"日女"#, r#"曙光"#, r#"蕾欧娜"#]),
    (90, &[r#"蚂蚱"#, r#"马尔扎哈"#, r#"玛尔扎哈"#]),
    (91, &[r#"男刀"#, r#"泰隆"#]),
    (92, &[r#"瑞文"#, r#"锐雯"#, r#"放逐"#]),
    (96, &[r#"大嘴"#, r#"克格莫"#]),
    (98, &[r#"慎"#, r#"腰子"#]),
    (99, &[r#"光辉"#, r#"拉克丝"#]),
    (101, &[r#"泽拉斯"#]),
    (102, &[r#"龙女"#, r#"希瓦娜"#]),
    (103, &[r#"狐狸"#, r#"阿狸"#, r#"九尾"#]),
    (104, &[r#"男枪"#, r#"格雷福斯"#]),
    (105, &[r#"小鱼人"#, r#"鱼人"#, r#"菲兹"#]),
    (106, &[r#"狗熊"#, r#"熊"#, r#"沃利贝尔"#]),
    (107, &[r#"狮子狗"#, r#"雷恩加尔"#]),
    (110, &[r#"维鲁斯"#, r#"韦鲁斯"#]),
    (111, &[r#"泰坦"#, r#"诺提勒斯"#]),
    (112, &[r#"维克托"#, r#"三只手"#]),
    (113, &[r#"猪妹"#, r#"瑟庄妮"#]),
    (114, &[r#"剑姬"#, r#"菲奥娜"#]),
    (115, &[r#"炸弹人"#, r#"吉格斯"#]),
    (117, &[r#"露露"#, r#"璐璐"#]),
    (119, &[r#"德莱文"#, r#"文森特"#]),
    (120, &[r#"人马"#, r#"赫卡里姆"#]),
    (121, &[r#"螳螂"#, r#"卡兹克"#]),
    (122, &[r#"诺手"#, r#"诺克"#, r#"德莱厄斯"#]),
    (126, &[r#"杰斯"#, r#"炮锤"#]),
    (127, &[r#"冰女"#, r#"丽桑卓"#]),
    (131, &[r#"皎月"#, r#"黛安娜"#]),
    (133, &[r#"奎因"#, r#"鸟人"#]),
    (134, &[r#"辛德拉"#, r#"球女"#]),
    (136, &[r#"龙王"#, r#"奥瑞利安索尔"#, r#"索尔"#]),
    (141, &[r#"凯隐"#]),
    (142, &[r#"佐伊"#]),
    (143, &[r#"婕拉"#]),
    (145, &[r#"卡莎"#]),
    (147, &[r#"萨勒芬妮"#, r#"歌姬"#, r#"萨勒芬"#]),
    (150, &[r#"纳尔"#]),
    (154, &[r#"扎克"#]),
    (157, &[r#"亚索"#, r#"风男"#, r#"快乐风男"#, r#"托儿索"#]),
    (161, &[r#"大眼"#, r#"维克兹"#]),
    (163, &[r#"塔莉垭"#]),
    (164, &[r#"卡蜜尔"#, r#"卡密尔"#]),
    (166, &[r#"阿克尚"#]),
    (200, &[r#"卑尔维斯"#, r#"女皇"#, r#"虚空女皇"#]),
    (201, &[r#"布隆"#]),
    (202, &[r#"烬"#]),
    (203, &[r#"千珏"#, r#"羊灵"#, r#"狼灵"#]),
    (221, &[r#"泽丽"#]),
    (222, &[r#"金克丝"#, r#"金克斯"#]),
    (223, &[r#"塔姆"#, r#"蛤蟆"#]),
    (233, &[r#"贝蕾亚"#]),
    (234, &[r#"佛耶戈"#, r#"破败王"#]),
    (235, &[r#"赛娜"#]),
    (236, &[r#"卢锡安"#, r#"奥巴马"#]),
    (238, &[r#"劫"#, r#"火影"#]),
    (240, &[r#"克烈"#]),
    (245, &[r#"艾克"#]),
    (246, &[r#"奇亚娜"#, r#"琪亚娜"#]),
    (254, &[r#"蔚"#]),
    (266, &[r#"剑魔"#, r#"亚托克斯"#]),
    (267, &[r#"娜美"#, r#"鲛姬"#]),
    (268, &[r#"沙皇"#, r#"黄鸡"#, r#"阿兹尔"#]),
    (350, &[r#"猫咪"#, r#"悠米"#, r#"猫"#]),
    (360, &[r#"莎弥拉"#, r#"沙弥拉"#]),
    (412, &[r#"锤石"#]),
    (420, &[r#"俄洛伊"#, r#"触手妈"#]),
    (421, &[r#"挖掘机"#, r#"雷克塞"#]),
    (427, &[r#"翠神"#, r#"艾翁"#]),
    (429, &[r#"滑板鞋"#, r#"卡莉丝塔"#]),
    (432, &[r#"巴德"#]),
    (497, &[r#"洛"#]),
    (498, &[r#"霞"#]),
    (516, &[r#"奥恩"#, r#"山羊"#]),
    (517, &[r#"塞拉斯"#, r#"偷男"#]),
    (518, &[r#"妮蔻"#]),
    (
        523,
        &[r#"厄斐琉斯"#, r#"月男"#, r#"残月"#, r#"吴E凡"#, r#"吴亦凡"#],
    ),
    (526, &[r#"芮尔"#]),
    (555, &[r#"派克"#]),
    (711, &[r#"薇古丝"#, r#"愁云"#]),
    (777, &[r#"永恩"#]),
    (799, &[r#"安蓓萨"#, r#"狼母"#]),
    (800, &[r#"梅尔"#]),
    (804, &[r#"芸阿娜"#, r#"尤娜拉"#]),
    (805, &[r#"洛克"#, r#"灰烬驱魔人"#, r#"Locke"#]),
    (875, &[r#"瑟提"#, r#"劲夫"#]),
    (876, &[r#"莉莉娅"#, r#"小鹿"#]),
    (887, &[r#"格温"#]),
    (
        888,
        &[r#"烈娜塔"#, r#"炼金男爵"#, r#"格拉斯克"#, r#"戈拉斯克"#],
    ),
    (893, &[r#"阿萝拉"#, r#"极光"#, r#"兔子"#]),
    (895, &[r#"尼菈"#]),
    (897, &[r#"奎桑提"#]),
    (901, &[r#"小火龙"#, r#"斯莫德"#, r#"炽炎雏龙"#]),
    (902, &[r#"米利欧"#, r#"明烛"#]),
    (904, &[r#"亚恒"#, r#"不落魔锋"#]),
    (910, &[r#"彗"#, r#"绘"#, r#"画家"#]),
    (950, &[r#"纳亚菲利"#, r#"百裂冥犬"#]),
];

fn champion_search_aliases(champion_id: u64) -> &'static [&'static str] {
    CHAMPION_SEARCH_ALIASES
        .iter()
        .find(|(id, _)| *id == champion_id)
        .map(|(_, aliases)| *aliases)
        .unwrap_or(&[])
}

/// 英雄搜索：常用名/称号/别名/id 任一包含关键词（旧版 championOptionMatchesSearch 同口径）。
fn champion_matches_search(champion_id: u64, keyword: &str) -> bool {
    let keyword = keyword.trim().to_lowercase();
    if keyword.is_empty() {
        return true;
    }
    if crate::champions::display_name(champion_id)
        .to_lowercase()
        .contains(&keyword)
    {
        return true;
    }
    if crate::champions::title(champion_id)
        .map(|title| title.to_lowercase().contains(&keyword))
        .unwrap_or(false)
    {
        return true;
    }
    if champion_id.to_string().contains(&keyword) {
        return true;
    }
    champion_search_aliases(champion_id)
        .iter()
        .any(|alias| alias.to_lowercase().contains(&keyword))
}

pub fn render(ctx: &mut super::PageCtx<'_>) -> Vec<Action> {
    let mut actions = vec![];
    let ui = &mut *ctx.ui;
    let state = &mut *ctx.hextech;
    let p = ctx.p;
    ui.spacing_mut().item_spacing.y = 12.;
    let width = ui.available_width().min(1180.);
    ui.allocate_ui_with_layout(Vec2::new(width, 0.), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        tabs(ui, p, state);
        if state.floating_open {
            floating_row(ui, p, state, &mut actions);
        }
        if state.sea.active {
            state.sea.show(
                ui,
                p,
                ctx.snapshot,
                ctx.avatar,
                state.portrait.as_ref(),
                &mut actions,
            );
            return;
        }
        builds::show(
            ui,
            p,
            &mut state.builds,
            ctx.assets_cache,
            ctx.catalog,
            state.overlay_settings.weights,
        );
    });
    actions
}
fn floating_row(ui: &mut Ui, p: &Palette, state: &mut HextechUiState, actions: &mut Vec<Action>) {
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 10));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(18.0);
        let mut save_requested = false;
        if overlay_switch_row(
            ui,
            p,
            "进入对局自动显示贴片",
            &mut state.overlay_settings.auto_open,
            true,
        ) {
            save_requested = true;
        }
        if overlay_switch_row(
            ui,
            p,
            "BP 时自动弹出（选人侧栏）",
            &mut state.overlay_settings.champ_select_auto_open,
            true,
        ) {
            save_requested = true;
        }
        let capture_env_off = capture_disabled_by_env();
        let capture_label = if capture_env_off {
            "局内识别（抓屏/OCR，环境变量已关闭）"
        } else {
            "局内识别（抓屏/OCR）"
        };
        if overlay_switch_row(
            ui,
            p,
            capture_label,
            &mut state.overlay_settings.capture_enabled,
            !capture_env_off,
        ) {
            save_requested = true;
        }
        save_requested |= overlay_switch_row(
            ui,
            p,
            "多屏鼠标保护（所有对局）",
            &mut state.overlay_settings.cursor_guard,
            true,
        );
        ui.label(
            RichText::new("游戏占满一块屏幕时生效。切屏自动解除，F9 切换本局保护。")
                .font(theme::font(11.))
                .color(p.text_secondary),
        );
        for (text, w) in [
            (
                "海克斯胜率权重",
                &mut state.overlay_settings.weights.augment,
            ),
            ("成装胜率权重", &mut state.overlay_settings.weights.item),
        ] {
            ui.horizontal(|ui| {
                ui.label(text);
                ui.label("出场率");
                let r = ui.add(egui::Slider::new(w, 0..=100).suffix("%"));
                ui.label("胜率");
                save_requested |= r.drag_stopped() || (r.changed() && !r.dragged());
            });
        }
        if save_requested {
            match state.persist_overlay_settings() {
                Ok(()) => actions.push(Action::ShowToast("推荐与悬浮窗设置已保存".to_owned())),
                Err(error) => actions.push(Action::ShowToast(format!(
                    "推荐与悬浮窗设置保存失败：{error}"
                ))),
            }
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "设置来源：{}",
                    state.overlay_settings_source.label()
                ))
                .font(theme::font(10.0))
                .color(p.text_tertiary),
            );
        });
        if let Some(warning) = state.overlay_settings_warning.as_ref() {
            ui.label(
                RichText::new(warning)
                    .font(theme::font(10.0))
                    .color(p.warning),
            );
        }
        for hint in [
            "⚠ 游戏必须用「无边框」或「窗口」模式（客户端 设置 → 游戏 → 视频 → 窗口模式）。",
            "⚠ 游戏请放在主显示器上：局内悬浮窗和识别区域按主显示器定位，副屏会错位。",
            "局内 TAB / F6 快捷键需要以管理员身份运行 RankPeek。",
        ] {
            ui.label(
                RichText::new(hint)
                    .font(theme::font(10.0))
                    .color(p.text_tertiary),
            );
        }
    });
}

/// 自绘开关行（旧版 hextech-switch 的等价物）；返回是否被切换。
fn overlay_switch_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    value: &mut bool,
    enabled: bool,
) -> bool {
    let mut changed = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .font(theme::font(12.0))
                .color(if enabled {
                    p.text_secondary
                } else {
                    p.text_tertiary
                }),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (rect, response) = ui.allocate_exact_size(
                Vec2::new(36.0, 20.0),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let track = if *value { p.accent } else { p.elevated };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(10), track);
            let knob_x = if *value {
                rect.right() - 10.0
            } else {
                rect.left() + 10.0
            };
            ui.painter()
                .circle_filled(egui::pos2(knob_x, rect.center().y), 7.0, Color32::WHITE);
            if enabled && response.clicked() {
                *value = !*value;
                changed = true;
            }
            if !enabled {
                ui.label(
                    RichText::new("环境变量覆盖")
                        .font(theme::font(10.0))
                        .color(p.text_tertiary),
                );
            }
        });
    });
    changed
}

fn tabs(ui: &mut Ui, p: &Palette, state: &mut HextechUiState) {
    egui::Frame::new()
        .fill(p.card)
        .corner_radius(14)
        .inner_margin(Margin::symmetric(18, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("海斗").font(theme::black(25.0)).color(p.text));
                ui.add_space(10.);
                for (v, t) in [(false, "英雄攻略"), (true, "数据分析")] {
                    if ui
                        .add(theme::ghost_button(t, p, state.sea.active == v))
                        .clicked()
                    {
                        state.sea.active = v;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(theme::ghost_button(
                            "推荐与悬浮窗设置",
                            p,
                            state.floating_open,
                        ))
                        .clicked()
                    {
                        state.floating_open = !state.floating_open;
                    }
                    if !state.sea.active && ui.available_width() > 225. {
                        ui.label(
                            RichText::new(builds::source())
                                .color(p.text_secondary)
                                .font(theme::font(12.)),
                        );
                    }
                });
            });
        });
}
fn rarity_tint(rarity: Option<u8>, p: &Palette) -> Color32 {
    rarity
        .and_then(rp_overlay::ui::augment_rarity_tint)
        .unwrap_or(p.elevated)
}

fn rarity_label(rarity: Option<u8>) -> &'static str {
    match rarity {
        Some(0) => "白银",
        Some(1) => "黄金",
        Some(2) => "棱彩",
        _ => "",
    }
}

#[cfg(test)]
mod overlay_settings_tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rp-hextech-overlay-{}-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms(),
            unique
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join(name)
    }

    #[test]
    fn missing_file_uses_defaults() {
        let path = temp_path("hextech-overlay.json");
        let loaded = load_overlay_settings_from(&path);
        assert_eq!(loaded.settings, HextechOverlaySettings::default());
        assert_eq!(loaded.source, OverlaySettingsSource::Default);
        assert!(!loaded.corrupt);
        assert!(loaded.path.is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn legacy_auto_open_migrates_to_champ_select() {
        let path = temp_path("hextech-overlay.json");
        std::fs::write(&path, r#"{"autoOpen":false}"#).expect("write");
        let loaded = load_overlay_settings_from(&path);
        assert_eq!(loaded.source, OverlaySettingsSource::UserData);
        assert!(!loaded.settings.auto_open, "autoOpen 保留");
        assert!(
            !loaded.settings.champ_select_auto_open,
            "1.3.0 老文件：champSelectAutoOpen 跟随 autoOpen"
        );
        assert!(
            loaded.settings.capture_enabled,
            "缺 captureEnabled 默认开启"
        );
        assert!(loaded.settings.cursor_guard);
        assert!(loaded.warning.is_some(), "缺字段应提示迁移");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_json_backs_up_and_falls_back_to_defaults() {
        let path = temp_path("hextech-overlay.json");
        std::fs::write(&path, "not-a-json").expect("write");
        let loaded = load_overlay_settings_from(&path);
        assert!(loaded.corrupt);
        assert_eq!(loaded.source, OverlaySettingsSource::Corrupt);
        assert_eq!(loaded.settings, HextechOverlaySettings::default());
        assert!(!path.exists(), "损坏文件应被移走备份");
        let backups: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1, "应生成一个 .corrupt-* 备份");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn non_boolean_switch_is_treated_as_corrupt() {
        let path = temp_path("hextech-overlay.json");
        std::fs::write(&path, r#"{"autoOpen":"true"}"#).expect("write");
        let loaded = load_overlay_settings_from(&path);
        assert!(
            loaded.corrupt,
            "非布尔值按损坏处理（旧版 invalidKeys 规则）"
        );
        assert_eq!(loaded.settings, HextechOverlaySettings::default());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn settings_roundtrip_via_json() {
        let settings = HextechOverlaySettings {
            auto_open: false,
            champ_select_auto_open: true,
            capture_enabled: false,
            cursor_guard: false,
            weights: Default::default(),
        };
        let text = serde_json::to_string(&settings).expect("serialize");
        let path = temp_path("hextech-overlay.json");
        std::fs::write(&path, text).expect("write");
        let loaded = load_overlay_settings_from(&path);
        assert_eq!(loaded.settings, settings);
        assert_eq!(loaded.source, OverlaySettingsSource::UserData);
        assert!(loaded.warning.is_none(), "字段齐全不应提示迁移");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}

#[cfg(test)]
mod table_detail_tests {
    use super::*;

    #[test]
    fn champion_search_matches_name_title_alias_and_id() {
        assert!(champion_matches_search(1, "安妮"));
        assert!(champion_matches_search(1, "火女"), "旧版外号 火女 -> 安妮");
        assert!(champion_matches_search(157, "亚索"));
        assert!(champion_matches_search(157, "疾风剑豪"), "称号也可搜");
        assert!(champion_matches_search(1, "1"));
        assert!(!champion_matches_search(1, "不存在的英雄"));
    }
}
