//! rp-overlay 可执行入口（独立验收/演示）。
//!
//! 真实集成时由 rp-app 调 `rp_overlay::run(OverlayOptions)`；本文件只做参数解析、
//! 独立探针模式（--hit-test）与错误退出码。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use rp_overlay::cli::CliOptions;
use rp_overlay::OverlayOptions;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rp-overlay 失败：{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), rp_overlay::OverlayError> {
    let cli = CliOptions::from_env()?;
    if cli.help {
        println!("{}", CliOptions::help_text());
        return Ok(());
    }
    if let Some((x, y)) = cli.hit_test {
        return hit_test(x, y);
    }
    rp_overlay::run(OverlayOptions::from_cli(cli))
}

/// 独立命中测试探针：打印屏幕坐标下最上层窗口（验收点透/置顶用）。
fn hit_test(x: i32, y: i32) -> Result<(), rp_overlay::OverlayError> {
    // 独立进程主动声明 Per-Monitor V2，保证坐标按物理像素解释。
    rp_overlay::win32::set_dpi_awareness_pmv2();
    match rp_overlay::win32::window_from_point(x, y) {
        Some(window) => println!(
            "HIT {{\"x\":{},\"y\":{},\"hwnd\":{},\"pid\":{},\"class\":{:?},\"title\":{:?},\"summary\":{:?}}}",
            x,
            y,
            window.hwnd,
            window.pid,
            window.class,
            window.title,
            window.summary()
        ),
        None => println!(
            "HIT {{\"x\":{},\"y\":{},\"hwnd\":0,\"pid\":0,\"class\":\"\",\"title\":\"\",\"summary\":\"<null>\"}}",
            x, y
        ),
    }
    Ok(())
}
