//! rp-capture 验证工具（工位4 证据采集）。
//!
//! 子命令：
//! - `list`   ：枚举可抓取窗口（标题/进程/DPI/屏幕矩形）
//! - `grab`   ：抓单帧 → 保存 PNG（整帧 + 裁剪区）→ 打印像素统计与耗时
//! - `fps`    ：持续抓帧，记录帧到达时间戳、间隔、丢弃计数
//! - `cycles` ：start/stop 循环 N 次，记录句柄数与私有内存（泄漏检查）
//!
//! 用法示例：
//! ```text
//! capture_probe list
//! capture_probe grab --process notepad.exe --fps 10 --out .research/capture \
//!     --crop title:0,0,0,32 --crop card:100,100,320,180
//! capture_probe fps --process notepad.exe --fps 10 --seconds 3
//! capture_probe cycles --process notepad.exe --cycles 50
//! ```

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rp_capture::frame::CapturedFrame;
use rp_capture::session::{CaptureConfig, CaptureSession};
use rp_capture::throttle::ThrottleConfig;
use rp_capture::window::{self, WindowQuery};
use serde_json::json;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessHandleCount, GetProcessTimes,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let command = args[0].clone();
    let opts = match Options::parse(&args[1..]) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("参数错误：{err}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match command.as_str() {
        "list" => cmd_list(&opts),
        "grab" => cmd_grab(&opts),
        "fps" => cmd_fps(&opts),
        "cycles" => cmd_cycles(&opts),
        "bench" => cmd_bench(&opts),
        "info" => cmd_info(&opts),
        other => {
            eprintln!("未知子命令：{other}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

const USAGE: &str = "用法：
  capture_probe list [--json]
  capture_probe grab   --process <name> | --title <substr> | --hwnd <hex> [--fps N] [--format rgba|bgra] [--out DIR] [--crop name:x,y,w,h ...]
  capture_probe fps    --process ... [--fps N] [--seconds S] [--os-interval] [--region x,y,w,h] [--out DIR]
  capture_probe cycles --process ... [--cycles N] [--settle-ms N] [--interval-ms N] [--pause-ms N] [--out DIR]
  capture_probe bench  --process ... [--iterations N]   （测量窗口几何刷新成本）
  capture_probe info";

// ---------------------------------------------------------------- 参数

#[derive(Debug, Default)]
struct Options {
    json: bool,
    process: Option<String>,
    title: Option<String>,
    hwnd: Option<isize>,
    fps: u32,
    seconds: f64,
    cycles: u32,
    out: Option<PathBuf>,
    crops: Vec<CropSpec>,
    source_format_bgra: bool,
    os_interval: bool,
    settle_ms: u64,
    interval_ms: u64,
    pause_ms: u64,
    readback_region: Option<rp_core::capture::ScreenRegion>,
    iterations: u32,
}

#[derive(Debug, Clone)]
struct CropSpec {
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut opts = Options {
            fps: 10,
            seconds: 3.0,
            cycles: 50,
            ..Options::default()
        };
        let mut index = 0;
        while index < args.len() {
            let arg = &args[index];
            match arg.as_str() {
                "--json" => opts.json = true,
                "--os-interval" => opts.os_interval = true,
                "--process" => {
                    index += 1;
                    opts.process = Some(require_value(args, index, "--process")?);
                }
                "--title" => {
                    index += 1;
                    opts.title = Some(require_value(args, index, "--title")?);
                }
                "--hwnd" => {
                    index += 1;
                    let raw = require_value(args, index, "--hwnd")?;
                    opts.hwnd = Some(parse_hwnd(&raw)?);
                }
                "--fps" => {
                    index += 1;
                    opts.fps = require_value(args, index, "--fps")?
                        .parse()
                        .map_err(|_| "--fps 需要非负整数".to_string())?;
                }
                "--seconds" => {
                    index += 1;
                    opts.seconds = require_value(args, index, "--seconds")?
                        .parse()
                        .map_err(|_| "--seconds 需要数字".to_string())?;
                }
                "--cycles" => {
                    index += 1;
                    opts.cycles = require_value(args, index, "--cycles")?
                        .parse()
                        .map_err(|_| "--cycles 需要整数".to_string())?;
                }
                "--out" => {
                    index += 1;
                    opts.out = Some(PathBuf::from(require_value(args, index, "--out")?));
                }
                "--settle-ms" => {
                    index += 1;
                    opts.settle_ms = require_value(args, index, "--settle-ms")?
                        .parse()
                        .map_err(|_| "--settle-ms 需要整数".to_string())?;
                }
                "--interval-ms" => {
                    index += 1;
                    opts.interval_ms = require_value(args, index, "--interval-ms")?
                        .parse()
                        .map_err(|_| "--interval-ms 需要整数".to_string())?;
                }
                "--pause-ms" => {
                    index += 1;
                    opts.pause_ms = require_value(args, index, "--pause-ms")?
                        .parse()
                        .map_err(|_| "--pause-ms 需要整数".to_string())?;
                }
                "--format" => {
                    index += 1;
                    let value = require_value(args, index, "--format")?;
                    match value.as_str() {
                        "rgba" | "rgba8" => opts.source_format_bgra = false,
                        "bgra" | "bgra8" => opts.source_format_bgra = true,
                        other => return Err(format!("--format 不支持：{other}")),
                    }
                }
                "--crop" => {
                    index += 1;
                    opts.crops
                        .push(parse_crop(&require_value(args, index, "--crop")?)?);
                }
                "--region" => {
                    index += 1;
                    opts.readback_region =
                        Some(parse_region(&require_value(args, index, "--region")?)?);
                }
                "--iterations" => {
                    index += 1;
                    opts.iterations = require_value(args, index, "--iterations")?
                        .parse()
                        .map_err(|_| "--iterations 需要整数".to_string())?;
                }
                other => return Err(format!("未知参数：{other}")),
            }
            index += 1;
        }
        Ok(opts)
    }

    fn query(&self) -> Result<WindowQuery, String> {
        let query = WindowQuery {
            hwnd: self.hwnd,
            title_contains: self.title.clone(),
            process_name: self.process.clone(),
        };
        if query.hwnd.is_none() && query.title_contains.is_none() && query.process_name.is_none() {
            return Err("需要 --process / --title / --hwnd 之一".to_string());
        }
        Ok(query)
    }

    fn config(&self) -> CaptureConfig {
        CaptureConfig {
            throttle: ThrottleConfig::new(self.fps),
            hide_border: true,
            os_min_update_interval: self.os_interval,
            source_format: if self.source_format_bgra {
                rp_capture::PixelFormat::Bgra8
            } else {
                rp_capture::PixelFormat::Rgba8
            },
            readback_region: self.readback_region,
        }
    }

    fn out_dir(&self) -> PathBuf {
        let dir = self
            .out
            .clone()
            .unwrap_or_else(|| PathBuf::from(".research").join("capture"));
        let _ = fs::create_dir_all(&dir);
        dir
    }
}

fn require_value(args: &[String], index: usize, flag: &str) -> Result<String, String> {
    args.get(index)
        .cloned()
        .ok_or_else(|| format!("{flag} 缺少值"))
}

fn parse_hwnd(raw: &str) -> Result<isize, String> {
    let trimmed = raw.trim();
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        isize::from_str_radix(hex, 16)
    } else {
        trimmed.parse::<isize>()
    };
    parsed.map_err(|_| format!("无法解析 hwnd：{raw}"))
}

fn parse_crop(raw: &str) -> Result<CropSpec, String> {
    let (name, rect) = raw
        .split_once(':')
        .ok_or_else(|| format!("--crop 需要 name:x,y,w,h，收到：{raw}"))?;
    let parts: Vec<&str> = rect.split(',').collect();
    if parts.len() != 4 {
        return Err(format!("--crop 区域需要 4 个数字，收到：{raw}"));
    }
    let x = parts[0]
        .parse()
        .map_err(|_| format!("--crop x 非法：{raw}"))?;
    let y = parts[1]
        .parse()
        .map_err(|_| format!("--crop y 非法：{raw}"))?;
    let width = parts[2]
        .parse()
        .map_err(|_| format!("--crop w 非法：{raw}"))?;
    let height = parts[3]
        .parse()
        .map_err(|_| format!("--crop h 非法：{raw}"))?;
    Ok(CropSpec {
        name: name.to_string(),
        x,
        y,
        width,
        height,
    })
}

fn parse_region(raw: &str) -> Result<rp_core::capture::ScreenRegion, String> {
    let parts: Vec<i64> = raw
        .split(',')
        .filter_map(|part| part.trim().parse().ok())
        .collect();
    if parts.len() != 4 {
        return Err(format!("--region 需要 x,y,w,h，收到：{raw}"));
    }
    Ok(rp_core::capture::ScreenRegion::new(
        parts[0] as i32,
        parts[1] as i32,
        parts[2] as u32,
        parts[3] as u32,
    ))
}

// ---------------------------------------------------------------- list / info

fn cmd_list(opts: &Options) -> ExitCode {
    let _ = window::ensure_dpi_awareness();
    match window::enumerate_windows() {
        Ok(windows) => {
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&windows).unwrap_or_default()
                );
            } else {
                println!(
                    "可抓取窗口 {} 个（物理像素，DWM 扩展帧边界）：",
                    windows.len()
                );
                println!(
                    "{:<10} {:<8} {:<20} {:>5}  {:<24} {:<24} TITLE",
                    "HWND", "PID", "PROCESS", "DPI", "BOUNDS(x,y,w,h)", "CLIENT(x,y,w,h)"
                );
                for win in &windows {
                    println!(
                        "{:<10} {:<8} {:<20} {:>5}  {:<24} {:<24} {}",
                        format!("0x{:X}", win.hwnd),
                        win.process_id,
                        truncate(&win.process_name, 20),
                        win.dpi,
                        format!(
                            "{},{},{},{}",
                            win.bounds.x, win.bounds.y, win.bounds.width, win.bounds.height
                        ),
                        format!(
                            "{},{},{},{}",
                            win.client_origin.0,
                            win.client_origin.1,
                            win.client_width,
                            win.client_height
                        ),
                        truncate(&win.title, 60),
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("枚举窗口失败：{err}");
            ExitCode::from(1)
        }
    }
}

fn cmd_info(opts: &Options) -> ExitCode {
    let dpi_result = window::ensure_dpi_awareness();
    let windows = window::enumerate_windows().map(|w| w.len()).unwrap_or(0);
    let info = json!({
        "crate": "rp-capture",
        "windows_capture": "2.0.1",
        "windows": "0.62.2",
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "dpi_awareness_result": format!("{dpi_result:?}"),
        "capturable_windows": windows,
        "process": process_stats(),
    });
    if opts.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&info).unwrap_or_default()
        );
    } else {
        println!("{info:#?}");
    }
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------- grab

