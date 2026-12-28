//! 时间工具与可注入时钟。
//!
//! 旧版数据包状态文件用 epoch 毫秒存 `nextCheckAt`，对外接口用 ISO-8601 字符串；
//! 这里提供无第三方依赖的换算，避免为了几个时间字段引入 `chrono`。

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 当前 Unix 时间（毫秒）。系统时钟异常（早于 1970）时返回 0。
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 把 Unix 毫秒格式化为 UTC ISO-8601，例如 `2026-10-27T13:54:07.445Z`。
pub fn format_iso8601_utc(epoch_ms: i64) -> String {
    let days = epoch_ms.div_euclid(86_400_000);
    let ms_of_day = epoch_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = ms_of_day / 3_600_000;
    let minute = (ms_of_day % 3_600_000) / 60_000;
    let second = (ms_of_day % 60_000) / 1_000;
    let millis = ms_of_day % 1_000;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// 把 Unix 毫秒按指定 UTC 偏移（分钟）格式化为本地日期 `YYYY-MM-DD`。
///
/// 旧前端抽签用 `new Date().getFullYear()/getMonth()/getDate()`（浏览器本地时区）；
/// Rust 侧由调用方传入本地时区偏移（与旧 UI 一致），不引入时区库。
pub fn format_local_date(epoch_ms: i64, utc_offset_minutes: i32) -> String {
    let shifted = epoch_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
    let days = shifted.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// 把 Unix 毫秒按 UTC 格式化为日期 `YYYY-MM-DD`。
pub fn format_utc_date(epoch_ms: i64) -> String {
    format_local_date(epoch_ms, 0)
}

/// 把 Unix 毫秒按指定 UTC 偏移格式化为本地时间 `YYYY-MM-DD HH:MM`（UI 展示，替代 UTC 显示）。
pub fn format_local_datetime(epoch_ms: i64, utc_offset_minutes: i32) -> String {
    let shifted = epoch_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
    let days = shifted.div_euclid(86_400_000);
    let millis_of_day = shifted.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let minutes_of_day = millis_of_day / 60_000;
    let hour = minutes_of_day / 60;
    let minute = minutes_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Howard Hinnant 的 `civil_from_days`：把 1970-01-01 起的天数转成公历日期。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// 可注入时钟：生产用 [`SystemClock`]，测试用 [`ManualClock`]（不睡眠即可验证过期/退避）。
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// 当前 Unix 毫秒。
    fn now_ms(&self) -> i64;
}

/// 真实系统时钟。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        now_ms()
    }
}

/// 手动时钟：测试里 `set`/`advance`，让过期、退避、抖动全部可复现。
#[derive(Debug, Default)]
pub struct ManualClock {
    now_ms: AtomicI64,
}

impl ManualClock {
    /// 从指定毫秒开始。
    pub fn new(now_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(now_ms),
        }
    }

    /// 直接设置当前时间。
    pub fn set(&self, now_ms: i64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }

    /// 前进指定毫秒。
    pub fn advance(&self, delta_ms: i64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_unix_epoch() {
        assert_eq!(format_iso8601_utc(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn formats_known_dates() {
        // 2000-01-01T00:00:00Z
        assert_eq!(
            format_iso8601_utc(946_684_800_000),
            "2000-01-01T00:00:00.000Z"
        );
        // 2024-02-29T12:34:56.789Z（闰日）
        assert_eq!(
            format_iso8601_utc(1_709_210_096_789),
            "2024-02-29T12:34:56.789Z"
        );
        // 2026-10-27T13:54:07.445Z（旧数据包 updatedAt 的毫秒部分）
        assert_eq!(
            format_iso8601_utc(1_793_109_247_445),
            "2026-10-27T13:54:07.445Z"
        );
    }

    #[test]
    fn formats_local_datetime_with_offset() {
        let epoch_ms = 1_778_027_400_000;
        assert_eq!(format_local_datetime(epoch_ms, 8 * 60), "2026-05-06 08:30");
        assert_eq!(format_local_datetime(epoch_ms, 0), "2026-05-06 00:30");
        let epoch_ms = 1_777_998_600_000;
        assert_eq!(format_local_datetime(epoch_ms, 8 * 60), "2026-05-06 00:30");
        assert_eq!(format_local_datetime(epoch_ms, 0), "2026-05-05 16:30");
    }

    #[test]
    fn formats_local_dates_with_offset() {
        // 2026-05-06T00:30:00Z → UTC 日期 2026-05-06；+08:00 也是 2026-05-06
        let epoch_ms = 1_778_027_400_000;
        assert_eq!(format_utc_date(epoch_ms), "2026-05-06");
        assert_eq!(format_local_date(epoch_ms, 8 * 60), "2026-05-06");
        // 2026-05-05T16:30:00Z → UTC 2026-05-05，+08:00 是 2026-05-06
        let epoch_ms = 1_777_998_600_000;
        assert_eq!(format_utc_date(epoch_ms), "2026-05-05");
        assert_eq!(format_local_date(epoch_ms, 8 * 60), "2026-05-06");
        // 负偏移：2026-05-06T00:30Z 在 UTC-12 仍是 2026-05-05
        let epoch_ms = 1_778_027_400_000;
        assert_eq!(format_local_date(epoch_ms, -12 * 60), "2026-05-05");
    }

    #[test]
    fn manual_clock_advances() {
        let clock = ManualClock::new(1_000);
        assert_eq!(clock.now_ms(), 1_000);
        clock.advance(2_500);
        assert_eq!(clock.now_ms(), 3_500);
        clock.set(42);
        assert_eq!(clock.now_ms(), 42);
    }
}
