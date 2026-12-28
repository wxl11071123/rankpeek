//! 其它业务与发布（工位7）：数据接口、静态资产、榜单、报告、更新
//!
//! 本轮先迁移一条**可离线复验**的真实数据路径：海斗自采数据包
//! （旧版 `<dataRoot>/hextech/aramgg/`，见 [`hextech`]）。
//!
//! 模块边界：
//! - [`paths`]：本地测试包的数据目录布局（`cache/`、`assets/`、`reports/`、`hextech/aramgg/`）。
//! - [`cache`]：通用本地文件缓存（sidecar 元数据 + TTL + 原子写）。
//! - [`http`]：网络抽象 `HttpTransport`；真实实现基于 `ureq`（超时/UA/错误类型），
//!   测试用 [`http::mock::MockTransport`]，离线测试不打真实网络。
//! - [`hextech`]：旧数据格式解析、旧布局读写、下载/过期/退避/离线降级状态机。
//!
//! 约定：不硬编码任何真实服务器地址；真实端点通过 `RANKPEEK_HEXTECH_BUNDLE_BASE_URL`
//! 环境变量或调用方配置传入（旧版同样把地址放在不入库的 `endpoints.properties`）。

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod ai;
pub mod assets;
pub mod cache;
pub mod daily;
pub mod hextech;
pub mod http;
pub mod legacy_frontend;
pub mod modelpack;
pub mod paths;
pub mod reports;
pub mod time;
pub mod transfer;
pub mod update;

/// crate 版本（写进出站请求的 User-Agent，便于服务端区分客户端）。
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
