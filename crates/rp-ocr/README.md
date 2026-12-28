# rp-ocr · 海斗识别与推荐（工位5）

旧版 RP 1.6.1 的「海斗强化识别 + 推荐排序」的 Rust 复刻，来源是 Electron 主进程 TypeScript
（rankpeek-frontend/src/main/hextech/）。链路调研、文件清单与对拍证据见
[docs/research/ocr-pipeline.md](../../docs/research/ocr-pipeline.md)。

## 模块

| 模块 | 内容 | 旧版来源 |
| --- | --- | --- |
| ocr | 24x24 字分类器 MLP（576→192→606）+ 切字 + 名字表约束解码 + 模糊对齐 + 闸门 | model.ts / pipeline.ts / fuzzyDecode.ts / recognizer.ts |
| combo | combo.bin（RPHT0001 gzip）解析 + L0..L3 收缩估计 + 装备推荐排序 | combo.ts |
| equipment | v2 分片装备推荐（runtime.json.gz + choose/win RPPK 模型，153 维，5 敌出装预测） | experimental/enemyEquipmentRank.ts |
| modelpack | RPPK v1 GBDT pack 解析 / 树遍历 / 136 特征 / 批量打分 | model/ 目录 |
| snapshot | 推荐/模板快照清单（JSON）与 combo 头数据模型 | recommendationPack.ts / combo.ts |
| sha256 | 零依赖 SHA-256（pack 与夹具校验） | - |

## 快速开始

### 识别一帧

    use rp_ocr::{Recognizer, RgbaFrame, SlotLayout};

    // 抓屏侧（rp-capture）交来的标题条：RGBA8、行优先、紧密 stride。
    // 真实几何直接用旧版 captureGeom 的等价实现（1080p 三卡标题条 978x43、四卡 1354x43）。
    let (layout, strip) = SlotLayout::canonical_title_strip(1920, 3)?;
    // strip = { x: 472, y: 422, width: 978, height: 43 }（canonical 坐标，供抓屏裁剪用）
    let recognizer = Recognizer::load(Path::new("fixtures/ocr/model"), layout)?;
    let frame = RgbaFrame::with_metadata(978, 43, pixels, Some(65), now_ms)?;
    let result = recognizer.recognize(&frame);
    for card in &result.cards {
        println!("slot {} -> {:?} (augmentId {:?}, confidence {:.3})",
            card.slot, card.name, card.augment_id, card.confidence);
    }
    // 静帧缓存：签名相同说明画面没变，可直接复用上次结果。
    let signature = recognizer.frame_signature(&frame)?;

卡位布局来自旧版 captureGeom（三卡 250/249/250、四卡 4x250，槽高 65、标题条裁掉顶部 22 行）；
工位4 按几何裁好标题条后，把 CapturedFrame 的 width/height/data 直接塞进 RgbaFrame 即可
（stride 需紧密；region 只用于坐标映射，不进识别）。

### 统计推荐（combo.bin）

    use rp_ocr::combo::ComboSnapshot;

    let combo = ComboSnapshot::load(Path::new(".research/ocr/combo/combo.bin"))?;
    // 识别出的三张牌 -> augmentId 候选，按收缩估计排序。
    let estimates = combo.estimate_augments(champion_id, Some(&picked_ids), &candidate_ids);
    let items = combo.recommend_items_default(champion_id, &picked_ids, 6);
    // 面板三选一排序 + 转成共享契约 rp_core::recommend::RecommendationList（界面直接消费）：
    let offered = vec![(1001u32, "泰坦的坚决".to_string()), (1002u32, "尖端发明家".to_string())];
    let list = combo.recommendation_list(champion_id, &picked_ids, &offered);

### v2 分片装备推荐（敌方出装预测）

    use rp_ocr::equipment::EquipmentShard;

    // 分片目录：equipment/<championId>/{runtime.json.gz, choose.pack.gz, win.pack.gz}
    let shard = EquipmentShard::load_dir(Path::new(".research/ocr/equipment/1"))?;
    let inventories = vec![vec![3006, 3031], vec![], vec![3157], vec![6673], vec![3143]];
    let rank = shard.rank(5, 1, &[1002, 1004], &inventories, None)?;

### GBDT 装备候选打分

    use rp_ocr::modelpack::{score_batch, ScoreBatchRequest, ModelPack};

    let pack = ModelPack::load_dir(Path::new("path/to/modelpack"))?;
    let tables = pack.feature_tables()?;
    let response = score_batch(&pack.pack, &tables, &ScoreBatchRequest { .. })?;

