//! LCU WSS 事件流：连接、订阅、解析、断开自动重连。
//!
//! 设计要点：
//! - 事件流独立线程，通过 mpsc 把 LcuEvent 交给 watcher；watcher 的轮询照常进行，
//!   所以 WSS 断开只影响"事件延迟"，不影响快照与连接状态（事件优先、轮询兜底）。
//! - 连接断开后按 1s/2s/5s 退避重连（可配置），直到 stop。
//! - stop 时从外部 shutdown 当前 WebSocket，打断阻塞中的 Receive，再 join 线程。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::event::{parse_event, LcuEvent};
use crate::win;

/// 订阅的事件（LCU 用下划线路径格式；只订阅连接层用到的，避免 chat 等噪声）。
const SUBSCRIBE_MESSAGES: [&str; 4] = [
    r#"[5,"OnJsonApiEvent_lol-gameflow_v1_gameflow-phase"]"#,
    r#"[5,"OnJsonApiEvent_lol-summoner_v1_current-summoner"]"#,
    r#"[5,"OnJsonApiEvent_lol-champ-select_v1_session"]"#,
    r#"[5,"OnJsonApiEvent_lol-gameflow_v1_session"]"#,
];

/// WebSocket 连接抽象（测试可注入假连接）。
pub(crate) trait WsConnection: Send + Sync {
    fn send_text(&self, text: &str) -> bool;
    /// Ok(Some(bytes)) = 一条消息；Ok(None) = 对端关闭；Err(()) = 连接错误。
    fn recv_message(&self) -> Result<Option<Vec<u8>>, ()>;
    /// 从其它线程打断阻塞中的 recv（stop 用）。
    fn shutdown(&self);
}

/// WebSocket 连接工厂（测试可注入）。
pub(crate) trait WsConnector: Send + Sync {
    fn connect(&self) -> Option<Box<dyn WsConnection>>;
}

/// 真实连接器：WinHTTP WSS + Basic riot:<token>，忽略自签证书。
pub(crate) struct WinWsConnector {
    port: u16,
    token: String,
}

impl WinWsConnector {
    pub(crate) fn new(port: u16, token: String) -> Self {
        Self { port, token }
    }
}

impl std::fmt::Debug for WinWsConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinWsConnector")
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl WsConnector for WinWsConnector {
    fn connect(&self) -> Option<Box<dyn WsConnection>> {
        win::WsClient::connect(self.port, &self.token)
            .map(|client| Box::new(client) as Box<dyn WsConnection>)
    }
}

impl WsConnection for win::WsClient {
    fn send_text(&self, text: &str) -> bool {
        win::WsClient::send_text(self, text)
    }

    fn recv_message(&self) -> Result<Option<Vec<u8>>, ()> {
        win::WsClient::recv_message(self)
    }

    fn shutdown(&self) {
        win::WsClient::shutdown(self);
    }
}

/// 事件流句柄：持有接收端与后台线程。
pub(crate) struct EventStream {
    pub(crate) rx: Receiver<LcuEvent>,
    stop: Arc<AtomicBool>,
    active: Arc<Mutex<Option<Arc<dyn WsConnection>>>>,
    thread: Option<JoinHandle<()>>,
}

impl EventStream {
    pub(crate) fn start(connector: Arc<dyn WsConnector>, backoff_ms: Vec<u64>) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let active: Arc<Mutex<Option<Arc<dyn WsConnection>>>> = Arc::new(Mutex::new(None));

        let thread_stop = Arc::clone(&stop);
        let thread_active = Arc::clone(&active);
        let thread = std::thread::Builder::new()
            .name("rp-lcu-events".to_owned())
            .spawn(move || run_stream(connector, tx, thread_stop, thread_active, backoff_ms))
            .ok();

