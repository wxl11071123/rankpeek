//! 帧节流：按目标 FPS 丢弃过期帧。
//!
//! 抓屏回调频率由 WGC/显示器刷新决定（常见 60Hz，且只在内容变化时到达），
//! 识别侧只需要 10/15 FPS。这里做两件事：
//!
//! 1. `FrameThrottle`：在回调里按最小间隔丢弃多余帧（不产生 GPU 回读开销）；
//! 2. `ThrottleConfig::os_min_update_interval`：把间隔交给 WGC 的 `MinUpdateInterval`
//!    （Windows 11 支持），进一步减少帧回调次数。

use std::time::{Duration, Instant};

/// 帧节流配置。`fps == 0` 表示不节流。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThrottleConfig {
    /// 目标 FPS（0 = 不限制）。
    pub fps: u32,
}

impl ThrottleConfig {
    /// 不节流。
    pub const UNLIMITED: Self = Self { fps: 0 };

    /// 按目标 FPS 创建。
    #[must_use]
    pub const fn new(fps: u32) -> Self {
        Self { fps }
    }

    /// 最小交付间隔；`fps == 0` 时为 `None`。
    #[must_use]
    pub const fn interval(self) -> Option<Duration> {
        if self.fps == 0 {
            None
        } else {
            Some(Duration::from_nanos(1_000_000_000 / self.fps as u64))
        }
    }

    /// 交给 WGC `MinUpdateInterval` 的间隔（仅 fps>0 时有效）。
    #[must_use]
    pub const fn os_min_update_interval(self) -> Option<Duration> {
        self.interval()
    }
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        Self::new(10)
    }
}

/// 有状态的 FPS 节流器：第一次总是放行，之后必须间隔 `interval` 才放行。
#[derive(Debug)]
pub struct FrameThrottle {
    interval: Option<Duration>,
    last: Option<Instant>,
}

impl FrameThrottle {
    /// 按配置创建节流器。
    #[must_use]
    pub const fn new(config: ThrottleConfig) -> Self {
        Self {
            interval: config.interval(),
            last: None,
        }
    }

    /// 判断这一帧是否应该交付（`now` 为帧到达时刻）。
    ///
    /// 返回 `true` 时记录本次交付时刻；返回 `false` 表示该帧被节流丢弃。
    pub fn should_deliver(&mut self, now: Instant) -> bool {
        match self.interval {
            None => {
                self.last = Some(now);
                true
            }
            Some(interval) => match self.last {
                None => {
                    self.last = Some(now);
                    true
                }
                Some(last) => {
                    if now.duration_since(last) >= interval {
                        self.last = Some(now);
                        true
                    } else {
                        false
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_from_fps() {
        assert_eq!(
            ThrottleConfig::new(10).interval(),
            Some(Duration::from_millis(100))
        );
        assert_eq!(
            ThrottleConfig::new(15).interval(),
            Some(Duration::from_nanos(66_666_666))
        );
        assert_eq!(ThrottleConfig::UNLIMITED.interval(), None);
    }

    #[test]
    fn first_frame_always_passes() {
        let mut throttle = FrameThrottle::new(ThrottleConfig::new(10));
        let now = Instant::now();
        assert!(throttle.should_deliver(now));
    }

    #[test]
    fn drops_frames_inside_interval() {
        let mut throttle = FrameThrottle::new(ThrottleConfig::new(10));
        let t0 = Instant::now();
        assert!(throttle.should_deliver(t0));
        assert!(!throttle.should_deliver(t0 + Duration::from_millis(1)));
        assert!(!throttle.should_deliver(t0 + Duration::from_millis(99)));
        assert!(throttle.should_deliver(t0 + Duration::from_millis(100)));
        // 放行后重新计时。
        assert!(!throttle.should_deliver(t0 + Duration::from_millis(150)));
        assert!(throttle.should_deliver(t0 + Duration::from_millis(201)));
    }

    #[test]
    fn unlimited_never_drops() {
        let mut throttle = FrameThrottle::new(ThrottleConfig::UNLIMITED);
        let t0 = Instant::now();
        for i in 0..10 {
            assert!(throttle.should_deliver(t0 + Duration::from_millis(i)));
        }
    }
}
