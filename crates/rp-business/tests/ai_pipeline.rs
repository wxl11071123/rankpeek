//! AI 全链路集成验收：本地 mock OpenAI 服务 -> Provider 配置 -> 四类报告生成 -> 报告落盘 -> 重开读取 -> 成本/run。
//!
//! 不联网：mock 服务是 std 实现的 loopback HTTP（examples/ai_mock_server 同款后端）；
//! Provider 配置/报告/run/成本全部写在临时数据根，测试结束删除。

use std::path::PathBuf;

use rp_business::ai::coach::{
    build_coach_summary_request, CoachAccountInput, CoachMatchInput, CoachSummaryInput,
};
use rp_business::ai::mock_server::{MockServer, MockServerConfig};
use rp_business::ai::provider::{AiProviderStore, SaveAiProviderSettingsRequest};
use rp_business::ai::runs::AiRunStore;
use rp_business::ai::service::{
    AiAnalysisService, AiServiceConfig, CoachSummaryAnalysisRequest, PostgameAnalysisRequest,
    PregameAnalysisRequest,
};
use rp_business::http::UreqTransport;
use rp_business::paths::BusinessPaths;
use rp_business::reports::{ReportKind, ReportQuery, ReportStore};

fn temp_root(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("rp-biz-ai-pipeline-{tag}-{unique}"));
    std::fs::create_dir_all(&dir).expect("create temp root");
    dir
}

fn spawn(content: &str) -> &'static MockServer {
    let server = MockServer::spawn(MockServerConfig {
        content: content.to_string(),
        models: vec!["deepseek-v4-flash".to_string()],
        ..MockServerConfig::default()
    })
    .expect("mock server");
    Box::leak(Box::new(server))
}

fn configure_provider(store: &AiProviderStore, base_url: &str) {
    store
        .save_settings(&SaveAiProviderSettingsRequest {
            enabled: true,
            provider_id: "deepseek".to_string(),
            base_url: format!("{base_url}/v1"),
            model: "deepseek-v4-flash".to_string(),
            api_key: Some("sk-mock-pipeline-123456".to_string()),
            ..SaveAiProviderSettingsRequest::default()
        })
        .expect("save provider settings");
}