        Self {
            rx,
            stop,
            active,
            thread,
        }
    }

    /// 停止事件线程（幂等）：shutdown 当前连接以打断阻塞 recv，再 join。
    pub(crate) fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(connection) = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            connection.shutdown();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_stream(
    connector: Arc<dyn WsConnector>,
    tx: Sender<LcuEvent>,
    stop: Arc<AtomicBool>,
    active: Arc<Mutex<Option<Arc<dyn WsConnection>>>>,
    backoff_ms: Vec<u64>,
) {
    let mut step = 0usize;
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if let Some(connection) = connector.connect() {
            let connection: Arc<dyn WsConnection> = Arc::from(connection);
            for message in SUBSCRIBE_MESSAGES {
                let _ = connection.send_text(message);
            }
            *active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&connection));
            step = 0;
            loop {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                match connection.recv_message() {
                    Ok(Some(payload)) => {
                        if let Some(event) = parse_event(&payload) {
                            if tx.send(event).is_err() {
                                return;
                            }
                        }
                    }
                    Ok(None) | Err(()) => break,
                }
            }
            *active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let delay_ms = backoff_ms
            .get(step)
            .copied()
            .unwrap_or_else(|| backoff_ms.last().copied().unwrap_or(5_000));
        step += 1;
        sleep_interruptible(&stop, Duration::from_millis(delay_ms));
    }
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) {
    let deadline = std::time::Instant::now() + duration;
    while !stop.load(Ordering::SeqCst) {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    struct FakeConnection {
        messages: Mutex<VecDeque<Option<Vec<u8>>>>,
        shutdown_called: AtomicBool,
    }

    impl WsConnection for FakeConnection {
        fn send_text(&self, _text: &str) -> bool {
            true
        }

        fn recv_message(&self) -> Result<Option<Vec<u8>>, ()> {
            Ok(self.messages.lock().unwrap().pop_front().flatten())
        }

        fn shutdown(&self) {
            self.shutdown_called.store(true, Ordering::SeqCst);
        }
    }

    struct FakeConnector {
        attempts: AtomicUsize,
        /// 每次 connect 返回一个连接，连接内是依次返回的消息；用尽后返回 None（对端关闭）。
        script: Mutex<VecDeque<Vec<Option<Vec<u8>>>>>,
    }

    impl FakeConnector {
        fn new(script: Vec<Vec<Option<Vec<u8>>>>) -> Arc<Self> {
            Arc::new(Self {
                attempts: AtomicUsize::new(0),
                script: Mutex::new(script.into()),
            })
        }

        fn attempts(&self) -> usize {
            self.attempts.load(Ordering::SeqCst)
        }
    }

    impl WsConnector for FakeConnector {
        fn connect(&self) -> Option<Box<dyn WsConnection>> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let messages = self.script.lock().unwrap().pop_front()?;
            Some(Box::new(FakeConnection {
                messages: Mutex::new(messages.into()),
                shutdown_called: AtomicBool::new(false),
            }))
        }
    }

    fn phase_event(phase: &str) -> Vec<u8> {
        format!(
            r#"[8,"OnJsonApiEvent",{{"data":"{phase}","eventType":"Update","uri":"/lol-gameflow/v1/gameflow-phase"}}]"#
        )
        .into_bytes()
    }

    #[test]
    fn reconnects_and_forwards_events_after_disconnect() {
        let connector = FakeConnector::new(vec![
            vec![Some(phase_event("Lobby")), None],
            vec![Some(phase_event("ChampSelect")), None],
        ]);
        let mut stream = EventStream::start(connector.clone(), vec![5, 10, 20]);

        let first = stream
            .rx
            .recv_timeout(Duration::from_secs(2))
            .expect("first event");
        assert_eq!(first, LcuEvent::Phase(rp_core::game::GameflowPhase::Lobby));
        let second = stream
            .rx
            .recv_timeout(Duration::from_secs(2))
            .expect("second event");
        assert_eq!(
            second,
            LcuEvent::Phase(rp_core::game::GameflowPhase::ChampSelect)
        );
        assert!(connector.attempts() >= 2, "断线后应自动重连");
        stream.stop();
    }

    #[test]
    #[ignore = "需要本机 LCU 运行：cargo test -p rp-client -- --ignored live_wss"]
    fn live_wss_handshake_and_subscribe() {
        use crate::backend::{LcuBackend, WindowsLcuBackend};
        let backend = WindowsLcuBackend::default();
        let auth = backend.discover().expect("本机 LCU 未运行或读不到凭据");
        let connector = WinWsConnector::new(auth.port, auth.token.clone());
        let connection = connector
            .connect()
            .expect("WSS 握手失败（token/端口/证书）");
        for message in SUBSCRIBE_MESSAGES {
            assert!(connection.send_text(message), "订阅消息发送失败");
        }
        connection.shutdown();
        let _ = connection.recv_message();
    }

    #[test]
    fn stop_interrupts_idle_stream() {
        // 连接一直不返回消息（recv 阻塞在假实现里会立即 Ok(None) 断开，这里用空脚本验证 stop 不会卡住）。
        let connector = FakeConnector::new(Vec::new());
        let mut stream = EventStream::start(connector, vec![5, 10, 20]);
        std::thread::sleep(Duration::from_millis(30));
        let started = std::time::Instant::now();
        stream.stop();
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