fn cmd_grab(opts: &Options) -> ExitCode {
    let _ = window::ensure_dpi_awareness();
    let query = match opts.query() {
        Ok(query) => query,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let target = match window::find_window(&query) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("找窗口失败：{err}");
            return ExitCode::from(1);
        }
    };
    println!(
        "目标窗口：{}",
        serde_json::to_string(&target).unwrap_or_default()
    );

    let out_dir = opts.out_dir();
    let started = Instant::now();
    let mut session = match CaptureSession::start(&target, opts.config()) {
        Ok(session) => session,
        Err(err) => {
            eprintln!("启动抓屏失败：{err}");
            return ExitCode::from(1);
        }
    };
    let first = match session.wait_first_frame(Duration::from_secs(5)) {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("等待首帧失败：{err}");
            eprintln!("stats={:?}", session.stats());
            let _ = session.stop();
            return ExitCode::from(1);
        }
    };
    let first_latency_ms = started.elapsed().as_secs_f64() * 1000.0;
    let info = session.info();
    let stats_after_first = session.stats();
    println!(
        "首帧到达：{}x{} stride={} pitch={} 耗时={:.1}ms copy={}us qpc={}",
        first.width,
        first.height,
        first.stride,
        first.source_row_pitch,
        first_latency_ms,
        first.copy_micros,
        first.qpc_100ns
    );

    let prefix = format!(
        "grab-{}-{}",
        sanitize(&target.process_name),
        timestamp_suffix()
    );
    let mut artifacts = Vec::new();
    let full_stats = image_stats(&first);
    let full_path = out_dir.join(format!("{prefix}-full.png"));
    match save_png(&full_path, &first) {
        Ok(()) => {
            println!("已保存整帧：{}", full_path.display());
            artifacts.push(json!({
                "name": "full",
                "path": display_path(&full_path),
                "width": first.width,
                "height": first.height,
                "region": first.region,
                "image_stats": full_stats,
            }));
        }
        Err(err) => eprintln!("保存 PNG 失败：{err}"),
    }

    let mut crops = Vec::new();
    for spec in &opts.crops {
        let region = resolve_crop(spec, &first);
        match first.crop(region) {
            Some(cropped) => {
                let path = out_dir.join(format!("{prefix}-{}.png", sanitize(&spec.name)));
                match save_png(&path, &cropped) {
                    Ok(()) => {
                        println!(
                            "已保存裁剪区 {}：{} ({}x{} @ {},{} luma={:.1})",
                            spec.name,
                            path.display(),
                            cropped.width,
                            cropped.height,
                            cropped.region.x,
                            cropped.region.y,
                            cropped.mean_luma()
                        );
                        let entry = json!({
                            "name": spec.name,
                            "path": display_path(&path),
                            "requested_region": region,
                            "actual_region": cropped.region,
                            "width": cropped.width,
                            "height": cropped.height,
                            "stride": cropped.stride,
                            "image_stats": image_stats(&cropped),
                        });
                        artifacts.push(entry.clone());
                        crops.push(entry);
                    }
                    Err(err) => eprintln!("保存裁剪 PNG 失败：{err}"),
                }
            }
            None => eprintln!(
                "裁剪区 {} 完全在帧外：{},{} {}x{}",
                spec.name, region.x, region.y, region.width, region.height
            ),
        }
    }

    // 再取几帧确认流式抓取稳定（可选，仅当 fps>0）。
    let mut extra_frames = 0u32;
    if opts.fps > 0 {
        let extra_deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < extra_deadline {
            if session.recv_timeout(Duration::from_millis(100)).is_ok() {
                extra_frames += 1;
            }
        }
    }
    let stats = session.stats();
    let stop_started = Instant::now();
    let stop_result = session.stop();
    let stop_ms = stop_started.elapsed().as_secs_f64() * 1000.0;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "停止抓屏：耗时 {:.1}ms，错误 {:?}",
        stop_ms,
        stop_result.as_ref().err().map(|e| e.to_string())
    );
    println!(
        "抓屏统计：{}",
        serde_json::to_string(&stats).unwrap_or_default()
    );

    let evidence = json!({
        "command": "grab",
        "captured_at_unix_ms": rp_core_now(),
        "window": target,
        "capture_info": info,
        "first_frame": {
            "width": first.width,
            "height": first.height,
            "stride": first.stride,
            "source_row_pitch": first.source_row_pitch,
            "region": first.region,
            "captured_unix_ms": first.captured_unix_ms,
            "qpc_100ns": first.qpc_100ns,
            "copy_micros": first.copy_micros,
            "first_frame_latency_ms": first_latency_ms,
            "image_stats": full_stats,
        },
        "stats_after_first_frame": stats_after_first,
        "stats_final": stats,
        "extra_frames": extra_frames,
        "stop_ms": stop_ms,
        "elapsed_ms": elapsed_ms,
        "crops": crops,
        "artifacts": artifacts,
    });
    let evidence_path = out_dir.join(format!("{prefix}.json"));
    if let Err(err) = fs::write(
        &evidence_path,
        serde_json::to_string_pretty(&evidence).unwrap_or_default(),
    ) {
        eprintln!("写证据 JSON 失败：{err}");
    } else {
        println!("证据 JSON：{}", evidence_path.display());
    }

    if first.is_fully_black() {
        eprintln!("警告：整帧全黑（黑屏）");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

fn resolve_crop(spec: &CropSpec, frame: &CapturedFrame) -> rp_core::capture::ScreenRegion {
    let width = if spec.width == 0 {
        frame.width.saturating_sub(spec.x.max(0) as u32)
    } else {
        spec.width
    };
    let height = if spec.height == 0 {
        frame.height.saturating_sub(spec.y.max(0) as u32)
    } else {
        spec.height
    };
    rp_core::capture::ScreenRegion::new(spec.x, spec.y, width, height)
}

// ---------------------------------------------------------------- fps

fn cmd_fps(opts: &Options) -> ExitCode {
    let _ = window::ensure_dpi_awareness();
    let query = match opts.query() {
        Ok(query) => query,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let target = match window::find_window(&query) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("找窗口失败：{err}");
            return ExitCode::from(1);
        }
    };
    println!(
        "目标窗口：{}",
        serde_json::to_string(&target).unwrap_or_default()
    );
    let out_dir = opts.out_dir();
    let started = Instant::now();
    let mut session = match CaptureSession::start(&target, opts.config()) {
        Ok(session) => session,
        Err(err) => {
            eprintln!("启动抓屏失败：{err}");
            return ExitCode::from(1);
        }
    };
    let first = match session.wait_first_frame(Duration::from_secs(5)) {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("等待首帧失败：{err}");
            eprintln!("stats={:?}", session.stats());
            let _ = session.stop();
            return ExitCode::from(1);
        }
    };
    let first_latency_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "首帧到达：{}x{} 耗时={:.1}ms",
        first.width, first.height, first_latency_ms
    );

    let duration = Duration::from_secs_f64(opts.seconds.max(0.1));
    let deadline = Instant::now() + duration;
    let cpu_start = cpu_time_ms().unwrap_or(0.0);
    let mut cpu_samples: Vec<CpuSample> = Vec::new();
    let mut last_sample = Instant::now();
    let mut timeouts = 0u32;
    let mut records: Vec<FrameRecord> = Vec::new();
    records.push(FrameRecord::from_frame(&first, started.elapsed()));
    while Instant::now() < deadline {
        match session.recv_timeout(Duration::from_millis(250)) {
            Ok(frame) => records.push(FrameRecord::from_frame(&frame, started.elapsed())),
            Err(rp_capture::RecvTimeoutError::Timeout) => timeouts += 1,
            Err(rp_capture::RecvTimeoutError::Closed) => {
                eprintln!("会话已关闭（窗口关闭？）");
                break;
            }
        }
        if last_sample.elapsed() >= Duration::from_millis(1000) {
            last_sample = Instant::now();
            let stats = process_stats();
            cpu_samples.push(CpuSample {
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                cpu_ms: cpu_time_ms().unwrap_or(0.0),
                private_bytes: stats.private_bytes,
                working_set: stats.working_set,
            });
        }
    }
    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    let cpu_end = cpu_time_ms().unwrap_or(0.0);
    let stats = session.stats();
    let final_process_stats = process_stats();
    cpu_samples.push(CpuSample {
        elapsed_ms: wall_ms,
        cpu_ms: cpu_end,
        private_bytes: final_process_stats.private_bytes,
        working_set: final_process_stats.working_set,
    });
    let cpu_percent_single_core = if wall_ms > 0.0 {
        (cpu_end - cpu_start) / wall_ms * 100.0
    } else {
        0.0
    };
    let private_peak = cpu_samples
        .iter()
        .map(|sample| sample.private_bytes)
        .max()
        .unwrap_or(0);
    let working_set_peak = cpu_samples
        .iter()
        .map(|sample| sample.working_set)
        .max()
        .unwrap_or(0);
    let stop_started = Instant::now();
    let stop_result = session.stop();
    let stop_ms = stop_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "停止抓屏：耗时 {:.1}ms，错误 {:?}",
        stop_ms,
        stop_result.as_ref().err().map(|e| e.to_string())
    );

    let mut deltas: Vec<f64> = Vec::new();
    for pair in records.windows(2) {
        deltas.push(pair[1].elapsed_ms - pair[0].elapsed_ms);
    }
    let summary = summarize(&deltas);
    let copy_values: Vec<f64> = records
        .iter()
        .map(|record| f64::from(record.copy_micros))
        .collect();
    let copy_stats = summarize(&copy_values);
    let recv_values: Vec<f64> = records
        .iter()
        .map(|record| (record.recv_unix_ms.saturating_sub(record.captured_unix_ms)) as f64)
        .collect();
    let recv_stats = summarize(&recv_values);
    let expected = (opts.fps as f64 * opts.seconds).max(1.0);
    println!(
        "帧到达 {} 帧 / {:.2}s（目标 {} FPS，理论 {:.0} 帧）；间隔 mean={:.1}ms p50={:.1}ms p95={:.1}ms max={:.1}ms；Timeout 次数={}",
        records.len(),
        opts.seconds,
        opts.fps,
        expected,
        summary.mean,
        summary.p50,
        summary.p95,
        summary.max,
        timeouts
    );
    println!(
        "单帧回读+转换：mean={:.1}us p50={:.1}us p95={:.1}us max={:.1}us；回调→交付延迟：p50={:.1}ms p95={:.1}ms max={:.1}ms",
        copy_stats.mean, copy_stats.p50, copy_stats.p95, copy_stats.max,
        recv_stats.p50, recv_stats.p95, recv_stats.max
    );
    println!(
        "进程成本：CPU={:.2}% 单核（{:.0}ms CPU / {:.0}ms 墙钟）；私有内存峰值={:.1}MB，工作集峰值={:.1}MB",
        cpu_percent_single_core,
        cpu_end - cpu_start,
        wall_ms,
        private_peak as f64 / 1048576.0,
        working_set_peak as f64 / 1048576.0
    );
    println!(
        "抓屏统计：{}",
        serde_json::to_string(&stats).unwrap_or_default()
    );

    let prefix = format!(
        "fps-{}-{}",
        sanitize(&target.process_name),
        timestamp_suffix()
    );
    let csv_path = out_dir.join(format!("{prefix}.csv"));
    let mut csv = String::from(
        "frame_index,elapsed_ms,delta_ms,recv_delay_ms,captured_unix_ms,qpc_100ns,copy_micros,width,height\n",
    );
    for (index, record) in records.iter().enumerate() {
        let delta = if index == 0 {
            0.0
        } else {
            record.elapsed_ms - records[index - 1].elapsed_ms
        };
        let recv_delay_ms = record.recv_unix_ms.saturating_sub(record.captured_unix_ms) as f64;
        csv.push_str(&format!(
            "{},{:.3},{:.3},{:.3},{},{},{},{},{}\n",
            record.frame_index,
            record.elapsed_ms,
            delta,
            recv_delay_ms,
            record.captured_unix_ms,
            record.qpc_100ns,
            record.copy_micros,
            record.width,
            record.height
        ));
    }
    if let Err(err) = fs::write(&csv_path, csv) {
        eprintln!("写 CSV 失败：{err}");
    } else {
        println!("帧时序 CSV：{}", csv_path.display());
    }

    let cpu_csv_path = out_dir.join(format!("cpu-{prefix}.csv"));
    let mut cpu_csv = String::from("elapsed_ms,cpu_ms,private_bytes,working_set\n");
    for sample in &cpu_samples {
        cpu_csv.push_str(&format!(
            "{:.3},{:.3},{},{}\n",
            sample.elapsed_ms, sample.cpu_ms, sample.private_bytes, sample.working_set
        ));
    }
    if let Err(err) = fs::write(&cpu_csv_path, cpu_csv) {
        eprintln!("写 CPU CSV 失败：{err}");
    } else {
        println!("CPU/内存采样 CSV：{}", cpu_csv_path.display());
    }

    let evidence = json!({
        "command": "fps",
        "captured_at_unix_ms": rp_core_now(),
        "window": target,
        "capture_info": session.info(),
        "target_fps": opts.fps,
        "duration_seconds": opts.seconds,
        "first_frame_latency_ms": first_latency_ms,
        "frames": records.len(),
        "expected_frames": expected,
        "interval_stats": summary,
        "copy_stats_us": copy_stats,
        "recv_delay_stats_ms": recv_stats,
        "timeouts": timeouts,
        "cpu_percent_single_core": cpu_percent_single_core,
        "cpu_ms_total": cpu_end - cpu_start,
        "wall_ms": wall_ms,
        "private_bytes_peak": private_peak,
        "working_set_peak": working_set_peak,
        "cpu_samples": cpu_samples,
        "stats": stats,
        "stop_ms": stop_ms,
        "csv": display_path(&csv_path),
        "cpu_csv": display_path(&cpu_csv_path),
    });
    let evidence_path = out_dir.join(format!("{prefix}.json"));
    if let Err(err) = fs::write(
        &evidence_path,
        serde_json::to_string_pretty(&evidence).unwrap_or_default(),
    ) {
        eprintln!("写证据 JSON 失败：{err}");
    } else {
        println!("证据 JSON：{}", evidence_path.display());
    }
    ExitCode::SUCCESS
}

