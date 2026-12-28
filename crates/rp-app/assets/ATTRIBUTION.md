# 第三方素材署名 / Third-party asset attribution

## 窗口图标 `rankpeek-icon.png`

- 来源：本机已安装的 RankPeek 1.6.1，`D:\RankPeek\resources\public\icon.png`
  （与 `resources\app.asar` 内 `dist/renderer/icon.png` 相同，256x256 RGBA PNG）。
- 用途：Rust 原生主界面的窗口图标（eframe `ViewportBuilder::with_icon`），运行时解码。
- 许可：RankPeek 原项目以 **AGPL-3.0-or-later** 发布；本项目沿用同一许可，并在此保留署名。
- 修改：无（原样复制）。

## 英雄名称映射 `champion-names.json`

- 来源：本机已安装的 RankPeek 1.6.1 前端资产
  `dist/renderer/assets/championSearchAliases-BPI2o1eu.js`（`i` 称号表 + `u` 名称/别名表）。
- 用途：海斗榜单页把数据包里的英雄 id 显示为名称/称号（离线，不依赖 LCU）。
- 许可：同旧版 RankPeek，**AGPL-3.0-or-later**；本文件仅保留 173 条 id→名称/称号，未含别名列表。
- 修改：由 JS 对象导出为 JSON（`{ source, count, champions: { id: { title, name } } }`）。

## 中文字体

- 运行时从本机系统字体目录加载 SimHei / DengXian（`C:\Windows\Fonts\*.ttf`），
  **不随安装包分发**，也不写入仓库。字体本身版权归各自权利人所有。

## 派生素材（第二轮 UI 还原）
- assets/old-ui/nav-icons/*@3x.png 与 bell@3x.png：由旧版侧栏内联 SVG / 公告铃铛 SVG 经旧版 Electron 离屏 canvas 以 3x 渲染成 PNG（白色描边，界面按状态 tint）；源 SVG 同属 RankPeek 1.6.1（AGPL-3.0-or-later）。

## 内置游戏图标

- 来源为本机英雄联盟客户端的 lol-game-data 资源，原图权利归 Riot Games 等相应权利人所有。图标仅用于游戏数据识别和展示，不含玩家头像或皮肤原画。
- 安装版和便携版共用 crates/rp-recommend/assets/game-icons.bin 和 game-icons.in。只保留一份原始图片字节，按类别与数字 ID 建立索引。图标独立于推荐数据包，缺失的新增图标仍可由客户端提供。
- 需要更新时，开启本机游戏客户端，在仓库根目录运行下列命令。核对资源数量和缺图报告，将输出的两个文件一起替换到上述目录，再运行测试。日常构建不需要开启游戏客户端。

      cargo run --locked --offline -p rp-app --example pack_game_icons -- artifacts/icons
      cargo test --locked --offline -p rp-recommend -p rp-app -p rp-overlay
