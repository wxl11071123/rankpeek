# rp-ocr 夹具（工位5）

本目录是 OCR 与推荐的**离线对拍夹具**，全部来自旧版 RP 1.6.1（AGPL-3.0-or-later，与旧工程同许可）。
小文件进 git；大文件（7.6MB GBDT pack、1.4MB golden、865 张标注条）在仓库外 .research/ocr/，
路径与 sha256 见 manifest.json 与 docs/research/ocr-pipeline.md §8。

## 目录

| 路径 | 内容 | 来源 |
| --- | --- | --- |
| features/W.f32、P.f32、tables.json | 装备机制画像 W(531x19 f32) + 敌方玩法先验 P(174x5 f32) | 旧工程 tmp/design/scratch-model 金标准（gen_fixtures.py 产物） |
| features/features-cases.json + features-expected.f32 | 16 组输入 x 4 候选 = 64 行 x 136 列 numpy 参考特征 | 同上 |
| features/batch-cases.json + batch-expected.json | 4 个整次批量打分用例（含 3 source x 4 强化子集）的期望 scores/margins | 同上 |
| modelpack/pack.meta.json | 真实交付模型包的自描述元数据（RPPK v1 布局、id 映射表、runtime_contract） | 旧工程 tmp/modelpack/pack/ |
| modelpack/tables.bin、item-map.bin、catalog.bin、rarity.bin | 模型包伴随表（W/P/英雄/强化/装备映射/目录/稀有度） | 同上 |
| modelpack/manifest.json | 模型包发布清单（sha256/版本） | 同上 |
| ocr/model/ | 0.85MB 字分类器（W1/b1/W2/b2 f32）+ chars.json(606 字) + names.json(252 条) | D:/RankPeek/resources/public/hextech-model |
| ocr/titles/*.gray | 22 张真实标注标题条（250x25 灰度，真名 = 目录名） | 旧工程 tmp/ml-exp/real-tree-1622 |
| ocr/expected-old-ts.json | 同一批固定像素帧的旧版 TS 实现输出（Node 24 跑 pipeline.ts 生成） | 旧工程 rankpeek-frontend/src/main/hextech |
| snapshot/*.json | 安装版推荐快照清单（recommendation-pack / band-affinity / 模板 manifest） | D:/RankPeek/resources/public/ |

## 大文件（不入 git）

| 路径 | 内容 | sha256 |
| --- | --- | --- |
| .research/ocr/modelpack/model-item.pack | RPPK v1 模型（1600 树 / 73600 节点 / 136 特征，7.6MB） | e100fcea1c649d624a1492cacb34ad6a14dc777a3a3e0bc43fbdd4911d115851 |
| .research/ocr/modelpack/golden/*.jsonl | 1000 条端到端 golden + 312 条树遍历探针 | 见 golden.meta.json |
| .research/ocr/titles-gray/*.gray | 865 张真实标注标题条 raw 灰度 | 见 labeled-titles-gray.json |
| .research/ocr/old-ts-full.json | 旧版 TS 对 865 张标注条的逐槽输出 | — |
| .research/ocr/combo/combo.bin | 安装版统计推荐快照（RPHT0001 gzip，2.4MB / 解压 7.79MB，16.23） | 95e12b8aa94ea61dfe3f7e7291381eaf11f7787b35aa25a8b5f29f77f69e2a12 |
| .research/ocr/old-ts-combo.json | 旧版 TS 对 480 条估计 + 144 行装备推荐的输出 | — |
| .research/ocr/equipment/1/ | 安装版 v2 装备分片（runtime.json.gz 4.7MB + choose.pack.gz 209KB + win.pack.gz 130KB） | 见 verification.json |
| .research/ocr/old-ts-equipment-rank.json | 旧版 TS 对 20 条敌方出装预测的输出 | — |
| .research/ocr/equipment-all/ | 安装版全部 173 英雄分片（521 文件 / 181MB）+ items.json/verification.json | 见 verification.json |
| .research/ocr/old-ts-equipment-all.json | 旧版 TS 对 173 英雄 541 条抽样出装预测的输出 | — |
| .research/ocr/playstyle/ | playstyle-augments.json + .bin.gz（RPA3，43MB）+ band-affinity.json/bin | 见 playstyle-augments.json:sha256 |
| .research/ocr/old-ts-playstyle.json | 旧版 TS 对 748 组玩法排序 + 341 组乐队证据的输出 | — |

数据准备命令见 crates/rp-ocr/tests/modelpack_golden.rs 与 tests/ocr_labeled_full.rs 文件头。

## 对拍口径

- 特征工程：列 0..25 逐位一致、26..135 <= 1e-6（带 0 敌方槽的用例旧 numpy 是旧口径，只比 0..25）；
- GBDT：scores/margins <= 1e-6（实测 margin 逐位一致，score 最大差 2.98e-8）；
- OCR：同一批固定像素帧与旧版 TS 逐槽一致（实测 864/864 = 100%），真名准确率与旧版持平（95.25%）；
- combo 统计推荐：480 条收缩估计 + 144 行装备推荐与旧版 TS 一致（winRate 差 <=1e-9）；
- v2 分片装备推荐：hero 1 的 20 条 + 全 173 英雄 541 条抽样出装预测与旧版 TS 一致
  （core/items/count + affinity/victory/score 逐值）；173 分片全量校验通过（82490 候选组合）；
- 玩法推荐：RPA3 快照 173 英雄/341 玩法解析一致（候选 200274 / pair 10630694），748 组排序
  （2244 行）+ 341 组乐队证据与旧版 TS 逐值一致；
- 端到端 demo：cargo run -p rp-ocr --example offline_pipeline（固定帧 -> 识别 -> 推荐）。
