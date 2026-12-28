# OP.GG 上游真实响应样本（裁剪）

- 采集：2026-12-15 19:06–19:13（本地时间），只读 GET https://lol-api-champion.op.gg ，UA `RankPeek/opgg-client`；
- 用途：`crates/rp-client/src/opgg.rs` 归一化/缓存单测；不参与产品默认数据（默认走真实链路；离线模式才用旧的 16.23 归一化夹具）。
- 版本：meta.version = 16.24（旧离线夹具为 16.23）。
- 裁剪说明：上游榜单原始 173/173/261 条（约 172KB/82KB/58KB）；此处每模式保留前 5 条（ranked 额外保留覆盖 TOP/JUNGLE/MID/ADC/SUPPORT 与 counters 的 9 条），meta 原样保留；详情 103 三个模式为完整原始响应（约 18–20KB）。
- 未改字段、未伪造数值；如需全量可用 `scripts`/命令行按相同 URL 重新采集。
