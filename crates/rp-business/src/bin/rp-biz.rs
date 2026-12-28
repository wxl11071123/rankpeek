//! `rp-biz`：本地测试包入口（工位7）。
//!
//! 子命令：
//! - `init`   创建数据目录布局（`cache/`、`assets/`、`reports/`、`hextech/aramgg/`）
//! - `verify` 只读校验布局 + 解析海斗自采数据包（**离线，不联网**）
//! - `status` 读取本地数据包状态（版本 / 条数 / 下次检查时间 / stale）
//! - `check`  检查并下载数据包；`--offline` 模拟网络不可用，验证"返回缓存并标记 stale"
//!
//! 示例（全部离线）：
//!
//! ```powershell
//! cargo run -p rp-business --bin rp-biz -- verify --root "C:\\Users\\<user>\\.rankpeek"
//! cargo run -p rp-business --bin rp-biz -- init --root .\\artifacts\\business-test
//! cargo run -p rp-business --bin rp-biz -- check --root .\\artifacts\\business-test --offline
//! ```
//!
//! 真实分发地址不写进仓库：`check` 用 `--base-url` 或环境变量
//! `RANKPEEK_HEXTECH_BUNDLE_BASE_URL`（旧版同样用不入库的 `endpoints.properties`）。

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use rp_business::hextech::{
    BundleConfig, BundleSnapshot, BundleState, BundleStore, CheckResult, HextechService,
};
use rp_business::http::{HttpError, HttpRequest, HttpResponse, HttpTransport, UreqTransport};
use rp_business::paths::BusinessPaths;
use rp_business::time::SystemClock;
use serde::Serialize;

const USAGE: &str = "\nrp-biz —— RankPeek 本地测试包入口（工位7：其它业务与发布）\n\n\
用法: rp-biz <命令> [选项]\n\n\
命令:\n\
  init           创建数据目录布局（cache/ assets/ reports/ hextech/aramgg/）\n\
  verify         只读校验布局并解析海斗自采数据包（离线，不联网）\n\
  status         读取本地数据包状态\n\
  check          检查并下载数据包；--offline 模拟网络失败，验证离线降级\n\
  assets-index   扫描静态资产目录并写 <root>/assets/index.json（离线）\n\
  assets-verify  按索引校验静态资产（文件数/大小/sha256，离线）\n\
  update-check   检查安装包更新（latest.yml 多源回退 + 缓存降级；不下载/不安装）\n\
  reports-save   导入一份报告 JSON 到 <root>/reports/（原子写）\n\
  reports-list   列出报告（摘要，按创建时间倒序）\n\
  reports-show   查看单份报告（--id）\n\
  reports-delete 删除单份报告（--id）\n\
  modelpack-verify 只读校验模型包 manifest 与 pack 目录一致性（不下载/不解析模型）\n\n\
选项:\n\
  --root <dir>       数据根（默认 RANKPEEK_LOCAL_DATA_ROOT 或旧版默认目录）\n\
  --base-url <url>   数据包分发地址（默认 RANKPEEK_HEXTECH_BUNDLE_BASE_URL）\n\
  --public <dir>     安装包 public 资产目录（assets-* 用，只读）\n\
  --current-version <ver>  update-check 的当前版本（默认 crate 版本）\n\
  --manifest-url <url>     update-check 清单源（可重复，按顺序回退）\n\
  --download-base <url>    update-check 下载基地址（清单无 mirrors 时用）\n\
  --file <path>       reports-save 的报告 JSON 文件\n\
  --id <id>           reports-show/reports-delete 的报告 id\n\
  --kind <kind>       reports-list 过滤类型（pregame/postgame/coach-summary/other）\n\
  --champion <id>     reports-list 过滤英雄\n\
  --limit <n>         reports-list 分页大小（默认 20）\n\
  --offset <n>        reports-list 分页偏移\n\
  --manifest <path>   modelpack-verify 的 manifest.json\n\
  --pack-dir <dir>    modelpack-verify 的 pack 目录\n\
  --active <path>     modelpack-verify 的 active.json（可选）\n\
  --sums <path>       modelpack-verify 的 SHA256SUMS.json（可选）\n\
  --current-app-version <ver>  modelpack-verify 的当前 App 版本（可选）\n\
  --install-id <id>   modelpack-verify 灰度分桶用的安装标识（可选）\n\
  --strict-extra      modelpack-verify 把目录内额外文件判为失败\n\
  --offline          check 时不发任何网络请求，直接走失败降级路径\n\
  --force            check 时无视下载冷却（手动“检查更新”）\n\
  --json             输出 JSON（默认人类可读）\n\
  -h, --help         显示帮助\n";

