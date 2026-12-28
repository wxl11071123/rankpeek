//! Windows 侧实现：Toolhelp 进程枚举、NtQueryInformationProcess 读命令行、WinHTTP 访问 LCU。
//!
//! 只做本机只读操作：不读进程内存、不扫描全部 PID、不请求管理员权限。

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::PCWSTR;
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{CloseHandle, HANDLE, STATUS_INFO_LENGTH_MISMATCH};
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WinHttpWebSocketClose, WinHttpWebSocketCompleteUpgrade,
    WinHttpWebSocketReceive, WinHttpWebSocketSend, WinHttpWebSocketShutdown,
    SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
    SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
    WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_SECURITY_FLAGS,
    WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE, WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE,
    WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE, WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE,
    WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

/// WinHTTP 状态码查询项（`WINHTTP_QUERY_STATUS_CODE`），与 FLAG_NUMBER 组合得到数字状态码。
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
/// `WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE`。
const WINHTTP_ADDREQ_FLAG_ADD_REPLACE: u32 = 0x2000_0000 | 0x8000_0000;

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct OwnedInternet(*mut c_void);

impl OwnedInternet {
    fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl Drop for OwnedInternet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// 按进程名（大小写不敏感）枚举 PID。
pub fn find_process_ids(exe_name: &str) -> Vec<u32> {
    let mut pids = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let _snapshot = OwnedHandle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_err() {
            return pids;
        }
        loop {
            let name_len = entry
                .szExeFile
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
            if name.eq_ignore_ascii_case(exe_name) {
                pids.push(entry.th32ProcessID);
            }
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32NextW(snapshot, &mut entry).is_err() {
                break;
            }
        }
    }
    pids
}

/// 用 `NtQueryInformationProcess(ProcessCommandLineInformation)` 读进程命令行。
///
/// 关键：只需要 `PROCESS_QUERY_LIMITED_INFORMATION`（0x1000），不需要 `PROCESS_VM_READ`；
/// 国服客户端以更高完整性级别运行时，这是普通权限下唯一可用的读法（本机实测）。
pub fn process_command_line(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let _handle = OwnedHandle(handle);

        let mut buffer = vec![0u8; 8192];
        let mut needed: u32 = 0;
        let mut status = NtQueryInformationProcess(
            handle,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut needed,
        );
        if status.0 == STATUS_INFO_LENGTH_MISMATCH.0 || needed as usize > buffer.len() {
            buffer.resize(needed.max(8192) as usize, 0);
            status = NtQueryInformationProcess(
                handle,
                ProcessCommandLineInformation,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut needed,
            );
        }
        if status.0 != 0 {
            return None;
        }

        // UNICODE_STRING（x64）：Length: u16 @0，Buffer: *mut u16 @8；字符串也可能内联在 offset 16。
        let length = u16::from_ne_bytes([buffer[0], buffer[1]]) as usize;
        if length == 0 {
            return None;
        }
        let pointer = u64::from_ne_bytes(buffer[8..16].try_into().ok()?) as *const u16;
        if !pointer.is_null() {
            let units = std::slice::from_raw_parts(pointer, length / 2);
            Some(String::from_utf16_lossy(units))
        } else {
            let start = 16usize;
            let end = (start + length).min(buffer.len());
            let units: Vec<u16> = buffer[start..end]
                .chunks_exact(2)
                .map(|chunk| u16::from_ne_bytes([chunk[0], chunk[1]]))
                .collect();
            Some(String::from_utf16_lossy(&units))
        }
    }
}

/// 枚举某进程名的全部（pid, 命令行）。
pub fn process_command_lines(exe_name: &str) -> Vec<(u32, String)> {
    find_process_ids(exe_name)
        .into_iter()
        .filter_map(|pid| process_command_line(pid).map(|command_line| (pid, command_line)))
        .collect()
}

