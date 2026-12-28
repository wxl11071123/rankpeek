# 测试夹具来源（只读旧数据副本）

这些夹具来自本机旧版 RankPeek 1.6.1 的本地自采数据包：

- 来源：`C:\Users\ExampleUser\.rankpeek\hextech\aramgg\`（只读复制，未修改内容）
- 数据版本：`16.21.6`（`legacy/data-version.txt`）
- 只取**子集**控制仓库体积：
  - `legacy/definitions.json`：8 条真实强化定义（含 1001/1238/3176/12317 等）
  - `legacy/global-stats.json`：前 8 行真实全局榜（行格式原样保留）
  - `legacy/champions.json`：`meta` 原样 + 前 8 个英雄的 `data`/`stats`
  - `legacy/matrix/1.json`、`legacy/matrix/157.json`：两个完整真实矩阵文件
  - `legacy/bundle-state.json`：真实下载状态文件（`16.21.6`）
- `bundle/bundle-16.21.6.json`：由上述子集拼出的**旧版整包根结构**，用于离线模拟
  `GET {base}/{file}` 的下载、gzip、sha256、原子安装与过期/退避测试；不是新的数据源。

重新生成：见同目录 `make_fixtures.py`（读取旧数据目录，不联网）。
