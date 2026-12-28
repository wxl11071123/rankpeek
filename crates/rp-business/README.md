# rp-business · 其它业务与发布（工位7）

本 crate 负责旧版 RankPeek 的"其它业务"：数据接口、静态资产、海斗榜单、OP.GG/国服数据、
报告、更新检查与下载。旧版接口与数据类别盘点见
[`docs/research/business-inventory.md`](../../docs/research/business-inventory.md)。

本轮先迁移一条**可离线复验**的真实数据路径：

> **海斗自采数据包**（旧版 `<dataRoot>/hextech/aramgg/`，数据来源 `rankpeek-self`）
> → serde 解析 + 本地文件缓存/过期/离线降级 + `ureq` 网络层 + `rp-biz` 本地测试包入口。

选它的原因：1.6.1 海斗榜单/悬浮窗的唯一数据源；本机旧用户目录里有完整真实包
（`16.21.6`，定义 251 / 全局榜 231 / 英雄榜 173 / 矩阵 173）；格式、下载状态机、
sha256 校验、原子安装、离线降级在旧 Java 里都有实现；不依赖任何凭据或第三方 API。

## 数据目录布局

新 Rust 版沿用旧版数据根（Windows `%APPDATA%\RankPeek`，否则 `~/.rankpeek`；
可用 `RANKPEEK_LOCAL_DATA_ROOT` 覆盖），布局如下：

```text
<dataRoot>/
  cache/                      可重建缓存（HTTP 响应缓存等；旧版是 H2 rankpeek-cache.mv.db）
  assets/                     静态资产索引（新位置；旧版 game-assets/lcu 只读兼容）
  reports/                    报告（AI 分析/教练总结等落盘）
  hextech/aramgg/             海斗自采数据包（与旧版完全一致，旧版也能继续读）
    data-version.txt          版本号，如 16.21.6
    definitions.json          强化定义 map
    global-stats.json         全局强化榜（行数组：[id, statsJson, version, date, source]）
    champions.json            英雄榜（{meta,data,stats}）
    matrix/{championId}.json  单英雄 × 强化矩阵（行数组）
    bundle-state.json         下载状态机（版本/下次检查/失败计数/条数）
  game-assets/lcu/            旧版图标缓存（只读兼容：augment/champion/item/profile/spell）
  user-store/                 用户库（工位3 负责）
```

- [`paths::BusinessPaths`] 提供 `init()`（只创建、不删除）与 `verify()`（只读校验）。
- [`hextech::BundleStore`] 直接读旧目录，所以**不需要迁移旧缓存**即可离线复验。

## 本地测试包入口（`rp-biz`）

```powershell
# 0) 加载仓库环境（Rust/MSVC）
. .\scripts\env.ps1

# 1) 初始化一个新的本地测试包目录（cache/ assets/ reports/ hextech/aramgg/）
cargo run -p rp-business --bin rp-biz -- init --root .\artifacts\business-test

# 2) 用旧数据副本做离线校验（只读，不联网）——期望 16.21.6 / 251 / 231 / 173 / 173
cargo run -p rp-business --bin rp-biz -- verify --root "C:\Users\<user>\.rankpeek"

# 3) 读取数据包状态（版本 / 条数 / 下次检查时间 / stale）
cargo run -p rp-business --bin rp-biz -- status --root "C:\Users\<user>\.rankpeek"

# 4) 离线降级演示：模拟网络不可用，验证"返回缓存并标记 stale"
cargo run -p rp-business --bin rp-biz -- check --root .\artifacts\business-test --offline --force \
  --base-url https://bundle.invalid/aramgg

# 5) 静态资产索引：旧 LCU 图标缓存 + 安装包 public（只读），索引写到测试包目录
cargo run -p rp-business --bin rp-biz -- assets-index --root .\artifacts\business-test \
  --public "D:\RankPeek\resources\public" --json
cargo run -p rp-business --bin rp-biz -- assets-verify --root .\artifacts\business-test \
  --public "D:\RankPeek\resources\public" --json

# 6) 真实检查更新（需要分发地址；仓库不写真实地址）
$env:RANKPEEK_HEXTECH_BUNDLE_BASE_URL = "https://<your-bundle-host>/hextech/aramgg"
cargo run -p rp-business --bin rp-biz -- check --root .\artifacts\business-test --force
```

退出码：`0` 成功；`1` `check` 网络/校验失败（但缓存可能仍可用，看输出里的
`offline snapshot: available=true stale=true`）；`2` 参数/校验失败（如 `verify` 未安装数据包）。

## 行为契约（对齐旧版 `AramggBundleService`）

