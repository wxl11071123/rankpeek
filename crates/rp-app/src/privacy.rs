//! 隐私模式（掩码昵称）——按旧版 RP 1.6.1 行为实现。
//!
//! 旧版实现（src/renderer/utils/privacyMode.ts）：
//! - 开关存在渲染进程 localStorage：key = rankpeek.privacyMode，值 "1" 表示开启；默认关闭；
//! - 开启后所有召唤师名显示替换为 召唤师_XXXX，其中 XXXX 由 JS 32 位整数哈希
//!   （h = (h << 5) - h + charCode，按 UTF-16 code unit 累加，|0 截断，取绝对值后
//!   转 36 进制、截前 4 位、转大写）得到：
//!   - 有 puuid：哈希 puuid；
//!   - 没有 puuid 但名字带 #：哈希 # 前的 gameName；
//!   - 否则哈希整个显示名。
//!
//! 新版没有渲染进程 localStorage，等价语义：开关持久化到新版 user-store
//! settings.privacy.mode（见 crate::settings_store），本模块只提供纯函数与开关值，
//! 由战绩/查询/AI 分析等页面在渲染名字时调用 mask_summoner_name。
//!
//! 注意：旧版 1.6.1 设置页没有隐私模式入口（只有上面的 localStorage 开关与各页面脱敏），
//! 所以设置页保持不新增入口；接线由各名字展示页负责。

/// 旧版 localStorage 键（文档与兼容排查用；新版持久化在 user-store）。
pub const LEGACY_STORAGE_KEY: &str = "rankpeek.privacyMode";

/// 掩码前缀（旧版写死）。
pub const MASK_PREFIX: &str = "召唤师_";

/// 隐私模式开关（持久化结构，serde 与 user-store settings.privacy 对应；默认关闭）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PrivacySettings {
    /// 是否启用掩码昵称。
    pub mode: bool,
}

impl PrivacySettings {
    /// 是否启用。
    pub fn enabled(self) -> bool {
        self.mode
    }
}

/// 旧版 JS 32 位哈希：按 UTF-16 code unit 累加。
///
/// 与旧版逐位一致（含非 BMP 字符的代理对遍历顺序）；返回值是 36 进制、最多 4 位、大写。
pub fn js_hash_36(input: &str) -> String {
    let mut hash: i32 = 0;
    for unit in input.encode_utf16() {
        // JS: hash = ((hash << 5) - hash) + charCode；其中 charCode 是 0..=65535。
        hash = hash
            .wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(unit as i32);
    }
    // JS 的 hash |= 0 在 i32 语义下恒为自身；Math.abs(-2147483648) 是 2147483648。
    let abs = (hash as i64).unsigned_abs();
    base36_upper(abs, 4)
}