#[test]
fn four_report_types_round_trip_on_disk() {
    let root = temp_root("four");
    let paths = BusinessPaths::new(&root);
    let provider_store = AiProviderStore::default_in(&paths.user_aux_dir());
    let service = AiAnalysisService::new(UreqTransport, AiServiceConfig::from_paths(&paths));

    // 1) 电子教练（coach-summary）
    let coach_server = spawn(
        "{\"title\":\"近20局稳定上分\",\"summary\":\"整体稳定\",\"verdict\":{\"label\":\"稳健\",\"score\":72,\"confidence\":\"high\",\"summary\":\"保持\"},\"keyFindings\":[],\"trainingPlan\":[],\"championAdvice\":[],\"chartBlocks\":[],\"warnings\":[]}",
    );
    configure_provider(&provider_store, coach_server.base_url());
    let coach = service
        .generate_coach_summary(&CoachSummaryAnalysisRequest {
            input_hash: "pipeline-coach".to_string(),
            snapshot_schema_version: "coach_summary_input_snapshot.v1".to_string(),
            prompt_version: "coach_summary.prompt.v4".to_string(),
            data_quality_confidence: "high".to_string(),
            system_prompt: "You are a coach summarizer.".to_string(),
            user_prompt: "Analyze snapshot.".to_string(),
        })
        .expect("coach");
    assert_eq!(coach.report.kind, ReportKind::CoachSummary);

    // 2) 赛前分析（pregame NDJSON）
    let pregame_server = spawn(
        "{\"playerKey\":\"ally-1\",\"label\":\"上等马\",\"tone\":\"carry\",\"text\":\"状态很好。\"}\n{\"playerKey\":\"ally-2\",\"label\":\"中等马\",\"tone\":\"stable\",\"text\":\"稳定。\"}",
    );
    configure_provider(&provider_store, pregame_server.base_url());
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
    assert_eq!(pregame.report.kind, ReportKind::Pregame);

    // 3) 赛后复盘（postgame review）
    let review_server = spawn(
        "{\"schemaVersion\":\"postgame_review_result.v1\",\"levels\":[{\"label\":\"夯\",\"players\":[{\"playerRef\":\"你｜我方打野｜凯隐\",\"championName\":\"凯隐\",\"phrase\":\"节奏发动机\"}]},{\"label\":\"顶级\",\"players\":[]},{\"label\":\"人上人\",\"players\":[]},{\"label\":\"NPC\",\"players\":[]},{\"label\":\"拉完了\",\"players\":[]}],\"summary\":\"节奏领先。\"}",
    );
    configure_provider(&provider_store, review_server.base_url());
    let review = service
        .analyze_postgame(&PostgameAnalysisRequest {
            mode: "review".to_string(),
            snapshot_schema_version: "postgame_snapshot.v1".to_string(),
            snapshot: Some(serde_json::json!({
                "analysisBrief": {"matchFacts": ["对局：排位 420"], "playerFacts": ["【你｜我方打野｜凯隐】"]}
            })),
            match_context: None,
        })
        .expect("review");
    assert_eq!(review.report.kind, ReportKind::Postgame);

    // 4) 夸夸机（postgame praise -> ReportKind::Other）
    let praise_server = spawn(
        "{\"schemaVersion\":\"postgame_praise_result.v1\",\"headline\":\"这把你就是主角\",\"paragraphs\":[\"你的凯隐从一级就开始带节奏。\"]}",
    );
    configure_provider(&provider_store, praise_server.base_url());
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
    assert_eq!(praise.report.kind, ReportKind::Other);
    assert!(praise.report.content.contains("这把你就是主角"));

    // 报告：4 条全部落盘，可按 kind 过滤
    let report_store = ReportStore::new(paths.reports_dir());
    let all = report_store
        .list(&ReportQuery::new().with_page(50, 0))
        .expect("list");
    assert_eq!(all.total, 4, "四类报告都应落盘");
    assert_eq!(
        report_store
            .list(&ReportQuery::new().with_kind(ReportKind::CoachSummary))
            .expect("coach")
            .total,
        1
    );
    assert_eq!(
        report_store
            .list(&ReportQuery::new().with_kind(ReportKind::Pregame))
            .expect("pregame")
            .total,
        1
    );
    assert_eq!(
        report_store
            .list(&ReportQuery::new().with_kind(ReportKind::Postgame))
            .expect("postgame")
            .total,
        1
    );
    assert_eq!(
        report_store
            .list(&ReportQuery::new().with_kind(ReportKind::Other))
            .expect("praise")
            .total,
        1
    );

    // 模拟应用重启：独立 store 重新打开，内容/结构化/用量完整
    for outcome in [&coach, &pregame, &review, &praise] {
        let path = outcome.report_path.as_ref().expect("report path");
        assert!(path.is_file(), "{} 不存在", path.display());
        let reloaded = ReportStore::new(paths.reports_dir())
            .load(&outcome.report.id)
            .expect("reload");
        assert_eq!(reloaded.id, outcome.report.id);
        assert_eq!(reloaded.kind, outcome.report.kind);
        assert_eq!(reloaded.title, outcome.report.title);
        assert_eq!(reloaded.provider.as_deref(), Some("deepseek"));
        assert!(!reloaded.content.is_empty());
        assert!(reloaded.usage.prompt_tokens > 0);
        assert!(outcome.report.structured.is_some());
        assert!(outcome.cost.total_cny.unwrap_or_default() > 0.0);
    }

    // run 记录：4 条 succeeded，可按 endpoint 过滤
    let run_store = AiRunStore::default_in(&paths.user_aux_dir());
    let runs = run_store.list(None, Some("succeeded"), 50, 0);
    assert_eq!(runs.total, 4);
    assert_eq!(run_store.list(Some("coach-summary"), None, 50, 0).total, 1);
    assert_eq!(run_store.list(Some("pregame"), None, 50, 0).total, 1);
    assert_eq!(run_store.list(Some("postgame"), None, 50, 0).total, 2);

    // 成本：coach 1 / pregame 1 / postgame 2（含夸夸机）
    let cost = service.cost_summary();
    assert_eq!(cost.coach_count, 1);
    assert_eq!(cost.pregame_count, 1);
    assert_eq!(cost.postgame_count, 2);
    assert!(cost.today_total_cny > 0.0);

    // mock 服务确实收到了 4 次 chat 请求，且都带 Bearer
    for server in [coach_server, pregame_server, review_server, praise_server] {
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].path.contains("/chat/completions"));
        assert!(requests[0].header("authorization").is_some());
        assert_eq!(requests[0].json().expect("json")["stream"], true);
    }

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn coach_builder_request_generates_and_reopens_report() {
    let root = temp_root("coach-builder");
    let paths = BusinessPaths::new(&root);
    let provider_store = AiProviderStore::default_in(&paths.user_aux_dir());
    let server = MockServer::spawn(MockServerConfig {
        auto_content: true,
        ..MockServerConfig::default()
    })
    .expect("mock server");
    let server = Box::leak(Box::new(server));
    configure_provider(&provider_store, server.base_url());

    let matches: Vec<CoachMatchInput> = (0..21)
        .map(|index| CoachMatchInput {
            game_id: 20_000 + index,
            queue_id: if index == 20 { 2400 } else { 420 },
            game_creation_ms: 1_800_000_000_000 + index * 1_000,
            win: index % 2 == 0,
            champion_id: 141,
            champion_name: Some("凯隐".to_string()),
            kills: 8,
            deaths: 2,
            assists: 10,
            team_kills: Some(30),
            game_duration_secs: 1_800,
            total_minions_killed: 180,
            gold_earned: 12_000,
            total_damage_dealt_to_champions: 24_000,
            vision_score: Some(24),
            damage_share: Some(0.28),
            gold_diff_15: Some(650),
            rp_index: Some(6.4),
            rp_trend_label: Some("稳稳当当不掉线".to_string()),
            team_position: Some("JUNGLE".to_string()),
            items: vec![6655],
            ..CoachMatchInput::default()
        })
        .collect();
    let build = build_coach_summary_request(&CoachSummaryInput {
        account: CoachAccountInput {
            account_key: "puuid-pipeline-coach".to_string(),
            ..CoachAccountInput::default()
        },
        matches,
        options: Default::default(),
    })
    .expect("build coach request");
    assert_eq!(build.match_count, 20, "海斗应被过滤");

    let service = AiAnalysisService::new(UreqTransport, AiServiceConfig::from_paths(&paths));
    let outcome = service
        .generate_coach_summary(&build.request)
        .expect("generate coach");
    assert_eq!(outcome.report.kind, ReportKind::CoachSummary);
    assert_eq!(
        outcome.report.structured.as_ref().expect("structured")["inputHash"],
        build.input_hash
    );
    assert_eq!(
        outcome.report.structured.as_ref().expect("structured")["schemaVersion"],
        "coach_summary_report.v1"
    );
    let reloaded = ReportStore::new(paths.reports_dir())
        .load(&outcome.report.id)
        .expect("reload coach report");
    assert_eq!(reloaded.id, outcome.report.id);
    assert!(reloaded.content.contains("近20局稳定上分"));
    // mock 只收到 1 次请求（builder 不额外发请求）
    assert_eq!(server.requests().len(), 1);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn report_save_failure_is_reported_as_not_saved() {
    // 任务5：写盘失败场景。把 reports 路径占成普通文件，ReportStore.save 必然失败；
    // 生成仍返回 Ok，但 saved()=false + save_failure_message 有值，调用方（首页）据此显示 Failed。
    let root = temp_root("save-fail");
    let paths = BusinessPaths::new(&root);
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(paths.reports_dir(), b"not a directory").expect("occupy reports path");
    let provider_store = AiProviderStore::default_in(&paths.user_aux_dir());
    let server = MockServer::spawn(MockServerConfig {
        auto_content: true,
        ..MockServerConfig::default()
    })
    .expect("mock server");
    let server = Box::leak(Box::new(server));
    configure_provider(&provider_store, server.base_url());
    let service = AiAnalysisService::new(UreqTransport, AiServiceConfig::from_paths(&paths));
    let outcome = service
        .generate_coach_summary(&CoachSummaryAnalysisRequest {
            input_hash: "save-fail".to_string(),
            snapshot_schema_version: "coach_summary_input_snapshot.v1".to_string(),
            prompt_version: "coach_summary.prompt.v4".to_string(),
            data_quality_confidence: "high".to_string(),
            system_prompt: "You are a coach summarizer.".to_string(),
            user_prompt: "Analyze snapshot.".to_string(),
        })
        .expect("generation itself still returns outcome");
    assert!(!outcome.saved(), "写盘失败时 saved() 必须为 false");
    assert!(
        outcome
            .save_failure_message()
            .is_some_and(|message| !message.is_empty()),
        "必须带落盘失败原因"
    );
    // run 仍记录为 succeeded（模型调用成功），首页必须依据 saved() 而非 run.status。
    assert_eq!(outcome.run.status, "succeeded");
    assert!(!paths.reports_dir().is_dir(), "reports 仍是占位文件");
    // mock 只收到 1 次请求
    assert_eq!(server.requests().len(), 1);
    std::fs::remove_dir_all(&root).ok();
}