| 项 | 旧版行为 | Rust 实现 |
| --- | --- | --- |
| 检查节奏 | 启动 90s 后一次、之后每 6h 醒；受 `minIntervalHours`（默认 36h）约束 | `BundleConfig` + `next_check_at`；`check(false)` 未到点不发请求 |
| 下载冷却 | manifest 的 `minIntervalHours`，±10% 抖动；无数据时自愈立即下载；手动检查无视 CD | 同左（`jitter()` 确定性混洗，无 `rand` 依赖） |
| 失败退避 | 30min 起步指数退避，最长 6h；成功清零 | 同左（`BACKOFF_BASE_MS`/`MAX_BACKOFF_MS`） |
| 完整性 | bytes + sha256；坏包重试换 CDN 节点（`?cb=`） | 同左（`store.install_verified` + 重试 URL 加 `?cb=`） |
| 安装原子性 | 先写 `.staging` 再逐文件替换，删除旧版本多余矩阵 | 同左（`BundleStore::install_json`） |
| 离线降级 | 失败保留本地数据继续用；本地也没有 → 空 | `snapshot()` 返回缓存 + `stale=true`；无数据 `available=false` |
| 样本口径 | 胜率/选取率是字符串小数，样本不足为 `null`，**不得当 0** | `Option<String>` + `parse_fraction() -> Option<f64>` |
| 网络请求 | UA `RankPeek/<ver>`、8s 超时、不声明 `Accept-Encoding: gzip` | `UreqTransport` 同左；响应体有上限 |

与旧版的一处刻意差异：`BundleStatus.nextCheckAt` 用 **Unix 毫秒**（状态文件本来就是毫秒），
旧版 HTTP DTO 里是 ISO 字符串。需要展示时用 `time::format_iso8601_utc`。

## 模块

| 模块 | 职责 |
| --- | --- |
| `paths` | 数据根布局、`init()`/`verify()` |
| `cache` | 通用文件缓存：key 安全化、sidecar 元数据、TTL、过期读、原子写 |
| `http` | `HttpTransport` trait；`UreqTransport`（ureq + native-tls/schannel）；`mock::MockTransport`（离线测试） |
| `hextech::model` | 旧格式 serde 结构 + 字符串小数/整数解析 |
| `hextech::parse` | "数组 + 内嵌 JSON"容错解析、整包解析 |
| `hextech::store` | 旧布局读写、sha256/gzip 校验、原子安装、状态文件 |
| `hextech::service` | 检查/下载状态机、过期/退避/离线降级、`BundleStatus`/`BundleSnapshot` |
| `hextech::query` | 榜单只读查询 API（强化榜/英雄榜/详情/最佳强化/定义集，供 UI，不联网） |
| `assets` | 静态资产索引：扫描旧 `game-assets/lcu` + 安装包 `public`，写 `assets/index.json` 并离线校验 |
| `legacy_frontend` | 旧前端 UI 业务逻辑移植（RP 指数/段位映射/抽个签/公告中心/战绩趋势），逐值对拍见 `docs/research/ui-data-parity.md` |
| `update` | 更新检查/下载：latest.yml 多源回退、版本比较、清单缓存 + stale 降级、sha512/size 校验、原子落盘（不执行安装） |
| `reports` | 报告落盘/历史读取：`reports/<id>.json` 原子写、列表过滤分页、删除、损坏容错、密钥标记拒绝 |
| `modelpack` | 模型包 manifest 只读校验：分发/内置 manifest 解析、pack 目录大小+sha256、active.json、SHA256SUMS、版本/灰度 |
| `bin/rp-biz` | 本地测试包入口（init/verify/status/check/assets-*/update-check/reports-*/modelpack-verify） |

## 测试

```powershell
. .\scripts\env.ps1
cargo test -p rp-business
```

- 121 个测试全部**离线**：不访问外网、不需要旧目录。
- 夹具来自旧数据副本（见 [`tests/fixtures/README.md`](tests/fixtures/README.md)）：
  真实 8 条强化定义 / 8 行全局榜 / 8 个英雄 / 2 个完整矩阵 / 真实 `bundle-state.json`；
  `bundle/bundle-16.21.6.json` 是由子集拼出的旧版整包根结构，用于模拟下载。
- `tests/local_http_bundle.rs` 在 `127.0.0.1` 起最小 HTTP 服务，用真实 `ureq` 走
  "manifest → 下载 gz → 校验 → 安装"全链路（仅回环，不访问外网）。
- `tests/hextech_query.rs` 用旧夹具验证榜单查询 API（强化榜/英雄榜/详情/最佳强化/空数据降级）。
- `tests/update_check.rs` 用本地回环 HTTP + MockTransport 验证更新检查/下载/缓存降级（不执行安装）。
- `tests/reports.rs` 用合成报告夹具验证落盘/列表/详情/删除/损坏容错/密钥拒绝。
- `tests/modelpack.rs` 用合成 pack 目录验证 manifest/pack/active/SHA256SUMS 只读校验；设置
  `RANKPEEK_MODELPACK_DIR` 可对真实 pack 目录做只读校验。