fn base36_upper(mut value: u64, max_chars: usize) -> String {
    const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    if value == 0 {
        return "0".to_string();
    }
    // 先生成完整的最低位在前表示，反转后截前 max_chars 位（等价 JS 的
    // Math.abs(hash).toString(36).slice(0, 4)）。
    let mut digits = Vec::new();
    while value > 0 {
        digits.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    digits.reverse();
    digits.truncate(max_chars);
    String::from_utf8(digits).expect("base36 ascii")
}

/// 按旧版规则计算某个显示名的掩码（不考虑开关）。
///
/// - display_name 为空：原样返回（旧版对空名不做处理）；
/// - 有 puuid：哈希 puuid；
/// - 名字含 #：哈希 # 前的 gameName；
/// - 否则哈希整个显示名。
pub fn mask_name(display_name: &str, puuid: Option<&str>) -> String {
    if display_name.is_empty() {
        return display_name.to_string();
    }
    let source = if let Some(puuid) = puuid.filter(|value| !value.is_empty()) {
        puuid
    } else if let Some((game_name, _)) = display_name.split_once('#') {
        game_name
    } else {
        display_name
    };
    format!("{MASK_PREFIX}{}", js_hash_36(source))
}

/// 隐私模式开启时脱敏，否则原样返回（供各页面渲染名字时直接调用）。
pub fn mask_summoner_name(display_name: &str, puuid: Option<&str>, enabled: bool) -> String {
    if !enabled {
        return display_name.to_string();
    }
    mask_name(display_name, puuid)
}

/// 全局隐私模式开关（新版无渲染进程 localStorage；开关来自 user-store settings.privacy.mode，
/// 只在启动时读取一次——旧版设置页也没有隐私入口，运行中不会改变）。
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 启动时安装隐私模式（app.rs 在加载 user-store 后调用一次）。
pub fn install(enabled: bool) {
    ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// 当前是否开启隐私模式。
pub fn enabled() -> bool {
    ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

/// 展示名前先脱敏（供各展示点直接调用，省略开关参数）。
pub fn mask_display(display_name: &str, puuid: Option<&str>) -> String {
    mask_summoner_name(display_name, puuid, enabled())
}

/// 标题栏账号胶囊：开启隐私时只显示掩码（旧版 TitleBar 显示被 gameStore 掩码后的
/// summonerName，不带 #TAG）；关闭时显示“昵称#TAG”（tag 缺失时只显示昵称）。
pub fn title_name(game_name: &str, tag_line: &str, puuid: Option<&str>) -> String {
    if enabled() {
        return mask_name(game_name, puuid);
    }
    let tag_line = tag_line.trim();
    if tag_line.is_empty() {
        game_name.to_owned()
    } else {
        format!("{game_name}#{tag_line}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 期望值由旧版 utils/privacyMode.ts 在 Node 24 下逐字跑出（同一组输入）。
    #[test]
    fn hash_and_mask_match_old_js_implementation() {
        let vectors = [
            ("Faker", Some("puuid-1234-abcdef"), "召唤师_UFR3"),
            ("Hide on bush#KR1", None, "召唤师_D0PL"),
            ("张三", None, "召唤师_GLWP"),
            ("玩家#1234", Some("abcdefghijklmnop"), "召唤师_YMN3"),
            ("A", Some("x"), "召唤师_3C"),
        ];
        for (name, puuid, expected) in vectors {
            assert_eq!(mask_name(name, puuid), expected, "输入 {name:?}/{puuid:?}");
        }
        // 空名不处理（旧版行为）。
        assert_eq!(mask_name("", Some("whatever")), "");
        // 无 puuid 且无 #：哈希整个名字。
        assert_eq!(
            mask_name("召唤师", None),
            format!("召唤师_{}", js_hash_36("召唤师"))
        );
    }

    #[test]
    fn toggle_and_legacy_storage_semantics() {
        assert!(!PrivacySettings::default().enabled(), "默认关闭");
        assert!(PrivacySettings { mode: true }.enabled());
        // 关闭时原样返回，不受掩码逻辑影响；开启后哈希 # 前的 gameName（Node 参考 149T）。
        assert_eq!(mask_summoner_name("Faker#KR1", None, false), "Faker#KR1");
        assert_eq!(mask_summoner_name("Faker#KR1", None, true), "召唤师_149T");
        assert_eq!(LEGACY_STORAGE_KEY, "rankpeek.privacyMode");
    }

    #[test]
    fn global_switch_and_title_name_helpers() {
        // 默认关闭（进程级静态）；用 install 切换后 mask_display/title_name 生效。
        install(false);
        assert_eq!(title_name("Faker", "KR1", Some("puuid")), "Faker#KR1");
        assert_eq!(mask_display("Faker#KR1", None), "Faker#KR1");
        install(true);
        assert_eq!(
            title_name("Faker", "KR1", Some("puuid-1234-abcdef")),
            "召唤师_UFR3"
        );
        assert_eq!(title_name("Hide on bush", "", None), "召唤师_D0PL");
        assert_eq!(mask_display("Faker#KR1", None), "召唤师_149T");
        install(false);
    }

    #[test]
    fn hash_handles_non_bmp_and_negative_wrap() {
        // 含 emoji（UTF-16 代理对）的输入不能 panic，且与逐 UTF-16 单元口径一致
        // （Node 参考：玩家🎮 → EZNO）。
        let masked = mask_name("玩家🎮#0001", None);
        assert_eq!(masked, "召唤师_EZNO");
        // 旧版 Math.abs(-2147483648) = 2147483648 → 36 进制截 4 位不会越界/panic。
        let _ = base36_upper(2147483648, 4);
    }
}
