# 强化名模板库（hextech-templates）

识别海斗强化名字用的**模板**，不是训练出来的模型，而是按游戏真实字体渲染的图片。

## 这些文件是什么

| 文件 | 说明 |
|---|---|
| `templates.bin` | 211 张模板打包成的单个二进制。每张 250×25 的 8 位灰度图，按 `manifest.json` 里 `names` 的顺序排列，共 211×6250 = 1318750 字节 |
| `manifest.json` | 字体、字号、渲染方式、名字顺序 |

## 字体是怎么确定的

1. 从网上流传的「英雄联盟改字体教程」里看到游戏会读 `fzdhtk / fztxhk / fzhyszk` 三个字体名
2. 在游戏资源包 `Game/DATA/FINAL/UI.wad.client`（425MB）里搜到字体内部名 **`FZDaHei-B02`** 和路径 `ASSETS/UX/Fonts/`
3. 资源数据是压缩的，直接抠失败；改用下载到的**方正大黑（GBK 版）**验证

## 渲染参数（拟合出来的，不是猜的）

四维网格搜索（字号 × 字距 × 笔画粗细 × 平移），目标函数是二值 IoU，和 162 个强化的真实截图比对：

| 参数 | 值 |
|---|---|
| 字体 | 方正大黑（FZDaHei） |
| 字号 | **21** |
| 字距 | **0** |
| 加粗 | 无 |
| 渲染 | 4 倍分辨率绘制 → LANCZOS 缩回 250×25 |
| 二值门槛 | 灰阶 > 160 |

拟合结果：和真实截图逐像素 IoU **0.907 ~ 0.978**（同一个名字的两张真实截图之间是 0.98~1.00，也就是说已经贴着上限了）。所有样本收敛到同一组参数，这是「字体找对了」的直接证据。

对比：系统自带的黑体（SimHei）最好只能到 0.73，且需要字号 20.25、字距 +0.5、加粗 0.33px 等一堆补偿。

## 怎么用

```ts
import { readFileSync } from 'node:fs'
import { loadTemplateBank } from './src/main/hextech/templateMatch.ts'
import { recognizeSlotsByTemplate, recognizeSlotsByTemplateAsync } from './src/main/hextech/pipeline.ts'

const manifest = JSON.parse(readFileSync('public/hextech-templates/manifest.json', 'utf-8'))
const bin = new Uint8Array(readFileSync('public/hextech-templates/templates.bin'))
const bank = loadTemplateBank(bin, manifest.names, manifest.width, manifest.height)

// 同步（脚本/测试）
const hits = recognizeSlotsByTemplate(slots, bank)

// 分片（主进程）：每 1ms 让出一次事件循环
const hits2 = await recognizeSlotsByTemplateAsync(slots, bank)
```

命中结果带 `name / score / second / margin`。**`margin` 是判据**：越小越不确定，
调用方应该在 margin 低于阈值时不显示（产品要求是「显示错名字比不显示更糟」）。

## 性能

| 版本 | 耗时 |
|---|---|
| 初版（全画布点积 + 9 档缩放） | 21.4 ms/帧 |
| 加宽度剪枝 | 21.4 → 14.3 ms/帧 |
| 点积只算非零列交集 | 14.3 → **8.2 ms/帧** |

以及两个不靠提速的手段：

- `matchStripAsync` / `recognizeSlotsByTemplateAsync`：生成器 + 每 1ms 让出事件循环，
  单次占用不超过一档缩放，和 `recognizeSlotsGen` 同一套做法
- `CachedTemplateMatcher`：用 `stripSignature` 判断帧有没有变，面板静止期间直接复用上次结果

## 离线评测（884 帧已标注真实图 / 162 个强化）

```
node --experimental-strip-types scripts/devtools/hextech-template-eval.mjs
```

| 门槛 | 按帧准确率 | 按强化投票 |
|---|---|---|
| 不限 | 98.76% | **100.00%**（162/162） |
| margin ≥ 0.02 | 99.88%（覆盖 98.3%） | 100.00% |
| margin ≥ 0.05 | **100.00%（覆盖 96.7%）** | 100.00% |
| margin ≥ 0.10 | 100.00%（覆盖 92.7%） | 100.00% |

**训练数据为零。** 211 个名字全部覆盖，包括那 42 个从没在游戏里遇到过的。

## 怎么重新生成

```
python tmp/ml-exp/gen_templates.py    # 逐张出 PNG（调试用）
python tmp/ml-exp/pack_templates.py   # 打包成 templates.bin + manifest.json
```

字体文件放在 `tmp/ml-exp/fonts/*.ttf`（方正大黑，商用字体，不在仓库里）。
