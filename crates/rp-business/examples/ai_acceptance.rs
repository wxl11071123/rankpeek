//! AI 全链路验收脚本（配合 examples/ai_mock_server 使用，不联网）。
//!
//! 用法：
//!   cargo run -p rp-business --example ai_acceptance -- --base-url http://127.0.0.1:8123/v1 --data-root D:\temp\rp-ai-accept
//!
//! 步骤：写 Provider 配置 -> 生成四类报告（coach/pregame/review/praise）-> 从磁盘重新读取报告
//! -> 打印 run/成本汇总与每份报告的 id/kind/大小/标题；全部成功退出码 0，否则 1。
//! 证据：stdout 每行 CSV 风格，可直接重定向保存（含本进程 PID、报告路径、run 数、成本）。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rp_business::ai::provider::{AiProviderStore, SaveAiProviderSettingsRequest};
use rp_business::ai::runs::AiRunStore;
use rp_business::ai::service::{
    AiAnalysisService, AiServiceConfig, CoachSummaryAnalysisRequest, PostgameAnalysisRequest,
    PregameAnalysisRequest,
};
use rp_business::http::UreqTransport;
use rp_business::paths::BusinessPaths;
use rp_business::reports::{ReportMatchContext, ReportStore};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|value| value == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base_url =
        arg(&args, "--base-url").unwrap_or_else(|| "http://127.0.0.1:8123/v1".to_string());
    let data_root = arg(&args, "--data-root").unwrap_or_else(|| {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!("rp-ai-accept-{unique}"))
            .to_string_lossy()
            .into_owned()
    });
    let model = arg(&args, "--model").unwrap_or_else(|| "deepseek-v4-flash".to_string());
    let api_key = arg(&args, "--api-key").unwrap_or_else(|| "sk-mock-accept-123456".to_string());
    let root = PathBuf::from(&data_root);
    let paths = BusinessPaths::new(&root);
    let provider_store = AiProviderStore::default_in(&paths.user_aux_dir());
    provider_store
        .save_settings(&SaveAiProviderSettingsRequest {
            enabled: true,
            provider_id: "deepseek".to_string(),
            base_url: base_url.clone(),
            model: model.clone(),
            api_key: Some(api_key),
            ..SaveAiProviderSettingsRequest::default()
        })
        .expect("save provider settings");

    let service = AiAnalysisService::new(
        UreqTransport,
        AiServiceConfig::from_paths(&paths).with_timeout(Duration::from_secs(30)),
    );
    let started = Instant::now();
    let pid = std::process::id();
    println!("pid,{pid}");
    println!("data_root,{data_root}");
    println!("base_url,{base_url}");

    let coach = service
        .generate_coach_summary(&CoachSummaryAnalysisRequest {
            input_hash: "accept-coach".to_string(),
            snapshot_schema_version: "coach_summary_input_snapshot.v1".to_string(),
            prompt_version: "coach_summary.prompt.v4".to_string(),
            data_quality_confidence: "high".to_string(),
            system_prompt: "You are a coach summarizer.".to_string(),
            user_prompt: "Analyze snapshot.".to_string(),
        })
        .expect("coach summary");
    let pregame = service
        .analyze_pregame(&PregameAnalysisRequest {
            mode: "teammate".to_string(),
            champion_id: Some(141),
            ally_team_tags: vec!["我方：凯隐 打野".to_string()],
            snapshot_schema_version: "pregame_snapshot.v1".to_string(),
            snapshot: Some(serde_json::json!({
                "selectedPlayers": [{"playerKey": "ally-1"}, {"playerKey": "ally-2"}]
            })),
            ..PregameAnalysisRequest::default()
        })
        .expect("pregame");
    let review = service
        .analyze_postgame(&PostgameAnalysisRequest {
            mode: "review".to_string(),
            snapshot_schema_version: "postgame_snapshot.v1".to_string(),
            snapshot: Some(serde_json::json!({
                "analysisBrief": {"matchFacts": ["对局：排位 420"], "playerFacts": ["【你｜我方打野｜凯隐】"]}
            })),
            // 历史卡 .report-context 证据：旧版客户端保存 postgameRun.match，新版由请求可选携带。
            match_context: Some(ReportMatchContext {
                match_id: Some("NA1_accept_0001".to_string()),
                win: Some(true),
                queue_id: Some(420),
                queue_name: Some("单双排".to_string()),
                position: Some("JUNGLE".to_string()),
                champion_id: Some(141),
                champion_name: Some("凯隐".to_string()),
                kills: Some(9),
                deaths: Some(2),
                assists: Some(11),
            }),
        })
        .expect("postgame review");
    let praise = service
        .analyze_postgame(&PostgameAnalysisRequest {
            mode: "praise".to_string(),
            snapshot_schema_version: "postgame_snapshot.v1".to_string(),
            snapshot: Some(serde_json::json!({
                "analysisBrief": {"matchFacts": ["对局：排位 420"], "playerFacts": ["【你｜我方打野｜凯隐】"]}
            })),
            match_context: None,
        })
        .expect("praise");

    let report_store = ReportStore::new(paths.reports_dir());
    for outcome in [&coach, &pregame, &review, &praise] {
        let reloaded = report_store
            .load(&outcome.report.id)
            .expect("reload report from disk");
        let path = outcome
            .report_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        println!(
            "report,{},{:?},{},{},{},{}",
            outcome.report.id,
            outcome.report.kind,
            reloaded.title,
            bytes,
            path,
            outcome.report.structured.is_some()
        );
    }
    let runs = AiRunStore::default_in(&paths.user_aux_dir()).list(None, Some("succeeded"), 50, 0);
    let cost = service.cost_summary();
    println!("runs_succeeded,{}", runs.total);
    println!("cost_today_cny,{:.8}", cost.today_total_cny);
    println!("cost_coach,{}", cost.coach_count);
    println!("cost_pregame,{}", cost.pregame_count);
    println!("cost_postgame,{}", cost.postgame_count);
    println!("elapsed_ms,{}", started.elapsed().as_millis());
    println!("RESULT,OK");
}