## 端到端离线 demo（不依赖游戏）

    . .\scripts\env.ps1
    # 默认：用 fixtures 里三张真实标注标题条合成 250x43 三卡帧 -> 识别 -> combo 推荐
    cargo run -p rp-ocr --example offline_pipeline
    cargo run -p rp-ocr --example offline_pipeline -- --json
    # 真实 PNG 帧（RGBA/RGB/灰度 8bit）
    cargo run -p rp-ocr --example offline_pipeline -- --png .research\ocr\demo-frame.png
    # 原始 RGBA8 帧（即 rp-capture::CapturedFrame.data 的布局；978/1354 宽自动用 canonical 几何）
    cargo run -p rp-ocr --example offline_pipeline -- --frame .research\ocr\demo-frame.rgba --width 750 --height 43
    cargo run -p rp-ocr --example offline_pipeline -- --frame capture-978x43.rgba --width 978 --height 43 --geometry canonical
    # 真实 WGC 帧：整帧 PNG + 抓屏侧裁剪区域（工位4 CapturedFrame 的 region）
    cargo run -p rp-ocr --example offline_pipeline -- --png .research\capture\grab-leagueclientux_exe-1796057636892-full.png --crop 0,0,1600,48
    # 把默认合成帧写成 RGBA，供抓屏侧/回归脚本复用同一份输入
    cargo run -p rp-ocr --example offline_pipeline -- --dump-frame .research\ocr\demo-frame.rgba

combo 快照默认读 .research/ocr/combo/combo.bin；不存在时仍输出识别结果，推荐部分提示跳过。

## 对拍（实测数字）

| 对拍 | 规模 | 结果 | 命令 |
| --- | --- | --- | --- |
| 抓屏几何 vs 旧版 captureGeom | 4 个 canonical 宽度 x 3/4 卡 | 标题条/卡位区间/闸门高度全部一致 | cargo test -p rp-ocr |
| 真实 WGC 帧联调 | 7 帧（League 客户端/Notepad，含裁剪区域） | 全部空结果、无假阳性/panic | cargo test -p rp-ocr --test capture_frames |
| 特征工程 vs numpy | 64 行 x 136 列 | 列 0..25 逐位一致、26..135 <=1e-6 | cargo test -p rp-ocr |
| GBDT 树遍历探针 | 312 条 | 312/312，margin 逐位一致 | cargo test -p rp-ocr |
| GBDT 端到端 golden | 1000 条 | 1000/1000，margin 差 0，score 差 2.98e-8 | cargo test -p rp-ocr |
| OCR 固定像素帧 vs 旧版 TS | 10 帧 | 逐槽一致 | cargo test -p rp-ocr |
| OCR 全量真实标注 vs 旧版 TS | 288 帧 / 864 槽 | 864/864 逐槽一致；真名准确率 95.25%（与旧版相同） | cargo test -p rp-ocr --release --test ocr_labeled_full -- --ignored |
| combo 收缩估计 vs 旧版 TS | 48 组 / 480 条 | 480/480 一致（winRate 差 <=1e-9） | cargo test -p rp-ocr --test combo_golden |
| combo 装备推荐 vs 旧版 TS | 24 组 / 144 行 | 144/144 一致 |
| v2 分片装备推荐 vs 旧版 TS | hero 1：20 条（6 个 stage:route x 已选组合 + 阶段 2 成品） | 20/20 一致（core/items/count + affinity/victory/score 逐值） |
| equipment 全量分片 | 173 英雄 / 521 文件 / 82490 候选组合 | 全部通过校验（catalog sha/字节/词表/route/failures） |
| equipment 全量抽样对拍 | 173 英雄 / 541 条 | 541/541 一致（release --ignored） |
| 玩法推荐 RPA3 vs 旧版 TS | 173 英雄 / 341 玩法；748 组排序（2244 行）+ 341 组乐队证据 | 全部一致（候选 200274 / pair 10630694） | cargo test -p rp-ocr --release --test playstyle_golden -- --ignored |

夹具与数据准备见 [fixtures/README.md](fixtures/README.md)：小夹具（1.4MB）进 git，
7.6MB GBDT pack / 1.4MB golden / 865 张标注条 / combo.bin 在 .research/ocr/（gitignore，
路径 + sha256 已记录）。

## 依赖

- 运行时：serde / serde_json（float_roundtrip 保证 golden 浮点逐位一致）/ thiserror / flate2（combo gzip）。
- 仅示例：png（读真实 PNG 帧，不进发布二进制）。

## 待测

- 真实 WGC 帧接入（工位4 交付后联调；当前用固定像素夹具）。
- 玩法推荐：RPA3 快照 + band-affinity 已复刻并抽样对拍；待做：全量排序对拍、worker/UI 接线、真机验证。
- equipment v2 分片：173 英雄全量解析/校验 + 541 条抽样对拍已通过；item legality 按 items.json 合法目录校验
  （散件/早期装按模型词表放行）。待做：worker/UI 接线、按 item-map flags 的逐阶段可购买性过滤（需 v2 自己的
  16.23 物品目录口径）。
- 模板匹配通道（旧版默认关闭）、四卡实机、不同缩放/显示器、hover 态、WGC 首帧。
- 旧版 Java 后端榜单/aramgg 数据不在本工位范围。
