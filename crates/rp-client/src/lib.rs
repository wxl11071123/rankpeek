//! LCU 连接层（工位1）。
//!
//! 职责：发现本机 LCU（LeagueClientUx.exe）凭据 → 探活 → 事件订阅 + 轮询 → 断线重连，
//! 通过 [LcuWatcher] 用 [std::sync::mpsc] 发布 [rp_core::client::ClientSnapshot]。
//!
//! 凭据获取方式（2026-12-01 本机实测，与已安装版 RP 1.6.1 一致）：
//! 1. CreateToolhelp32Snapshot 枚举进程，找 LeagueClientUx.exe；
//! 2. OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)；
//! 3. NtQueryInformationProcess(ProcessCommandLineInformation=60) 读命令行；
//! 4. 解析 --app-port / --remoting-auth-token，逐个候选端口探活
//!    /lol-gameflow/v1/gameflow-phase，只采用返回 200 的端口。
//!
//! 阶段2：WSS 事件订阅（OnJsonApiEvent）事件优先、1s 轮询兜底；WSS 断开自动重连。
//!
//! 约束：
//! - token 只在本 crate 内部使用，不进入快照、不写日志、不落盘；
//! - 只请求 127.0.0.1，忽略 LCU 自签证书；不读进程内存、不扫描全部 PID。
//!
//! 证据与风险见 docs/research/lcu-connection.md。

pub mod auth;
pub mod backend;
pub mod bp_strength;
pub mod event;
mod event_stream;
pub mod live_client;
pub mod opgg;
pub mod parse;
pub mod query;
mod sgp;
pub mod sidecar;
pub mod timeline;
pub mod watcher;
mod win;

pub use auth::LcuAuth;
pub use backend::{LcuBackend, LcuError, WindowsLcuBackend};
pub use event::LcuEvent;
pub use live_client::{
    LiveActivePlayer, LiveClientBackend, LiveGameData, LiveItem, LivePlayer, WindowsLiveClient,
};
pub use opgg::{
    offline_detail, offline_list, parse_detail_response, parse_list_response, OpggBuildOption,
    OpggChampionDetail, OpggChampionList, OpggChampionListItem, OpggCounter, OpggError,
    OpggPositionStats, OpggStats, OFFLINE_SOURCE_LABEL,
};
pub use query::{AccountRef, MatchSummary, Profile, QueryError};
pub use sidecar::{ChampSelectPlayerInfo, LcuSidecar, SummonerBrief};
pub use watcher::{EventSourceMode, LcuWatcher, WatcherConfig, WatcherSources};