/// 对 LCU 发只读 GET（忽略自签证书），返回 (HTTP 状态码, 原始 body 字节)。失败返回 None。
fn http_request(
    port: u16,
    token: Option<&str>,
    path: &str,
    timeout_ms: u32,
    max_bytes: usize,
) -> Option<(u16, Vec<u8>)> {
    let authorization = token.map(|token| {
        format!(
            "Authorization: Basic {}",
            base64_encode(format!("riot:{token}").as_bytes())
        )
    });
    let timeout = timeout_ms.min(i32::MAX as u32) as i32;

    unsafe {
        let session = OwnedInternet(WinHttpOpen(
            windows::core::w!("RankPeek/0.1"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session.0, timeout, timeout, timeout, timeout);

        let connection = OwnedInternet(WinHttpConnect(
            session.0,
            windows::core::w!("127.0.0.1"),
            port,
            0,
        ));
        if connection.is_null() {
            return None;
        }

        let path_wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let request = OwnedInternet(WinHttpOpenRequest(
            connection.0,
            windows::core::w!("GET"),
            PCWSTR::from_raw(path_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.is_null() {
            return None;
        }

        let security_flags = SECURITY_FLAG_IGNORE_UNKNOWN_CA
            | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
            | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
            | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
        let flag_bytes = security_flags.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(request.0 as *const c_void),
            WINHTTP_OPTION_SECURITY_FLAGS,
            Some(flag_bytes.as_slice()),
        );

        // 关键：Connection: close 防止 WinHTTP 把探测/轮询的 keep-alive 连接池复用给 WSS。
        // 本机实测：复用连接上的 WebSocket 升级会被 LCU 以 404 Invalid function 拒绝。
        let mut request_headers = String::from("Connection: close\r\n");
        if let Some(authorization) = authorization.as_deref() {
            request_headers.push_str(authorization);
            request_headers.push_str("\r\n");
        }
        let header_wide: Vec<u16> = request_headers.encode_utf16().collect();
        let _ = WinHttpAddRequestHeaders(request.0, &header_wide, WINHTTP_ADDREQ_FLAG_ADD_REPLACE);
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;

        let mut status: u32 = 0;
        let mut status_len: u32 = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .ok()?;

        let mut body = Vec::new();
        loop {
            let mut chunk = [0u8; 8192];
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast::<c_void>(),
                chunk.len() as u32,
                &mut read,
            )
            .ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
            if body.len() > max_bytes {
                break;
            }
        }

        Some((status as u16, body))
    }
}

/// 文本 GET（JSON）：返回 UTF-8 解码后的 body。
pub fn http_get(
    port: u16,
    token: Option<&str>,
    path: &str,
    timeout_ms: u32,
) -> Option<(u16, String)> {
    http_request(port, token, path, timeout_ms, 1_048_576)
        .map(|(status, body)| (status, String::from_utf8_lossy(&body).into_owned()))
}

/// 二进制 GET（游戏资源/头像等）：返回原始字节，上限 8MB。
pub fn http_get_bytes(
    port: u16,
    token: Option<&str>,
    path: &str,
    timeout_ms: u32,
) -> Option<(u16, Vec<u8>)> {
    http_request(port, token, path, timeout_ms, 8 * 1024 * 1024)
}

/// LCU WSS 客户端（WinHTTP WebSocket，零额外依赖）。
///
/// 握手：WinHTTP 打开 HTTPS 请求 → 设置 `WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET`
/// → SendRequest/ReceiveResponse → `WinHttpWebSocketCompleteUpgrade`。
/// 之后用 `WinHttpWebSocketSend/Receive` 收发文本帧（LCU 事件是 JSON 文本）。
pub(crate) struct WsClient {
    websocket: *mut c_void,
    connection: *mut c_void,
    session: *mut c_void,
}

// WinHTTP 句柄是内核对象句柄，可在不同线程使用；shutdown 用来打断阻塞中的 Receive。
unsafe impl Send for WsClient {}
unsafe impl Sync for WsClient {}

impl WsClient {
    pub(crate) fn connect(port: u16, token: &str) -> Option<Self> {
        let authorization = format!(
            "Authorization: Basic {}",
            base64_encode(format!("riot:{token}").as_bytes())
        );

        unsafe {
            let session = OwnedInternet(WinHttpOpen(
                windows::core::w!("RankPeek/0.1"),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ));
            if session.is_null() {
                return None;
            }

            let connection = OwnedInternet(WinHttpConnect(
                session.0,
                windows::core::w!("127.0.0.1"),
                port,
                0,
            ));
            if connection.is_null() {
                return None;
            }

            // LCU WSS 根路径。
            let path_wide: Vec<u16> = "/".encode_utf16().chain(std::iter::once(0)).collect();
            let request = OwnedInternet(WinHttpOpenRequest(
                connection.0,
                windows::core::w!("GET"),
                PCWSTR::from_raw(path_wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ));
            if request.is_null() {
                return None;
            }

            let security_flags = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
            let flag_bytes = security_flags.to_ne_bytes();
            let _ = WinHttpSetOption(
                Some(request.0 as *const c_void),
                WINHTTP_OPTION_SECURITY_FLAGS,
                Some(flag_bytes.as_slice()),
            );

            let header_wide: Vec<u16> = format!("{authorization}\r\n").encode_utf16().collect();
            let _ =
                WinHttpAddRequestHeaders(request.0, &header_wide, WINHTTP_ADDREQ_FLAG_ADD_REPLACE);

            // 必须在 SendRequest 之前声明升级到 WebSocket；握手头由 WinHTTP 生成。
            WinHttpSetOption(
                Some(request.0 as *const c_void),
                WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET,
                None,
            )
            .ok()?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;

            let mut status: u32 = 0;
            let mut status_len: u32 = size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast::<c_void>()),
                &mut status_len,
                std::ptr::null_mut(),
            )
            .ok()?;
            if status != 101 {
                return None;
            }

            let websocket = WinHttpWebSocketCompleteUpgrade(request.0, None);
            if websocket.is_null() {
                return None;
            }

            // 成功后把 session/connection 的所有权交给 WsClient；request 由 guard 关闭。
            let session_raw = session.0;
            let connection_raw = connection.0;
            std::mem::forget(session);
            std::mem::forget(connection);
            Some(Self {
                websocket,
                connection: connection_raw,
                session: session_raw,
            })
        }
    }

    pub(crate) fn send_text(&self, text: &str) -> bool {
        unsafe {
            WinHttpWebSocketSend(
                self.websocket,
                WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                Some(text.as_bytes()),
            ) == 0
        }
    }

    /// 读一条完整消息；`Ok(None)` = 对端关闭，`Err(())` = 连接错误（交给上层重连）。
    pub(crate) fn recv_message(&self) -> Result<Option<Vec<u8>>, ()> {
        let mut message = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            let mut buffer_type = WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE;
            let code = unsafe {
                WinHttpWebSocketReceive(
                    self.websocket,
                    buffer.as_mut_ptr().cast::<c_void>(),
                    buffer.len() as u32,
                    &mut read,
                    &mut buffer_type,
                )
            };
            if code != 0 {
                return Err(());
            }
            let chunk = &buffer[..read as usize];
            if buffer_type.0 == WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE.0
                || buffer_type.0 == WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE.0
            {
                message.extend_from_slice(chunk);
                return Ok(Some(message));
            }
            if buffer_type.0 == WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE.0
                || buffer_type.0 == WINHTTP_WEB_SOCKET_BINARY_FRAGMENT_BUFFER_TYPE.0
            {
                message.extend_from_slice(chunk);
                if message.len() > 8 * 1024 * 1024 {
                    return Err(());
                }
                continue;
            }
            if buffer_type.0 == WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE.0 {
                return Ok(None);
            }
            return Err(());
        }
    }

    /// 从其它线程打断阻塞中的 receive（用于 watcher.stop）。
    pub(crate) fn shutdown(&self) {
        unsafe {
            let _ = WinHttpWebSocketShutdown(self.websocket, 1000, None, 0);
        }
    }
}

impl Drop for WsClient {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpWebSocketClose(self.websocket, 1000, None, 0);
            let _ = WinHttpCloseHandle(self.websocket);
            let _ = WinHttpCloseHandle(self.connection);
            let _ = WinHttpCloseHandle(self.session);
        }
    }
}