fn main() -> ExitCode {
    let args = match Args::parse(std::env::args().skip(1).collect()) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("参数错误: {message}");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    if args.help || args.command.is_none() {
        print!("{USAGE}");
        return ExitCode::from(if args.help { 0 } else { 2 });
    }
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("rp-biz 失败: {message}");
            ExitCode::from(2)
        }
    }
}

#[derive(Debug, Default)]
struct Args {
    command: Option<String>,
    root: Option<PathBuf>,
    base_url: Option<String>,
    public_dir: Option<PathBuf>,
    current_version: Option<String>,
    manifest_urls: Vec<String>,
    download_base: Option<String>,
    report_file: Option<PathBuf>,
    report_id: Option<String>,
    report_kind: Option<String>,
    report_champion: Option<u64>,
    limit: Option<usize>,
    offset: Option<usize>,
    manifest_path: Option<PathBuf>,
    pack_dir: Option<PathBuf>,
    active_path: Option<PathBuf>,
    sums_path: Option<PathBuf>,
    install_id: Option<String>,
    strict_extra: bool,
    offline: bool,
    force: bool,
    json: bool,
    help: bool,
}

impl Args {
    fn parse(raw: Vec<String>) -> Result<Self, String> {
        let mut args = Args::default();
        let mut iter = raw.into_iter();
        while let Some(argument) = iter.next() {
            match argument.as_str() {
                "--root" => {
                    let value = iter.next().ok_or("--root 需要参数")?;
                    args.root = Some(PathBuf::from(value));
                }
                "--base-url" => {
                    args.base_url = Some(iter.next().ok_or("--base-url 需要参数")?);
                }
                "--public" => {
                    args.public_dir = Some(PathBuf::from(iter.next().ok_or("--public 需要参数")?));
                }
                "--current-version" => {
                    args.current_version = Some(iter.next().ok_or("--current-version 需要参数")?);
                }
                "--manifest-url" => {
                    args.manifest_urls
                        .push(iter.next().ok_or("--manifest-url 需要参数")?);
                }
                "--download-base" => {
                    args.download_base = Some(iter.next().ok_or("--download-base 需要参数")?);
                }
                "--file" => {
                    args.report_file = Some(PathBuf::from(iter.next().ok_or("--file 需要参数")?));
                }
                "--id" => {
                    args.report_id = Some(iter.next().ok_or("--id 需要参数")?);
                }
                "--kind" => {
                    args.report_kind = Some(iter.next().ok_or("--kind 需要参数")?);
                }
                "--champion" => {
                    let value = iter.next().ok_or("--champion 需要参数")?;
                    args.report_champion = Some(value.parse().map_err(|_| "--champion 需要整数")?);
                }
                "--limit" => {
                    let value = iter.next().ok_or("--limit 需要参数")?;
                    args.limit = Some(value.parse().map_err(|_| "--limit 需要整数")?);
                }
                "--offset" => {
                    let value = iter.next().ok_or("--offset 需要参数")?;
                    args.offset = Some(value.parse().map_err(|_| "--offset 需要整数")?);
                }
                "--manifest" => {
                    args.manifest_path =
                        Some(PathBuf::from(iter.next().ok_or("--manifest 需要参数")?));
                }
                "--pack-dir" => {
                    args.pack_dir = Some(PathBuf::from(iter.next().ok_or("--pack-dir 需要参数")?));
                }
                "--active" => {
                    args.active_path = Some(PathBuf::from(iter.next().ok_or("--active 需要参数")?));
                }
                "--sums" => {
                    args.sums_path = Some(PathBuf::from(iter.next().ok_or("--sums 需要参数")?));
                }
                "--install-id" => {
                    args.install_id = Some(iter.next().ok_or("--install-id 需要参数")?);
                }
                "--strict-extra" => args.strict_extra = true,
                "--offline" => args.offline = true,
                "--force" => args.force = true,
                "--json" => args.json = true,
                "-h" | "--help" => args.help = true,
                other if other.starts_with('-') => {
                    return Err(format!("未知选项 {other}"));
                }
                other => {
                    if args.command.is_some() {
                        return Err(format!("多余的参数 {other}"));
                    }
                    args.command = Some(other.to_string());
                }
            }
        }
        Ok(args)
    }

