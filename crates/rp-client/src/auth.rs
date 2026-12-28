//! LCU 凭据解析（纯函数，可单测）：进程命令行 / lockfile / 候选端口 / 重连退避。

use std::fmt;

/// LCU 连接凭据。
///
/// token 只在内存中使用；手写 `Debug` 永远输出 `<redacted>`，避免被 `{{:?}}` 误写进日志。
#[derive(Clone, PartialEq, Eq)]
pub struct LcuAuth {
    pub port: u16,
    pub token: String,
    pub pid: Option<u32>,
}

impl LcuAuth {
    pub fn new(port: u16, token: impl Into<String>, pid: Option<u32>) -> Self {
        Self {
            port,
            token: token.into(),
            pid,
        }
    }
}

impl fmt::Debug for LcuAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LcuAuth")
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .field("pid", &self.pid)
            .finish()
    }
}

const TOKEN_FLAG: &str = "--remoting-auth-token=";
const APP_PORT_FLAG: &str = "--app-port=";
const RIOTCLIENT_PORT_FLAG: &str = "--riotclient-app-port=";

/// 取出命令行里某个 `--flag=value` 的全部 value（value 到空白/引号为止）。
fn flag_values<'a>(command_line: &'a str, flag: &str) -> Vec<&'a str> {
    let mut values = Vec::new();
    let mut search_from = 0usize;
    while search_from < command_line.len() {
        let Some(relative) = command_line[search_from..].find(flag) else {
            break;
        };
        let value_start = search_from + relative + flag.len();
        let rest = &command_line[value_start..];
        let value_len = rest
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(rest.len());
        if value_len > 0 {
            values.push(&rest[..value_len]);
        }
        search_from = value_start + value_len.max(1);
    }
    values
}

fn parse_port(value: &str) -> Option<u16> {
    value.parse::<u16>().ok().filter(|port| *port != 0)
}

fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '='))
}

/// 从命令行取 `--remoting-auth-token`（LCU token 是 base64url 风格，22 字符左右）。
pub fn token_from_command_line(command_line: &str) -> Option<String> {
    flag_values(command_line, TOKEN_FLAG)
        .into_iter()
        .find(|value| is_valid_token(value))
        .map(str::to_owned)
}

/// 命令行里所有 `--app-port`（按出现顺序；正常只有一个）。
pub fn app_ports_from_command_line(command_line: &str) -> Vec<u16> {
    flag_values(command_line, APP_PORT_FLAG)
        .into_iter()
        .filter_map(parse_port)
        .collect()
}

/// 命令行里所有 `--riotclient-app-port`（是 Riot Client 端口，只作低优先候选）。
pub fn riotclient_ports_from_command_line(command_line: &str) -> Vec<u16> {
    flag_values(command_line, RIOTCLIENT_PORT_FLAG)
        .into_iter()
        .filter_map(parse_port)
        .collect()
}

/// 取某个 `--name=value` 的值（例如 `install-directory`，用于 lockfile 候选）。
pub fn extract_flag_value(command_line: &str, name: &str) -> Option<String> {
    // 值可能带空格（被引号包住的 Windows 路径），所以先判断 flag 是否处于引号内，
    // 引号内取到下一个引号为止；引号外取到空白/引号为止。
    let flag = format!("--{name}=");
    let mut search_from = 0usize;
    while search_from < command_line.len() {
        let relative = command_line[search_from..].find(&flag)?;
        let flag_start = search_from + relative;
        let value_start = flag_start + flag.len();
        let quoted = command_line[..flag_start].ends_with('"');
        let rest = &command_line[value_start..];
        let value_len = if quoted {
            rest.find('"').unwrap_or(rest.len())
        } else {
            rest.find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
                .unwrap_or(rest.len())
        };
        if value_len > 0 {
            return Some(rest[..value_len].to_owned());
        }
        search_from = value_start + 1;
    }
    None
}

/// 主路径：从一条 LeagueClientUx.exe 命令行解析出（第一个 `--app-port` + token）。
pub fn parse_auth_from_command_line(command_line: &str) -> Option<LcuAuth> {
    let token = token_from_command_line(command_line)?;
    let port = *app_ports_from_command_line(command_line).first()?;
    Some(LcuAuth::new(port, token, None))
}