/// 标准 Base64（只用于构造 `Basic riot:<token>` 头，避免为 20 行代码引入依赖）。
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (first << 16) | (second << 8) | third;
        output.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        output.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        output.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"riot:abc"), "cmlvdDphYmM=");
    }

    #[test]
    fn winhttp_websocket_upgrade_headers_are_sent() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let read = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
            request
        });
        unsafe {
            let session = WinHttpOpen(
                windows::core::w!("rp-debug"),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            let connection = WinHttpConnect(session, windows::core::w!("127.0.0.1"), port, 0);
            let request = WinHttpOpenRequest(
                connection,
                windows::core::w!("GET"),
                windows::core::w!("/"),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0),
            );
            let _ = WinHttpSetOption(
                Some(request as *const c_void),
                WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET,
                None,
            );
            let _ = WinHttpSendRequest(request, None, None, 0, 0, 0);
            let _ = WinHttpReceiveResponse(request, std::ptr::null_mut());
            let _ = WinHttpCloseHandle(request);
            let _ = WinHttpCloseHandle(connection);
            let _ = WinHttpCloseHandle(session);
        }
        let captured = handle.join().unwrap();
        assert!(
            captured.to_lowercase().contains("upgrade: websocket"),
            "WebSocket 升级头缺失: {captured}"
        );
        assert!(
            captured.to_lowercase().contains("connection: upgrade"),
            "Connection: Upgrade 头缺失: {captured}"
        );
    }

    #[test]
    fn process_enumeration_is_available() {
        // 只要能在本机枚举到进程（至少包含当前进程）即可；不依赖 LCU 是否在跑。
        assert!(
            !find_process_ids("explorer.exe").is_empty()
                || !find_process_ids("svchost.exe").is_empty()
        );
    }
}