    fn paths(&self) -> BusinessPaths {
        match &self.root {
            Some(root) => BusinessPaths::new(root),
            None => BusinessPaths::from_env(),
        }
    }
}

fn run(args: &Args) -> Result<u8, String> {
    let command = args.command.as_deref().unwrap_or_default();
    let paths = args.paths();
    match command {
        "init" => run_init(&paths, args.json),
        "verify" => run_verify(&paths, args.json),
        "status" => run_status(&paths, args.json, args.base_url.as_deref()),
        "check" => run_check(&paths, args),
        "assets-index" => run_assets_index(&paths, args),
        "assets-verify" => run_assets_verify(&paths, args),
        "update-check" => run_update_check(&paths, args),
        "reports-save" => run_reports_save(&paths, args),
        "reports-list" => run_reports_list(&paths, args),
        "reports-show" => run_reports_show(&paths, args),
        "reports-delete" => run_reports_delete(&paths, args),
        "modelpack-verify" => run_modelpack_verify(args),
        other => Err(format!("未知命令 {other}")),
    }
}

fn run_init(paths: &BusinessPaths, json: bool) -> Result<u8, String> {
    let init = paths.init().map_err(|error| error.to_string())?;
    if json {
        print_json(&init)?;
    } else {
        println!("数据根: {}", init.root);
        println!("新建目录: {}", init.created.len());
        for path in &init.created {
            println!("  + {path}");
        }
        println!("已存在目录: {}", init.existing.len());
        for path in &init.existing {
            println!("  = {path}");
        }
    }
    Ok(0)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BundleSummary {
    version: String,
    stats_date: Option<String>,
    definitions: usize,
    global_stats: usize,
    champion_stats: usize,
    champion_ids: usize,
    matrices: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyReport {
    layout: rp_business::paths::LayoutReport,
    installed: bool,
    bundle: Option<BundleSummary>,
    state: BundleState,
    warnings: Vec<String>,
}

fn run_verify(paths: &BusinessPaths, json: bool) -> Result<u8, String> {
    let layout = paths.verify();
    let store = BundleStore::new(paths.hextech_bundle_dir());
    let state = store.load_state();
    let installed = store.is_installed();
    let (bundle, warnings) = match store.load() {
        Ok(loaded) => {
            let counts = loaded.bundle.counts();
            let summary = BundleSummary {
                version: loaded.bundle.version.clone(),
                stats_date: loaded.bundle.stats_date.clone(),
                definitions: counts.definitions,
                global_stats: counts.global_stats,
                champion_stats: loaded.bundle.champion_stats.len(),
                champion_ids: loaded.bundle.champion_ids.len(),
                matrices: counts.matrices,
            };
            (Some(summary), loaded.warnings)
        }
        Err(error) => (None, vec![error.to_string()]),
    };
    let report = VerifyReport {
        layout,
        installed,
        bundle,
        state,
        warnings,
    };
    if json {
        print_json(&report)?;
    } else {
        println!("数据根: {}", report.layout.root);
        for dir in &report.layout.dirs {
            println!(
                "  {:<12} exists={:<5} files={:<5} bytes={}",
                dir.name, dir.exists, dir.file_count, dir.bytes
            );
        }
        if let Some(legacy) = &report.layout.legacy_assets {
            println!(
                "  {:<12} exists={:<5} files={:<5} bytes={} (旧版图标缓存，只读兼容)",
                legacy.name, legacy.exists, legacy.file_count, legacy.bytes
            );
        }
        match &report.bundle {
            Some(bundle) => {
                println!("数据包: version={}", bundle.version);
                println!(
                    "  定义={} 全局榜={} 英雄榜={} 英雄id={} 矩阵={} 数据日期={}",
                    bundle.definitions,
                    bundle.global_stats,
                    bundle.champion_stats,
                    bundle.champion_ids,
                    bundle.matrices,
                    bundle.stats_date.as_deref().unwrap_or("-")
                );
            }
            None => println!("数据包: 未安装或不可用"),
        }
        println!(
            "状态: failureCount={} nextCheckAt={} checkedAt={}",
            report.state.failure_count,
            report.state.next_check_at,
            report.state.checked_at.as_deref().unwrap_or("-")
        );
        if report.warnings.is_empty() {
            println!("校验: 通过（无告警）");
        } else {
            println!("校验: {} 条告警", report.warnings.len());
            for warning in &report.warnings {
                println!("  ! {warning}");
            }
        }
    }
    if report.installed && report.bundle.is_some() {
        Ok(0)
    } else {
        Ok(2)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusReport {
    configured: bool,
    installed: bool,
    local_version: Option<String>,
    remote_version: Option<String>,
    updated_at: Option<String>,
    checked_at: Option<String>,
    next_check_at: Option<i64>,
    failure_count: u32,
    definitions: usize,
    global_stats: usize,
    matrices: usize,
    stale: bool,
}

fn run_status(paths: &BusinessPaths, json: bool, base_url: Option<&str>) -> Result<u8, String> {
    let store = BundleStore::new(paths.hextech_bundle_dir());
    let state = store.load_state();
    let installed = store.is_installed();
    let configured = base_url
        .map(|url| !url.trim().is_empty())
        .unwrap_or_else(|| {
            std::env::var(rp_business::hextech::service::BUNDLE_BASE_URL_ENV)
                .map(|url| !url.trim().is_empty())
                .unwrap_or(false)
        });
    let matrices = if state.matrices > 0 {
        state.matrices
    } else {
        store.matrix_file_count()
    };
    let stale = installed
        && (state.failure_count > 0
            || (state.next_check_at > 0 && rp_business::time::now_ms() >= state.next_check_at));
    let report = StatusReport {
        configured,
        installed,
        local_version: state.local_version,
        remote_version: state.remote_version,
        updated_at: state.updated_at,
        checked_at: state.checked_at,
        next_check_at: (state.next_check_at > 0).then_some(state.next_check_at),
        failure_count: state.failure_count,
        definitions: state.definitions,
        global_stats: state.global_stats,
        matrices,
        stale,
    };
    if json {
        print_json(&report)?;
    } else {
        println!("configured={}", report.configured);
        println!("installed={}", report.installed);
        println!(
            "localVersion={}",
            report.local_version.as_deref().unwrap_or("-")
        );
        println!(
            "remoteVersion={}",
            report.remote_version.as_deref().unwrap_or("-")
        );
        println!("updatedAt={}", report.updated_at.as_deref().unwrap_or("-"));
        println!("checkedAt={}", report.checked_at.as_deref().unwrap_or("-"));
        println!(
            "nextCheckAt={}",
            report
                .next_check_at
                .map(rp_business::time::format_iso8601_utc)
                .unwrap_or_else(|| "-".to_string())
        );
        println!("failureCount={}", report.failure_count);
        println!(
            "counts: definitions={} globalStats={} matrices={}",
            report.definitions, report.global_stats, report.matrices
        );
        println!("stale={}", report.stale);
    }
    Ok(0)
}

/// 离线传输层：`check --offline` / `update-check --offline` 用，模拟"网络不可用"。
struct OfflineTransport;

impl HttpTransport for OfflineTransport {
    fn get(&self, _request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        Err(HttpError::Connect(
            "offline mode: network requests are disabled by --offline".to_string(),
        ))
    }
}

/// CLI 传输层选择（真实网络 / 离线模拟），避免泛型分支类型不一致。
enum CliTransport {
    Network(UreqTransport),
    Offline(OfflineTransport),
}

impl HttpTransport for CliTransport {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        match self {
            CliTransport::Network(transport) => transport.get(request),
            CliTransport::Offline(transport) => transport.get(request),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotSummary {
    available: bool,
    stale: bool,
    source: String,
    version: Option<String>,
    definitions: usize,
    global_stats: usize,
    matrices: usize,
    warnings: Vec<String>,
}

fn snapshot_summary(snapshot: &BundleSnapshot) -> SnapshotSummary {
    let (version, definitions, global_stats, matrices) = match &snapshot.bundle {
        Some(bundle) => (
            Some(bundle.version.clone()),
            bundle.counts().definitions,
            bundle.counts().global_stats,
            bundle.counts().matrices,
        ),
        None => (None, 0, 0, 0),
    };
    SnapshotSummary {
        available: snapshot.available,
        stale: snapshot.stale,
        source: match snapshot.source {
            rp_business::hextech::SnapshotSource::Cache => "cache".to_string(),
            rp_business::hextech::SnapshotSource::Missing => "missing".to_string(),
        },
        version,
        definitions,
        global_stats,
        matrices,
        warnings: snapshot.warnings.clone(),
    }
}

fn run_check(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let base_url = args
        .base_url
        .clone()
        .or_else(|| std::env::var(rp_business::hextech::service::BUNDLE_BASE_URL_ENV).ok())
        .unwrap_or_default();
    let store = BundleStore::new(paths.hextech_bundle_dir());
    let config = BundleConfig::new(base_url);
    let result = if args.offline {
        let service = HextechService::new(store, OfflineTransport, Arc::new(SystemClock), config);
        run_service_check(&service, args.force)
    } else {
        let service =
            HextechService::new(store, UreqTransport::new(), Arc::new(SystemClock), config);
        run_service_check(&service, args.force)
    };
    Ok(if result.error.is_some() { 1 } else { 0 })
}

fn run_service_check<T: HttpTransport>(service: &HextechService<T>, force: bool) -> CheckResult {
    let result = service.check(force);
    let snapshot = service.snapshot();
    if result.configured {
        println!(
            "check: updated={} downloaded={} stale={} error={}",
            result.updated,
            result.downloaded,
            result.stale,
            result.error.as_deref().unwrap_or("-")
        );
        println!(
            "status: state={} localVersion={} remoteVersion={} definitions={} globalStats={} matrices={}",
            result.status.state,
            result.status.local_version.as_deref().unwrap_or("-"),
            result.status.remote_version.as_deref().unwrap_or("-"),
            result.status.definitions,
            result.status.global_stats,
            result.status.matrices
        );
    } else {
        println!("check: 未配置分发地址（--base-url 或 RANKPEEK_HEXTECH_BUNDLE_BASE_URL）");
    }
    let summary = snapshot_summary(&snapshot);
    println!(
        "offline snapshot: available={} stale={} source={} version={} definitions={} matrices={}",
        summary.available,
        summary.stale,
        summary.source,
        summary.version.as_deref().unwrap_or("-"),
        summary.definitions,
        summary.matrices
    );
    for warning in &summary.warnings {
        println!("  ! {warning}");
    }
    result
}

fn asset_roots(
    paths: &BusinessPaths,
    public_dir: Option<&PathBuf>,
) -> Result<Vec<(String, PathBuf)>, String> {
    let mut roots = Vec::new();
    let legacy = paths.legacy_game_assets_dir();
    if legacy.is_dir() {
        roots.push((rp_business::assets::SOURCE_LEGACY_LCU.to_string(), legacy));
    }
    if let Some(public) = public_dir {
        if !public.is_dir() {
            return Err(format!("--public 目录不存在: {}", public.display()));
        }
        roots.push((
            rp_business::assets::SOURCE_PUBLIC.to_string(),
            public.clone(),
        ));
    }
    if roots.is_empty() {
        return Err(
            "没有可索引的资产目录：--root 下 game-assets/lcu 不存在，且未提供 --public".to_string(),
        );
    }
    Ok(roots)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AssetsIndexReport {
    index_path: String,
    schema_version: u32,
    generated_at: String,
    roots: Vec<rp_business::assets::AssetRootSummary>,
    counts: std::collections::BTreeMap<String, usize>,
    total_entries: usize,
    total_bytes: u64,
    fingerprint: String,
}

fn run_assets_index(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let roots = asset_roots(paths, args.public_dir.as_ref())?;
    let index = rp_business::assets::build_index(&roots, rp_business::time::now_ms())
        .map_err(|error| error.to_string())?;
    let index_path = paths.assets_dir().join(rp_business::assets::INDEX_FILE);
    rp_business::assets::write_index(&index_path, &index).map_err(|error| error.to_string())?;
    let report = AssetsIndexReport {
        index_path: index_path.to_string_lossy().into_owned(),
        schema_version: index.schema_version,
        generated_at: index.generated_at,
        roots: index.roots,
        counts: index.counts,
        total_entries: index.entries.len(),
        total_bytes: index.total_bytes,
        fingerprint: index.fingerprint,
    };
    if args.json {
        print_json(&report)?;
    } else {
        println!("索引: {}", report.index_path);
        println!("生成时间: {}", report.generated_at);
        for root in &report.roots {
            println!(
                "  {:<20} entries={:<6} bytes={:<12} sha256={}",
                root.source, root.entries, root.bytes, root.fingerprint
            );
        }
        println!(
            "合计: entries={} bytes={} fingerprint={}",
            report.total_entries, report.total_bytes, report.fingerprint
        );
        let counts: Vec<String> = report
            .counts
            .iter()
            .map(|(kind, count)| format!("{kind}={count}"))
            .collect();
        println!("类别: {}", counts.join(" "));
    }
    Ok(0)
}

fn run_assets_verify(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let index_path = paths.assets_dir().join(rp_business::assets::INDEX_FILE);
    let index = rp_business::assets::read_index(&index_path)
        .map_err(|error| format!("读取索引失败（先跑 assets-index）: {error}"))?;
    let roots = asset_roots(paths, args.public_dir.as_ref())?;
    let report = rp_business::assets::verify_index(&index_path, &index, &roots)
        .map_err(|error| error.to_string())?;
    if args.json {
        print_json(&report)?;
    } else {
        println!("索引: {}", report.index_path);
        println!("校验条目: {}", report.checked);
        println!(
            "缺失={} 大小不符={} 哈希不符={} 索引外新增={}",
            report.missing.len(),
            report.size_mismatch.len(),
            report.hash_mismatch.len(),
            report.unexpected.len()
        );
        for path in &report.missing {
            println!("  ! 缺失 {path}");
        }
        for path in &report.size_mismatch {
            println!("  ! 大小不符 {path}");
        }
        for path in &report.hash_mismatch {
            println!("  ! 哈希不符 {path}");
        }
        for path in &report.unexpected {
            println!("  + 索引外新增 {path}");
        }
        println!("结果: {}", if report.ok { "通过" } else { "不通过" });
    }
    Ok(if report.ok { 0 } else { 2 })
}

fn run_update_check(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let mut config = if args.manifest_urls.is_empty() {
        rp_business::update::UpdateConfig::from_env()
    } else {
        rp_business::update::UpdateConfig::new(args.manifest_urls.clone())
    };
    if let Some(download_base) = &args.download_base {
        config = config.with_download_base(download_base);
    }
    let current_version = args
        .current_version
        .clone()
        .unwrap_or_else(|| rp_business::APP_VERSION.to_string());
    let cache = rp_business::cache::FileCache::new(paths.cache_dir());
    let transport = if args.offline {
        CliTransport::Offline(OfflineTransport)
    } else {
        CliTransport::Network(UreqTransport::new())
    };
    let checker = rp_business::update::UpdateChecker::new(transport, config).with_cache(cache);
    let outcome = checker.check(&current_version);
    if args.json {
        print_json(&outcome)?;
    } else {
        println!("configured={}", outcome.configured);
        println!("currentVersion={}", outcome.current_version);
        println!(
            "remoteVersion={}",
            outcome.remote_version.as_deref().unwrap_or("-")
        );
        match &outcome.update {
            Some(update) => {
                println!("update: version={} url={}", update.version, update.url);
                println!("  mirrors={:?}", update.mirrors);
                println!(
                    "  sha512={} size={:?}",
                    update.sha512.as_deref().unwrap_or("-"),
                    update.size
                );
            }
            None => println!("update: 无（已是最新或未取到清单）"),
        }
        println!(
            "stale={} sourcesTried={}",
            outcome.stale, outcome.sources_tried
        );
        for error in &outcome.errors {
            println!("  ! {error}");
        }
    }
    Ok(if outcome.remote_version.is_some() {
        0
    } else {
        1
    })
}

fn report_store(paths: &BusinessPaths) -> rp_business::reports::ReportStore {
    rp_business::reports::ReportStore::new(paths.reports_dir())
}

fn run_reports_save(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let file = args
        .report_file
        .as_ref()
        .ok_or("reports-save 需要 --file <报告 JSON>")?;
    let raw = std::fs::read_to_string(file)
        .map_err(|error| format!("读取 {} 失败: {error}", file.display()))?;
    let record: rp_business::reports::ReportRecord =
        serde_json::from_str(&raw).map_err(|error| format!("报告 JSON 解析失败: {error}"))?;
    let path = report_store(paths)
        .save(&record)
        .map_err(|error| error.to_string())?;
    println!("已保存报告: {}", path.display());
    Ok(0)
}

fn run_reports_list(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let mut query = rp_business::reports::ReportQuery::new();
    if let Some(kind) = &args.report_kind {
        let kind = rp_business::reports::ReportKind::parse(kind)
            .ok_or_else(|| format!("未知报告类型: {kind}"))?;
        query = query.with_kind(kind);
    }
    if let Some(champion_id) = args.report_champion {
        query = query.with_champion(champion_id);
    }
    if args.limit.is_some() || args.offset.is_some() {
        query = query.with_page(args.limit.unwrap_or(20), args.offset.unwrap_or(0));
    }
    let list = report_store(paths)
        .list(&query)
        .map_err(|error| error.to_string())?;
    if args.json {
        print_json(&list)?;
    } else {
        println!("报告数: {}（当前页 {}）", list.total, list.items.len());
        for item in &list.items {
            println!(
                "  {} [{}] {} (champion={:?}, contentChars={})",
                item.id,
                item.kind.as_str(),
                item.title,
                item.champion_id,
                item.content_chars
            );
        }
        for warning in &list.warnings {
            println!("  ! {warning}");
        }
    }
    Ok(0)
}

fn run_reports_show(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let id = args.report_id.as_deref().ok_or("reports-show 需要 --id")?;
    let record = report_store(paths)
        .load(id)
        .map_err(|error| error.to_string())?;
    if args.json {
        print_json(&record)?;
    } else {
        println!(
            "{} [{}] created={} champion={:?} provider={:?} model={:?}",
            record.title,
            record.kind.as_str(),
            rp_business::reports::format_created_at(&record),
            record.champion_id,
            record.provider,
            record.model
        );
        println!("---");
        println!("{}", record.content);
    }
    Ok(0)
}

fn run_reports_delete(paths: &BusinessPaths, args: &Args) -> Result<u8, String> {
    let id = args
        .report_id
        .as_deref()
        .ok_or("reports-delete 需要 --id")?;
    let deleted = report_store(paths)
        .delete(id)
        .map_err(|error| error.to_string())?;
    println!("deleted={deleted} id={id}");
    Ok(if deleted { 0 } else { 1 })
}

fn run_modelpack_verify(args: &Args) -> Result<u8, String> {
    let manifest_path = args
        .manifest_path
        .as_ref()
        .ok_or("modelpack-verify 需要 --manifest <manifest.json>")?;
    let pack_dir = args
        .pack_dir
        .as_ref()
        .ok_or("modelpack-verify 需要 --pack-dir <目录>")?;
    let manifest_raw = std::fs::read_to_string(manifest_path)
        .map_err(|error| format!("读取 {} 失败: {error}", manifest_path.display()))?;
    let manifest = rp_business::modelpack::AnyPackManifest::parse(&manifest_raw)
        .map_err(|error| error.to_string())?;
    let active = match &args.active_path {
        Some(path) => {
            let raw = std::fs::read_to_string(path)
                .map_err(|error| format!("读取 {} 失败: {error}", path.display()))?;
            Some(
                rp_business::modelpack::ActivePackState::parse(&raw)
                    .map_err(|error| error.to_string())?,
            )
        }
        None => None,
    };
    let sums = match &args.sums_path {
        Some(path) => {
            let raw = std::fs::read_to_string(path)
                .map_err(|error| format!("读取 {} 失败: {error}", path.display()))?;
            Some(
                rp_business::modelpack::BaselineSums::parse(&raw)
                    .map_err(|error| error.to_string())?,
            )
        }
        None => None,
    };
    let options = rp_business::modelpack::PackVerifyOptions {
        strict_extra: args.strict_extra,
        ..rp_business::modelpack::PackVerifyOptions::default()
    };
    let report = rp_business::modelpack::check_pack(
        &manifest,
        pack_dir,
        active.as_ref(),
        sums.as_ref(),
        args.current_version.as_deref(),
        args.install_id.as_deref(),
        &options,
    )
    .map_err(|error| error.to_string())?;
    if args.json {
        print_json(&report)?;
    } else {
        println!(
            "manifest: kind={} version={} packId={:?}",
            report.manifest_kind, report.version, report.pack_id
        );
        println!(
            "appVersionOk={:?} rolloutIncluded={:?}",
            report.app_version_ok, report.rollout_included
        );
        if let Some(active) = &report.active {
            println!(
                "active: relation={:?} packIdMatches={} filesMatch={}",
                active.relation, active.pack_id_matches, active.files_match
            );
        }
        let verification = &report.verification;
        println!(
            "files: checked={} missing={} sizeMismatch={} hashMismatch={} unexpected={}",
            verification.checked,
            verification.missing.len(),
            verification.size_mismatch.len(),
            verification.hash_mismatch.len(),
            verification.unexpected.len()
        );
        for path in &verification.missing {
            println!("  ! 缺失 {path}");
        }
        for path in &verification.size_mismatch {
            println!("  ! 大小不符 {path}");
        }
        for path in &verification.hash_mismatch {
            println!("  ! 哈希不符 {path}");
        }
        for path in &verification.unexpected {
            println!("  + 目录内额外文件 {path}");
        }
        if let Some(sums) = &report.sums {
            println!(
                "sums: checked={} mismatches={} missingInSums={} extraInSums={} ok={}",
                sums.checked,
                sums.mismatches.len(),
                sums.missing_in_sums.len(),
                sums.extra_in_sums.len(),
                sums.ok
            );
        }
        println!("结果: {}", if report.ok { "通过" } else { "不通过" });
    }
    Ok(if report.ok { 0 } else { 2 })
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    println!("{text}");
    Ok(())
}
