//! 命令行参数（验收/自动化脚本用）。
//!
//! 所有参数都有对应快捷键，命令行主要用于无人值守验收（截图/压测/日志）。

use std::path::PathBuf;

use crate::error::{OverlayError, Result};
use crate::state::OverlayState;
use crate::window::PhysicalRect;

/// 解析后的命令行参数。
#[derive(Debug, Clone)]
pub struct CliOptions {
    /// 初始 base 状态。
    pub state: OverlayState,
    /// `--show`：显式要求启动即显示（等价于 state=ingame3 + auto_visible）。
    pub show: bool,
    /// `--demo`：自动轮播 5 个状态（截图用）。
    pub demo: bool,
    /// `--phase-demo`：用 Mock 的 LCU 阶段序列驱动 overlay（验证进局/退局/断开自动隐藏）。
    pub phase_demo: bool,
    /// `--interactive`：初始可交互（默认点透）。
    pub interactive: bool,
    /// `--pinned`：初始常驻。
    pub pinned: bool,
    /// `--tab-disabled`：关闭 TAB 行为（全局开关初值）。
    pub tab_disabled: bool,
    /// `--no-auto-show`：局内不自动显示（需 TAB 或常驻）。
    pub no_auto_show: bool,
    /// `--no-hotkeys`：不启动全局热键轮询（无人值守压测用）。
    pub no_hotkeys: bool,
    /// `--force-tab`：模拟 TAB 按住（无真实键盘时的验收钩子）。
    pub force_tab: bool,
    /// `--seconds S`：启动 S 秒后自动退出。
    pub seconds: Option<f64>,
    /// `--hold-ms N`：压测/报告结束后再保持 N 毫秒退出（便于外部采样）。
    pub hold_ms: Option<u64>,
    /// `--stress-show-hide N`：执行 N 次 show/hide 并输出句柄对比报告。
    pub stress_show_hide: Option<u32>,
    /// `--rect x,y,w,h`：固定窗口矩形（物理像素）。
    pub rect: Option<PhysicalRect>,
    /// `--log PATH`：事件日志文件（同时输出到 stdout）。
    pub log: Option<PathBuf>,
    /// 窗口标题（默认 RankPeekOverlay）。
    pub title: String,
    /// `--hit-test x,y`：独立探针模式，打印该屏幕坐标下的窗口后退出。
    pub hit_test: Option<(i32, i32)>,
    /// `--dump-window`：启动时输出窗口/DPI 快照 JSON（默认也会写日志）。
    pub dump_window: bool,
    /// `--help`。
    pub help: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            state: OverlayState::Hidden,
            show: false,
            demo: false,
            phase_demo: false,
            interactive: false,
            pinned: false,
            tab_disabled: false,
            no_auto_show: false,
            no_hotkeys: false,
            force_tab: false,
            seconds: None,
            hold_ms: None,
            stress_show_hide: None,
            rect: None,
            log: None,
            title: "RankPeekOverlay".to_string(),
            hit_test: None,
            dump_window: false,
            help: false,
        }
    }
}

impl CliOptions {
    /// 从进程参数解析。
    pub fn from_env() -> Result<Self> {
        Self::parse(std::env::args().skip(1))
    }

    /// 解析参数列表（不含程序名）。
    pub fn parse<I>(args: I) -> Result<Self>
    where
        I: IntoIterator<Item = String>,
    {
        let mut options = Self::default();
        let mut state_set = false;
        let mut iter = args.into_iter().peekable();
        while let Some(arg) = iter.next() {
            let (flag, inline_value) = match arg.split_once('=') {
                Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
                None => (arg.clone(), None),
            };
            let mut take_value = |name: &str| -> Result<String> {
                if let Some(value) = inline_value.clone() {
                    return Ok(value);
                }
                iter.next()
                    .ok_or_else(|| OverlayError::Cli(format!("{name} 缺少参数值")))
            };
            match flag.as_str() {
                "--state" => {
                    let value = take_value("--state")?;
                    options.state = OverlayState::parse(&value).ok_or_else(|| {
                        OverlayError::Cli(format!(
                            "无法识别的状态 {value:?}（可选 hidden/champ-select/ingame3/ingame4/tab）"
                        ))
                    })?;
                    state_set = true;
                }
                "--show" => options.show = true,
                "--hide" => {
                    options.state = OverlayState::Hidden;
                    state_set = true;
                }
                "--demo" => options.demo = true,
                "--phase-demo" => options.phase_demo = true,
                "--interactive" => options.interactive = true,
                "--click-through" => options.interactive = false,
                "--pinned" => options.pinned = true,
                "--tab-disabled" => options.tab_disabled = true,
                "--no-auto-show" => options.no_auto_show = true,
                "--no-hotkeys" => options.no_hotkeys = true,
                "--force-tab" => options.force_tab = true,
                "--seconds" => {
                    let value = take_value("--seconds")?;
                    let seconds: f64 = value
                        .parse()
                        .map_err(|_| OverlayError::Cli(format!("--seconds 需要数字：{value:?}")))?;
                    if seconds <= 0.0 {
                        return Err(OverlayError::Cli("--seconds 必须大于 0".into()));
                    }
                    options.seconds = Some(seconds);
                }
                "--hold-ms" => {
                    let value = take_value("--hold-ms")?;
                    options.hold_ms = Some(value.parse().map_err(|_| {
                        OverlayError::Cli(format!("--hold-ms 需要整数：{value:?}"))
                    })?);
                }
                "--stress-show-hide" => {
                    let value = take_value("--stress-show-hide")?;
                    let cycles: u32 = value.parse().map_err(|_| {
                        OverlayError::Cli(format!("--stress-show-hide 需要整数：{value:?}"))
                    })?;
                    if cycles == 0 {
                        return Err(OverlayError::Cli("--stress-show-hide 必须大于 0".into()));
                    }
                    options.stress_show_hide = Some(cycles);
                }
                "--rect" => {
                    let value = take_value("--rect")?;
                    options.rect = Some(PhysicalRect::parse(&value).ok_or_else(|| {
                        OverlayError::Cli(format!("--rect 需要 x,y,w,h：{value:?}"))
                    })?);
                }
                "--log" => {
                    let value = take_value("--log")?;
                    options.log = Some(PathBuf::from(value));
                }
                "--title" => {
                    options.title = take_value("--title")?;
                }
                "--hit-test" => {
                    let value = take_value("--hit-test")?;
                    let mut parts = value.split(',');
                    let x = parts.next().and_then(|v| v.trim().parse::<i32>().ok());
                    let y = parts.next().and_then(|v| v.trim().parse::<i32>().ok());
                    match (x, y) {
                        (Some(x), Some(y)) => options.hit_test = Some((x, y)),
                        _ => {
                            return Err(OverlayError::Cli(format!(
                                "--hit-test 需要 x,y：{value:?}"
                            )))
                        }
                    }
                }
                "--dump-window" => options.dump_window = true,
                "--help" | "-h" => options.help = true,
                other => {
                    return Err(OverlayError::Cli(format!(
                        "未知参数 {other:?}（用 --help 查看用法）"
                    )))
                }
            }
        }
        if options.show && !state_set {
            options.state = OverlayState::InGameThree;
        }
        Ok(options)
    }

