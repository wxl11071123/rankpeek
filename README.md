# RankPeek

[English](README.en.md) · [下载 2.0.0](https://github.com/wxl11071123/rankpeek/releases/tag/v2.0.0) · [问题反馈](https://github.com/wxl11071123/rankpeek/issues) · [1.x 源码](https://github.com/wxl11071123/rankpeek/tree/legacy-v1)

RankPeek 是面向 Windows 的英雄联盟助手。2.0 使用 Rust 重写，支持战绩查询、排位与海斗 RP 指数、选人助手和局内推荐。

## 快速开始

- [安装版](https://github.com/wxl11071123/rankpeek/releases/download/v2.0.0/RankPeek-Setup-2.0.0.exe) · 53.2 MiB。旧版用户请先退出程序和托盘，再覆盖安装。
- [单文件便携版](https://github.com/wxl11071123/rankpeek/releases/download/v2.0.0/RankPeek-Portable-2.0.0.exe) · 67.1 MiB。无需安装，运行时仍会写入本地数据。

两个 Windows x64 程序均未签名。可在发行页核对 SHA-256。查询账号和实时对局需要运行游戏客户端。未连接时也可以查看内置的海斗攻略。

![RankPeek 2.0.0 离线英雄攻略，艾希的海克斯组合和常用成装](docs/haidou.png)

## 从选人到复盘

- **选人**　查看可选英雄、精选组合和队友近期表现，点击玩家查询战绩。
- **海斗**　选牌后推荐随已选海克斯变化。可调整胜率与出场率权重，用 Tab 查看推荐面板，用 F6 切换三选一与四选一。屏幕识别可能出错，可手动修正。
- **战绩**　从首页查看近期趋势。展开单局后，可比较排位 RP 曲线，或查看海斗七维雷达图和同英雄、同胜负的指标差异。
- **个人分析**　查看海斗水平，导出匿名名片。AI 分析为可选功能，需自行配置服务商。

内置海斗推荐包基于艾欧尼亚 16.24 版本 3,899,792 场对局。推荐统计反映历史关联。RP 指数、海斗水平均为 RankPeek 独立计算，仅供娱乐和复盘，不代表官方评分、隐藏分或匹配机制。

## 源码导航

| 内容 | 入口 |
| --- | --- |
| 排位 RP 指数 | [逐分钟计算](crates/rp-business/src/legacy_frontend/rp_index.rs) |
| 海斗 RP 指数 | [单局特征与校准](crates/rp-client/src/bp_strength.rs) · [十分制映射](crates/rp-client/src/sea_index.rs) · [图表](crates/rp-app/src/pages/rp_panel.rs) |
| 海斗推荐 | [推荐引擎](crates/rp-recommend) · [数据打包](tools/haidou-pack) |
| 局内助手 | [屏幕捕获](crates/rp-capture) · [识别](crates/rp-ocr) · [浮窗](crates/rp-overlay) |
| 客户端 | [界面](crates/rp-app) · [客户端接口](crates/rp-client) · [本地存储](crates/rp-store) · [AI](crates/rp-business/src/ai) |

## 本地构建

使用 Windows x64、Rust stable MSVC、Visual Studio C++ 桌面开发工具和 Windows SDK。在已加载 x64 开发环境的 PowerShell 中运行，确保能找到 cargo、link.exe 和 rc.exe。安装器另需 NSIS 3。

~~~powershell
cargo test --locked --workspace
cargo build --locked --release -p rp-app
.\scripts\install-build.ps1 -Exe .\target\release\rankpeek.exe
cargo build --locked --release -p rp-app --features portable --target-dir target-portable
~~~

默认输出为 target/release/rankpeek.exe 和 target-portable/release/rankpeek.exe。部分外部数据对照和在线测试有额外条件。

## 数据和网络

自行构建默认不连接官方后端。公告与反馈使用 RANKPEEK_API（HTTPS 根地址，无末尾斜杠），更新使用 RANKPEEK_CDN 和 RANKPEEK_MIRROR（以斜杠结尾的 HTTPS 目录）。这三个编译时变量未设置时使用 .invalid 保留域名，相关在线功能不可用。

本仓库公开 Windows 客户端及 RP 指数算法。原始对局库、私人配置、凭据和生产环境部署信息不随源码提供。测试样本已替换账号和对局标识。公开源码构建与发行文件存在配置差异，不能据此期望逐字节一致。

程序会按功能访问游戏服务、OP.GG、公告、更新及推荐数据服务。使用 AI 分析时，相关数据会发送至你配置的服务商。提交反馈前请检查内容，勿附带密钥或敏感日志。

官方构建会发送匿名日活统计，包括 UTC 日期、每日随机标识及程序版本。运行前设置环境变量 RANKPEEK_DAILY_ACTIVE=0 可关闭。公开源码默认未配置日活地址，维护者可在编译时设置 RANKPEEK_DAILY_URL。实现见 [daily.rs](crates/rp-business/src/daily.rs)。

## 许可

[AGPL-3.0-or-later](LICENSE) · [第三方声明](THIRD_PARTY_NOTICES.md)

RankPeek 为独立开发的非官方项目，与 Riot Games 及腾讯无官方关联。