#[derive(Debug, Clone)]
struct FrameRecord {
    frame_index: u64,
    elapsed_ms: f64,
    captured_unix_ms: u64,
    recv_unix_ms: u64,
    qpc_100ns: i64,
    copy_micros: u32,
    width: u32,
    height: u32,
}

impl FrameRecord {
    fn from_frame(frame: &CapturedFrame, elapsed: Duration) -> Self {
        Self {
            frame_index: frame.frame_index,
            elapsed_ms: elapsed.as_secs_f64() * 1000.0,
            captured_unix_ms: frame.captured_unix_ms,
            recv_unix_ms: rp_core_now(),
            qpc_100ns: frame.qpc_100ns,
            copy_micros: frame.copy_micros,
            width: frame.width,
            height: frame.height,
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
struct IntervalStats {
    count: usize,
    mean: f64,
    min: f64,
    p50: f64,
    p95: f64,
    max: f64,
}

fn summarize(deltas: &[f64]) -> IntervalStats {
    if deltas.is_empty() {
        return IntervalStats::default();
    }
    let mut sorted = deltas.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let percentile = |p: f64| -> f64 {
        let index = ((sorted.len() - 1) as f64 * p).round() as usize;
        sorted[index.min(sorted.len() - 1)]
    };
    IntervalStats {
        count: sorted.len(),
        mean: sorted.iter().sum::<f64>() / sorted.len() as f64,
        min: sorted[0],
        p50: percentile(0.50),
        p95: percentile(0.95),
        max: sorted[sorted.len() - 1],
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
struct CpuSample {
    elapsed_ms: f64,
    cpu_ms: f64,
    private_bytes: u64,
    working_set: u64,
}

/// 当前进程累计 CPU 时间（kernel+user，毫秒）。
fn cpu_time_ms() -> Option<f64> {
    unsafe {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .ok()?;
        let to_u64 =
            |ft: FILETIME| ((ft.dwHighDateTime as u64) << 32) | u64::from(ft.dwLowDateTime);
        Some((to_u64(kernel) + to_u64(user)) as f64 / 10_000.0)
    }
}

// ---------------------------------------------------------------- bench

fn cmd_bench(opts: &Options) -> ExitCode {
    let _ = window::ensure_dpi_awareness();
    let query = match opts.query() {
        Ok(query) => query,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let target = match window::find_window(&query) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("找窗口失败：{err}");
            return ExitCode::from(1);
        }
    };
    let iterations = opts.iterations.max(100);
    // 预热
    for _ in 0..50 {
        std::hint::black_box(window::window_info_by_hwnd(target.hwnd).ok());
        std::hint::black_box(window::window_geometry(target.hwnd));
    }
    let start = Instant::now();
    for _ in 0..iterations {
        std::hint::black_box(window::window_info_by_hwnd(target.hwnd).ok());
    }
    let full_us = start.elapsed().as_secs_f64() * 1_000_000.0 / f64::from(iterations);
    let start = Instant::now();
    for _ in 0..iterations {
        std::hint::black_box(window::window_geometry(target.hwnd));
    }
    let geometry_us = start.elapsed().as_secs_f64() * 1_000_000.0 / f64::from(iterations);
    let result = json!({
        "command": "bench",
        "hwnd": target.hwnd,
        "process": target.process_name,
        "iterations": iterations,
        "window_info_by_hwnd_us": full_us,
        "window_geometry_us": geometry_us,
        "recommended_refresh_hz": {
            "every_frame_10fps_us_per_sec": geometry_us * 10.0,
            "every_500ms_us_per_sec": geometry_us * 2.0,
        },
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&result).unwrap_or_default()
    );
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------- cycles

fn cmd_cycles(opts: &Options) -> ExitCode {
    let _ = window::ensure_dpi_awareness();
    let query = match opts.query() {
        Ok(query) => query,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let target = match window::find_window(&query) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("找窗口失败：{err}");
            return ExitCode::from(1);
        }
    };
    println!(
        "目标窗口：{}",
        serde_json::to_string(&target).unwrap_or_default()
    );
    let out_dir = opts.out_dir();
    let cycles = opts.cycles.max(1);

    if opts.pause_ms > 0 {
        println!("暂停 {}ms（等待外部采样基线）", opts.pause_ms);
        std::thread::sleep(Duration::from_millis(opts.pause_ms));
    }
    let before = process_stats();
    println!("循环前进程状态：{before:?}");
    let mut records: Vec<CycleRecord> = Vec::new();
    let mut failures = 0u32;
    for cycle in 0..cycles {
        let start = Instant::now();
        let mut record = CycleRecord {
            cycle,
            start_ms: 0.0,
            first_frame_ms: 0.0,
            stop_ms: 0.0,
            total_ms: 0.0,
            handles: 0,
            private_bytes: 0,
            working_set: 0,
            ok: false,
            error: None,
        };
        match CaptureSession::start(&target, opts.config()) {
            Ok(mut session) => {
                record.start_ms = start.elapsed().as_secs_f64() * 1000.0;
                match session.wait_first_frame(Duration::from_secs(5)) {
                    Ok(_frame) => {
                        record.first_frame_ms = start.elapsed().as_secs_f64() * 1000.0;
                        record.ok = true;
                    }
                    Err(err) => {
                        record.error = Some(err.to_string());
                        failures += 1;
                    }
                }
                let stop_start = Instant::now();
                if let Err(err) = session.stop() {
                    record.error = Some(format!("{err}"));
                    failures += 1;
                }
                record.stop_ms = stop_start.elapsed().as_secs_f64() * 1000.0;
            }
            Err(err) => {
                record.error = Some(err.to_string());
                failures += 1;
            }
        }
        let stats = process_stats();
        record.total_ms = start.elapsed().as_secs_f64() * 1000.0;
        record.handles = stats.handles;
        record.private_bytes = stats.private_bytes;
        record.working_set = stats.working_set;
        if cycle % 10 == 0 || cycle + 1 == cycles {
            println!(
                "cycle {:>3}/{}: ok={} start={:.1}ms first={:.1}ms stop={:.1}ms handles={} private={}KB",
                cycle + 1,
                cycles,
                record.ok,
                record.start_ms,
                record.first_frame_ms,
                record.stop_ms,
                record.handles,
                record.private_bytes / 1024
            );
        }
        records.push(record);
        if opts.interval_ms > 0 {
            std::thread::sleep(Duration::from_millis(opts.interval_ms));
        }
    }
    let after = process_stats();
    println!("循环后进程状态：{after:?}");
    if opts.settle_ms > 0 {
        std::thread::sleep(Duration::from_millis(opts.settle_ms));
        let settled = process_stats();
        println!(
            "静置 {}ms 后进程状态：{settled:?}（句柄 {:?}，私有内存 {:?}）",
            opts.settle_ms,
            settled.handles as i64 - after.handles as i64,
            settled.private_bytes as i64 - after.private_bytes as i64
        );
    }

    let prefix = format!(
        "cycles-{}-{}",
        sanitize(&target.process_name),
        timestamp_suffix()
    );
    let csv_path = out_dir.join(format!("{prefix}.csv"));
    let mut csv = String::from(
        "cycle,ok,start_ms,first_frame_ms,stop_ms,total_ms,handles,private_bytes,working_set,error
",
    );
    for record in &records {
        csv.push_str(&format!(
            "{},{},{:.3},{:.3},{:.3},{:.3},{},{},{},{}\n",
            record.cycle,
            record.ok,
            record.start_ms,
            record.first_frame_ms,
            record.stop_ms,
            record.total_ms,
            record.handles,
            record.private_bytes,
            record.working_set,
            record.error.as_deref().unwrap_or("")
        ));
    }
    if let Err(err) = fs::write(&csv_path, csv) {
        eprintln!("写 CSV 失败：{err}");
    } else {
        println!("生命周期 CSV：{}", csv_path.display());
    }

    let handle_delta = after.handles as i64 - before.handles as i64;
    let private_delta = after.private_bytes as i64 - before.private_bytes as i64;
    let evidence = json!({
        "command": "cycles",
        "captured_at_unix_ms": rp_core_now(),
        "window": target,
        "cycles": cycles,
        "failures": failures,
        "before": before,
        "after": after,
        "handle_delta": handle_delta,
        "private_bytes_delta": private_delta,
        "settle_ms": opts.settle_ms,
        "interval_ms": opts.interval_ms,
        "success": failures == 0,
        "records": records,
        "csv": display_path(&csv_path),
    });
    let evidence_path = out_dir.join(format!("{prefix}.json"));
    if let Err(err) = fs::write(
        &evidence_path,
        serde_json::to_string_pretty(&evidence).unwrap_or_default(),
    ) {
        eprintln!("写证据 JSON 失败：{err}");
    } else {
        println!("证据 JSON：{}", evidence_path.display());
    }

    if failures > 0 {
        eprintln!("{failures} 个循环失败");
        return ExitCode::from(1);
    }
    if handle_delta.abs() > 8 {
        eprintln!("警告：句柄数变化 {handle_delta}，疑似泄漏");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

#[derive(Debug, Clone, serde::Serialize)]
struct CycleRecord {
    cycle: u32,
    start_ms: f64,
    first_frame_ms: f64,
    stop_ms: f64,
    total_ms: f64,
    handles: u32,
    private_bytes: u64,
    working_set: u64,
    ok: bool,
    error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
struct ProcessStats {
    handles: u32,
    private_bytes: u64,
    working_set: u64,
    peak_working_set: u64,
}

fn process_stats() -> ProcessStats {
    unsafe {
        let process = GetCurrentProcess();
        let mut handles = 0u32;
        let _ = GetProcessHandleCount(process, &mut handles);
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..PROCESS_MEMORY_COUNTERS_EX::default()
        };
        let ok = GetProcessMemoryInfo(
            process,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX
                as *mut windows::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS,
            counters.cb,
        )
        .is_ok();
        ProcessStats {
            handles,
            private_bytes: if ok { counters.PrivateUsage as u64 } else { 0 },
            working_set: if ok {
                counters.WorkingSetSize as u64
            } else {
                0
            },
            peak_working_set: if ok {
                counters.PeakWorkingSetSize as u64
            } else {
                0
            },
        }
    }
}

// ---------------------------------------------------------------- 图像/文件工具

#[derive(Debug, Clone, serde::Serialize)]
struct ImageStats {
    width: u32,
    height: u32,
    mean_luma: f64,
    std_luma: f64,
    non_black_ratio: f64,
    sampled_colors: usize,
}

fn image_stats(frame: &CapturedFrame) -> ImageStats {
    let pixels = frame.data.chunks_exact(4);
    let mut count = 0u64;
    let mut non_black = 0u64;
    let mut sum = 0f64;
    let mut sum_sq = 0f64;
    let mut colors = std::collections::BTreeSet::new();
    for px in pixels {
        count += 1;
        if px[0] | px[1] | px[2] != 0 {
            non_black += 1;
        }
        let luma = (f64::from(px[0]) + f64::from(px[1]) + f64::from(px[2])) / 3.0;
        sum += luma;
        sum_sq += luma * luma;
        if colors.len() < 100_000 {
            colors.insert(u32::from_le_bytes([px[0], px[1], px[2], 0]));
        }
    }
    let mean = if count == 0 { 0.0 } else { sum / count as f64 };
    let variance = if count == 0 {
        0.0
    } else {
        (sum_sq / count as f64) - mean * mean
    };
    ImageStats {
        width: frame.width,
        height: frame.height,
        mean_luma: mean,
        std_luma: variance.max(0.0).sqrt(),
        non_black_ratio: if count == 0 {
            0.0
        } else {
            non_black as f64 / count as f64
        },
        sampled_colors: colors.len(),
    }
}

fn save_png(path: &Path, frame: &CapturedFrame) -> Result<(), String> {
    let file = File::create(path).map_err(|err| err.to_string())?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
    writer
        .write_image_data(&frame.data)
        .map_err(|err| err.to_string())?;
    Ok(())
}

fn sanitize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "window".to_string()
    } else {
        out
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn timestamp_suffix() -> String {
    rp_core_now().to_string()
}

fn rp_core_now() -> u64 {
    rp_core::now_unix_ms()
}

fn display_path(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}