    /// 帮助文本。
    pub fn help_text() -> &'static str {
        r#"rp-overlay —— RankPeek 原生局内浮窗（工位6）

用法: rp-overlay [选项]

状态:
  --state <hidden|champ-select|ingame3|ingame4|tab>  初始状态（默认 hidden）
  --show                启动即显示（等价于 --state ingame3）
  --demo                自动轮播 5 个状态（每 2.5s，截图/演示用）
  --phase-demo          用 Mock LCU 阶段驱动（选人→局内→结算→断开，验证自动隐藏）
  --force-tab           模拟 TAB 按住（无真实键盘时的验收钩子）

行为开关:
  --interactive         可交互（默认点透）
  --pinned              常驻（局内一直显示）
  --tab-disabled        关闭 TAB 行为（全局开关）
  --no-auto-show        局内不自动显示（需 TAB 或常驻）
  --no-hotkeys          不启动全局热键轮询

自动化/验收:
  --seconds <S>         启动 S 秒后自动退出
  --hold-ms <N>         压测结束后保持 N 毫秒再退出
  --stress-show-hide <N> 执行 N 次 show/hide，输出句柄/GDI/USER 对比报告
  --rect <x,y,w,h>      固定窗口矩形（物理像素）
  --log <PATH>          事件日志文件（同时输出到 stdout）
  --title <T>           窗口标题
  --dump-window         启动时输出窗口/DPI 快照 JSON
  --hit-test <x,y>      独立探针：打印该屏幕坐标下的窗口后退出

快捷键（全局，无需焦点）:
  TAB      按住显示 / 松开隐藏
  F6       三卡/四卡布局切换
  F7       循环模拟状态
  F8       可交互 / 点透切换
  F9       常驻开关
  F10      TAB 功能全局开关
  F11      自动显示开关
  F12      立即隐藏
"#
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> CliOptions {
        CliOptions::parse(args.iter().map(|value| value.to_string())).expect("解析失败")
    }

    #[test]
    fn default_is_hidden_click_through() {
        let options = parse(&[]);
        assert_eq!(options.state, OverlayState::Hidden);
        assert!(!options.interactive);
        assert!(!options.show);
    }

    #[test]
    fn state_and_show() {
        let options = parse(&["--state", "ingame4", "--show", "--interactive"]);
        assert_eq!(options.state, OverlayState::InGameFour);
        assert!(options.interactive);
    }

    #[test]
    fn show_defaults_to_ingame3() {
        let options = parse(&["--show"]);
        assert_eq!(options.state, OverlayState::InGameThree);
    }

    #[test]
    fn rect_and_hit_test_parse() {
        let options = parse(&["--rect", "100,200,800,300", "--hit-test=10,20"]);
        assert_eq!(
            options.rect,
            Some(PhysicalRect {
                x: 100,
                y: 200,
                width: 800,
                height: 300
            })
        );
        assert_eq!(options.hit_test, Some((10, 20)));
    }

    #[test]
    fn unknown_flag_is_error() {
        assert!(CliOptions::parse(["--nope".to_string()]).is_err());
    }

    #[test]
    fn invalid_state_is_error() {
        assert!(CliOptions::parse(["--state".to_string(), "foo".to_string()]).is_err());
    }
}
