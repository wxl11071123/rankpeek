# UI 数据对拍夹具（工位7 · 旧前端业务逻辑移植）

## RP 指数（`legacy_frontend::rp_index`）

| 文件 | 大小 | 说明 |
| --- | --- | --- |
| `rp_index_inputs.json.gz` | ~40 KB | 真实数据输入：SGP 最近 200 场（200 个 `{gameId, queueId, detail, timeline, trendLabelParticipantId}`），仅保留 RP 指数算法读取的字段 |
| `rp_index_golden.json.gz` | ~5 KB | 旧前端打包 chunk 的输出（逐玩家逐分钟分数/终局分/趋势标签/不可用原因） |
| `gen-golden.mjs` | <10 KB | 生成脚本（Node 跑旧 `matchRpIndex-B9tsDtam.js`；输入来自旧版运行中后端的只读接口） |

- 旧 JS 出处：`rankpeek-frontend/dist/renderer/assets/matchRpIndex-B9tsDtam.js`
  （源码 `src/renderer/services/matchRpIndex.ts`，旧工程 HEAD `4bd9306d`）。
- 数据窗口：某账号 SGP 最近 200 场（2026-12-01 抓取）。其中排位 420 共 3 场（可计算数值），
  其余 197 场为 2400/3270 等非排位（预期 `not_ranked` 守卫）。
- 隐私：夹具只保留 gameId/queueId/participantId/championId/数值统计，**不含 puuid、召唤师名、对局聊天**；
  `detail.participantIdentities` 等身份字段已裁掉。
- 裁剪等价性：生成脚本对同一批输入分别跑"完整输入"与"裁剪输入"，两者 golden 逐场 JSON 完全相同
  （`prune diffs: 0`）。
- 重新生成（需要旧工程 + 旧版后端可读数据）：见 `gen-golden.mjs` 顶部路径注释；
  真实账号数据不进仓库，重跑前先自行导出到 `artifacts/rp-index/raw/`。

## 抽个签（`legacy_frontend::fortune`）

| 文件 | 大小 | 说明 |
| --- | --- | --- |
| `fortune_golden.json` | ~7.5 KB | 旧 `homeInsights.ts` 打包后注入 RNG 生成的 8 个选择场景（含池 50 条、历史、当天缓存、近 7 日去重、14 条截断） |
| `gen-fortune-golden.mjs` | <5 KB | 生成脚本（需要旧前端 node_modules 的 esbuild 先打包 `homeInsights.ts` 为 ESM） |

- 旧 JS 出处：`rankpeek-frontend/src/renderer/utils/homeInsights.ts`（旧工程 HEAD `4bd9306d`）。
- 新版差异：旧版 `Math.random()` 不可复现；新版任务书要求按日期+账号确定，默认用 sha256 种子；选择逻辑与旧版逐值一致（见 docs/research/ui-data-parity.md §3）。
- 隐私：golden 只含 fortune id/文案/日期字符串，不含账号 key。

## 公告中心（`legacy_frontend::announcements`）

| 文件 | 大小 | 说明 |
| --- | --- | --- |
| `announcements.json` | ~2 KB | 3 条**合成**公告（普通 panel、维护 modal、归档样例），用于离线夹具模式/未读/弹窗测试 |

- 旧 JS 出处：`rankpeek-frontend/src/renderer/services/rankpeekCloudClient.ts` + `components/AnnouncementCenter.vue`/`AppAnnouncements.vue`。
- 不含任何真实云端数据；真实接口联调时只需注入 `RANKPEEK_CLOUD_API_BASE_URL` + 真实 HttpTransport。

## 战绩趋势（`legacy_frontend::trends`）

| 文件 | 大小 | 说明 |
| --- | --- | --- |
| `trends_real_ranked.json` | ~3.7 KB | 真实 3 场排位（rpIndex 取自 RP 指数 golden 的 finalScore + 统计字段）+ 10 场海斗噪声（验证 queueId 过滤）；无 puuid/召唤师名 |

- 旧 JS 出处：`rankpeek-frontend/src/renderer/components/HomeChart.vue` + `services/homeChartEntries.ts`。
- 生成方式：由真实 200 场输入 + `detail-*.json` + `golden-pruned.json` 用脚本裁剪（见 docs/research/ui-data-parity.md §5）。