- `tests/cli.rs` 直接运行 `rp-biz` 验证 init/verify/status/check --offline/assets-*/update-check/reports-*/modelpack-verify。
- 可选真机只读校验：`RANKPEEK_LEGACY_DATA_ROOT="C:\Users\<user>\.rankpeek"` 后跑
  `cargo test -p rp-business --test offline_bundle -- --nocapture`。
- 真实分发端点测试：用 `RANKPEEK_HEXTECH_BUNDLE_BASE_URL` 手动跑 `rp-biz check` 即可；
  仓库不写真实地址、也不把真实端点测试放进默认 `cargo test`。

## 旧前端 UI 数据（legacy_frontend，给工位2）

按 RP 1.6.1 界面基准移植的首页/标题栏数据逻辑，全部离线测试：

| 模块 | 入口 | 对拍/验证 |
| --- | --- | --- |
| RP 指数 | `legacy_frontend::rp_index::{create_match_rp_index_model, create_rp_trend_label, format_rp_score}` | 旧打包 chunk `matchRpIndex-B9tsDtam.js` 真实 200 场逐值对拍（3 场排位数值全一致，容差 1e-9） |
| 段位映射 | `legacy_frontend::tier_map::{get_tier_cn, get_tier_short, tier_icon_file, format_rank_tier, TierDisplay}` | 旧 `constants.ts`/`rankDisplay.ts`/组件 import 逐值测试 |
| 抽个签 | `legacy_frontend::fortune::{FortuneStore, draw_daily_fortune, get_current_fortune, FORTUNE_POOL}` | 旧 `homeInsights.ts` 注入 RNG 8 场景对拍；新确定性种子（日期+账号） |
| 公告中心 | `legacy_frontend::announcements::{AnnouncementCenter, AnnouncementConfig, AnnouncementStateStore, parse_announcement_body}` | 旧 `rankpeekCloudClient.ts` 语义；离线夹具 + HTTP MockTransport，不请求真实云端 |
| 战绩趋势 | `legacy_frontend::trends::{aggregate_trend, TrendEntry, TrendOptions, ...}` | 真实 3 场排位 + 10 场海斗夹具；队列/分路/RP 指数/滚动胜率 |

```rust
use rp_business::legacy_frontend::{
    create_match_rp_index_model, MatchRpIndexOptions, MatchRpIndexModel,
    aggregate_trend, TrendEntry, TrendOptions, TrendQueue, TrendMetric,
    TierDisplay, FortuneStore, draw_daily_fortune, get_today_key,
    AnnouncementCenter, AnnouncementConfig, AnnouncementStateStore,
};
```

完整字段/口径/待确认项见 [docs/research/ui-data-parity.md](../../docs/research/ui-data-parity.md)；夹具来源与隐私说明见
[tests/fixtures/ui-parity/README.md](tests/fixtures/ui-parity/README.md)。

## 依赖

新增依赖只在本 crate 的 `Cargo.toml`（不改 workspace）：
`flate2`（gzip）、`sha2`（完整性校验）、`ureq`（native-tls，Windows 走 schannel，
不引入 rustls/ring 的 C 构建依赖）。`Cargo.lock` 的变更由负责人集成时统一提交。

## UI 接入（rp-app / 工位2 参考）

```rust
use std::sync::Arc;
use rp_business::hextech::{BundleConfig, BundleStore, HextechService};
use rp_business::http::UreqTransport;
use rp_business::paths::BusinessPaths;
use rp_business::time::SystemClock;

let paths = BusinessPaths::from_env(); // RANKPEEK_LOCAL_DATA_ROOT 或旧版默认目录
let service = HextechService::new(
    BundleStore::new(paths.hextech_bundle_dir()),
    UreqTransport::new(),
    Arc::new(SystemClock),
    BundleConfig::from_env(), // RANKPEEK_HEXTECH_BUNDLE_BASE_URL（空 = 只读本地，不联网）
);

// 榜单页：一次拿全部只读视图（不联网）
let query = service.query();
let board = query.augment_board();            // 强化榜
let champions = query.champion_board();       // 英雄榜
let detail = query.champion_detail(157);      // 单英雄详情（自算 tier/rank）
let best = query.best_augments(157, 3);       // 悬浮窗/详情页最佳强化

// 状态与离线降级：snapshot.stale=true 时 UI 提示“数据可能不是最新”，但数据照常展示
let status = service.status();
let snapshot = service.snapshot();
```

报告（落盘/历史）与更新检查同样有独立入口：`reports::ReportStore`、`update::UpdateChecker`；
模型包只读校验见 `modelpack::check_pack`。