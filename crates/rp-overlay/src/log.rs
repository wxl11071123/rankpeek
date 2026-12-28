//! 事件日志：stdout + 可选文件，验收脚本按 `[TAG]` 与 JSON 行断言。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// 简易事件日志。
pub struct EventLog {
    file: Option<File>,
    path: Option<PathBuf>,
    echo: bool,
    lines: usize,
}

impl EventLog {
    /// 创建日志；`path` 为 None 时只输出到 stdout。
    pub fn new(path: Option<&Path>) -> std::io::Result<Self> {
        let file = match path {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                Some(
                    OpenOptions::new()
                        .create(true)
                        .write(true)
                        .truncate(true)
                        .open(path)?,
                )
            }
            None => None,
        };
        Ok(Self {
            file,
            path: path.map(Path::to_path_buf),
            echo: true,
            lines: 0,
        })
    }

    /// 日志文件路径。
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 已写行数。
    pub fn lines(&self) -> usize {
        self.lines
    }

    /// 控制是否回显到 stdout（默认 true）。
    ///
    /// 子进程 IPC 模式（stdout 走 JSONL）必须设为 false，否则 `[TAG]` 日志会污染
    /// stdout 导致父进程 JSON 解析失败；日志仍会写文件（若创建时带 path）。
    pub fn set_echo(&mut self, echo: bool) {
        self.echo = echo;
    }

    /// 是否回显 stdout。
    pub fn echo(&self) -> bool {
        self.echo
    }

    /// 只写文件、默认不回显 stdout 的快捷构造（等价于 `new(Some(path))` + `set_echo(false)`）。
    pub fn new_file_only(path: &Path) -> std::io::Result<Self> {
        let mut log = Self::new(Some(path))?;
        log.set_echo(false);
        Ok(log)
    }

    /// 写一行事件：`<unix_ms> [TAG] message`。
    pub fn log(&mut self, tag: &str, message: &str) {
        let line = format!("{} [{}] {}", rp_core::now_unix_ms(), tag, message);
        self.lines += 1;
        if self.echo {
            println!("{line}");
        }
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(file, "{line}");
        }
    }

    /// 写一行 JSON 事件：`<unix_ms> [TAG] {json}`。
    pub fn json(&mut self, tag: &str, payload: &str) {
        self.log(tag, payload);
    }

    /// 刷新文件。
    pub fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }
}

impl Drop for EventLog {
    fn drop(&mut self) {
        self.flush();
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_defaults_true_and_can_be_disabled() {
        let mut log = EventLog::new(None).expect("log");
        assert!(log.echo(), "默认 echo 应为 true（保持现有行为）");
        log.set_echo(false);
        assert!(!log.echo());
        log.set_echo(true);
        assert!(log.echo());
    }

    #[test]
    fn new_file_only_disables_echo_and_writes_file() {
        let dir = std::env::temp_dir().join(format!("rp-overlay-log-test-{}", std::process::id()));
        let path = dir.join("events.log");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let mut log = EventLog::new_file_only(&path).expect("log");
        assert!(
            !log.echo(),
            "new_file_only 应默认关闭 stdout echo（避免污染 IPC stdout JSONL）"
        );
        log.log("TEST", "hello");
        log.flush();
        let text = std::fs::read_to_string(&path).expect("read log");
        assert!(
            text.contains("[TEST] hello"),
            "文件应包含日志行，实际={text:?}"
        );
        assert_eq!(log.lines(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
