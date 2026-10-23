/**
 * TAB IPC 冒烟的运行器。
 *
 * 【为什么需要它而不是直接 npx electron】本机环境带着 `ELECTRON_RUN_AS_NODE`，
 * 不清掉的话 electron.exe 会当普通 node 跑、立刻崩（`ipcMain` 是 undefined）。
 * 注意 PowerShell 里 `$env:X=''` **不算清除** —— Electron 只判断变量存不存在，
 * 空串照样生效。必须真删。
 *
 *   npm run hextech:tab-smoke
 */
import { spawnSync } from 'node:child_process'
import electronPath from 'electron'

const env = { ...process.env }
delete env.ELECTRON_RUN_AS_NODE

const result = spawnSync(electronPath, ['scripts/devtools/hextech-tab-smoke/main.js'], {
  stdio: 'inherit',
  env,
  cwd: process.cwd()
})
process.exit(result.status ?? 1)