/// 收集一条命令行里的全部候选：所有 `--app-port` → `--riotclient-app-port`，按 port+token 去重。
///
/// 没有 token 的命令行不产生任何候选（token 是候选可用的前提）。
pub fn candidates_from_command_line(command_line: &str, pid: Option<u32>) -> Vec<LcuAuth> {
    let Some(token) = token_from_command_line(command_line) else {
        return Vec::new();
    };
    let mut ports = app_ports_from_command_line(command_line);
    ports.extend(riotclient_ports_from_command_line(command_line));
    let mut seen = std::collections::HashSet::new();
    let mut candidates = Vec::new();
    for port in ports {
        if seen.insert((port, token.clone())) {
            candidates.push(LcuAuth::new(port, token.clone(), pid));
        }
    }
    candidates
}

/// 解析 `<install-directory>/lockfile`（格式 `名字:pid:port:password:protocol`）。
///
/// 国服 ACE 会把 lockfile 清成 0 字节，所以它只作候选，永远要过探活。
pub fn parse_lockfile(content: &str, pid: Option<u32>) -> Option<LcuAuth> {
    let line = content.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    let portions: Vec<&str> = line.split(':').collect();
    if portions.len() < 5 {
        return None;
    }
    let port = parse_port(portions[2])?;
    let token = portions[3].trim();
    if !is_valid_token(token) {
        return None;
    }
    let file_pid = portions[1].parse::<u32>().ok();
    Some(LcuAuth::new(port, token, pid.or(file_pid)))
}

/// 重连退避：1s → 2s → 5s（封顶）。attempt 从 0/1 开始都按 1s。
pub fn backoff_delay_ms(attempt: u32) -> u64 {
    match attempt {
        0 | 1 => 1_000,
        2 => 2_000,
        _ => 5_000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = concat!(
        "\"C:\\Riot Games\\League of Legends\\LeagueClientUx.exe\" ",
        "\"--riotclient-app-port=3860\" \"--riotclient-auth-token=rc-token\" ",
        "\"--remoting-auth-token=rtok\" \"--app-port=1996\" ",
        "\"--app-port=1996\" \"--app-port=34089\" ",
        "\"--install-directory=C:\\Riot Games\\League of Legends\""
    );

    #[test]
    fn candidates_order_app_ports_first_then_riotclient() {
        let candidates = candidates_from_command_line(SAMPLE, Some(4864));
        let ports: Vec<u16> = candidates.iter().map(|c| c.port).collect();
        assert_eq!(ports, vec![1996, 34089, 3860]);
        assert!(candidates.iter().all(|c| c.token == "rtok"));
        assert!(candidates.iter().all(|c| c.pid == Some(4864)));
    }

    #[test]
    fn no_token_means_no_candidates() {
        assert!(
            candidates_from_command_line("\"LeagueClientUx.exe\" \"--app-port=34089\"", None)
                .is_empty()
        );
    }

    #[test]
    fn primary_auth_uses_first_app_port() {
        let auth = parse_auth_from_command_line(SAMPLE).expect("auth");
        assert_eq!(auth.port, 1996);
        assert_eq!(auth.token, "rtok");
        assert_eq!(auth.pid, None);
    }

    #[test]
    fn install_directory_is_extracted() {
        assert_eq!(
            extract_flag_value(SAMPLE, "install-directory").as_deref(),
            Some("C:\\Riot Games\\League of Legends")
        );
    }

    #[test]
    fn lockfile_parsing() {
        let auth = parse_lockfile("LeagueClient:4864:34089:abc123:https", None).expect("lockfile");
        assert_eq!(auth.port, 34089);
        assert_eq!(auth.token, "abc123");
        assert_eq!(auth.pid, Some(4864));

        let with_pid =
            parse_lockfile("LeagueClient:4864:34089:abc123:https", Some(999)).expect("lockfile");
        assert_eq!(with_pid.pid, Some(999));

        assert!(parse_lockfile("", None).is_none());
        assert!(parse_lockfile("garbage", None).is_none());
        assert!(parse_lockfile("LeagueClient:4864:not-a-port:abc123:https", None).is_none());
    }

    #[test]
    fn backoff_curve() {
        assert_eq!(backoff_delay_ms(0), 1_000);
        assert_eq!(backoff_delay_ms(1), 1_000);
        assert_eq!(backoff_delay_ms(2), 2_000);
        assert_eq!(backoff_delay_ms(3), 5_000);
        assert_eq!(backoff_delay_ms(99), 5_000);
    }

    #[test]
    fn debug_never_leaks_token() {
        let auth = LcuAuth::new(15024, "super-secret-token", Some(1));
        let rendered = format!("{auth:?}");
        assert!(!rendered.contains("super-secret-token"));
        assert!(rendered.contains("<redacted>"));
    }
}
