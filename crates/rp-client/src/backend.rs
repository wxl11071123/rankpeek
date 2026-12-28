//! LCU 后端抽象：真实实现（Win32 + WinHTTP）与测试注入点。

use std::sync::Arc;

use crate::auth::{self, LcuAuth};
use crate::win;

/// LCU 进程名。
pub const LCU_PROCESS_NAME: &str = "LeagueClientUx.exe";
/// 探活端点（Riot Client 端口对 /lol-* 返回 404，用它区分真假 LCU）。
pub const PHASE_PATH: &str = "/lol-gameflow/v1/gameflow-phase";
/// 当前账号端点。
pub const SUMMONER_PATH: &str = "/lol-summoner/v1/current-summoner";
/// gameflow 会话（queue id；国服大厅态可能 404，属正常）。
pub const SESSION_PATH: &str = "/lol-gameflow/v1/session";
/// 选人会话（仅 ChampSelect 阶段有）。
pub const CHAMP_SELECT_PATH: &str = "/lol-champ-select/v1/session";
/// 段位统计前缀（后接 puuid）。
pub const RANKED_STATS_PREFIX: &str = "/lol-ranked/v1/ranked-stats/";
/// 头像资源（后接 profileIconId，.jpg 为 LCU 实际提供格式）。
pub const PROFILE_ICON_ASSET_PREFIX: &str = "/lol-game-data/assets/v1/profile-icons/";
/// 一次最多探几个候选（外服异常启动链候选可能更多，别把首连拖长）。
const PROBE_MAX_CANDIDATES: usize = 3;
/// 探活超时（毫秒）。
const PROBE_TIMEOUT_MS: u32 = 1_500;

/// LCU 层错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LcuError {
    #[error("LCU HTTP 请求失败")]
    Http,
    #[error("LCU 返回非预期状态码 {0}")]
    Status(u16),
}

/// 连接层依赖的 LCU 能力；测试可注入假实现。
pub trait LcuBackend: Send + Sync {
    /// 发现可用凭据：枚举 LeagueClientUx 命令行 → 候选端口逐个探活 → 只返回 200 的端口。
    fn discover(&self) -> Option<LcuAuth>;
    /// 对 LCU 发只读 GET，返回 (状态码, body)。
    fn get(&self, auth: &LcuAuth, path: &str) -> Result<(u16, String), LcuError>;
}

/// 真实实现：Win32 发现 + WinHTTP 访问。
#[derive(Debug, Clone, Copy)]
pub struct WindowsLcuBackend {
    pub timeout_ms: u32,
}

impl Default for WindowsLcuBackend {
    fn default() -> Self {
        Self {
            timeout_ms: PROBE_TIMEOUT_MS,
        }
    }
}

impl LcuBackend for WindowsLcuBackend {
    fn discover(&self) -> Option<LcuAuth> {
        let mut candidates: Vec<LcuAuth> = Vec::new();
        for (pid, command_line) in win::process_command_lines(LCU_PROCESS_NAME) {
            candidates.extend(auth::candidates_from_command_line(&command_line, Some(pid)));
            if let Some(install_directory) =
                auth::extract_flag_value(&command_line, "install-directory")
            {
                let lockfile_path = std::path::Path::new(&install_directory).join("lockfile");
                if let Ok(content) = std::fs::read_to_string(&lockfile_path) {
                    if let Some(candidate) = auth::parse_lockfile(&content, Some(pid)) {
                        candidates.push(candidate);
                    }
                }
            }
        }

        let mut seen = std::collections::HashSet::new();
        let mut probed = 0usize;
        for candidate in candidates {
            if !seen.insert((candidate.port, candidate.token.clone())) {
                continue;
            }
            if probed >= PROBE_MAX_CANDIDATES {
                break;
            }
            probed += 1;
            if let Ok((200, _)) = self.get(&candidate, PHASE_PATH) {
                return Some(candidate);
            }
        }
        None
    }

    fn get(&self, auth: &LcuAuth, path: &str) -> Result<(u16, String), LcuError> {
        win::http_get(auth.port, Some(&auth.token), path, self.timeout_ms).ok_or(LcuError::Http)
    }
}

/// 便于测试/未来替换的共享后端指针。
pub type SharedLcuBackend = Arc<dyn LcuBackend>;
