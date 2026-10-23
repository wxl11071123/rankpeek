import { defineConfig } from 'vite'
import { resolve } from 'path'

export default defineConfig({
  // 不要把 public/ 复制进 dist/main —— 主进程运行时是从 resources/public 读的
  // （见 hextech/recognizer.ts 的 modelDirs：第一优先就是 process.resourcesPath/public），
  // 而 dist/main 旁边那份**永远不会被读到**（查找顺序里的 dist/public 根本不存在）。
  // 之前每个 bundle 都白带一份 public/：game-assets 2.45MB + 模型 0.84MB + 快照 1.47MB。
  publicDir: false,
  build: {
    outDir: resolve(__dirname, 'dist/main'),
    emptyOutDir: true,
    // 主进程不是浏览器，没有 modulepreload/document。关掉它可以省掉 vite 往
    // app:checkUpdate 动态 import 上挂的 __vite__mapDeps 依赖表（~2.9KB）。
    // 注：非 lib 构建下 vite 仍会保留一层 __vitePreload 包装（内部是 if(false) 死代码），
    // 实测 deps 为 undefined 时它就是 `return baseModule()`，行为与 lib 单入口构建一致。
    modulePreload: false,
    // 多入口（原来是 lib 单入口，只能出一个 main.js）：
    //   main   → dist/main/main.js     Electron 主进程（只做 IPC 转发，不再同步跑 SQL）
    //   dbHost → dist/main/dbHost.js   better-sqlite3 宿主进程入口（utilityProcess.fork 的对象）
    // 必须是 CJS：package.json 没有 "type": "module"，Electron 也按 CJS 加载 dist/main/main.js。
    // 两个入口共用的模块（database/index.ts 等）会落到 chunks/ 里；打包时
    // build.asarUnpack 把整个 dist/main 解出来，保证 dbHost.js 的 require('./chunks/...') 也能解析。
    rollupOptions: {
      input: {
        main: resolve(__dirname, 'src/main/main.ts'),
        dbHost: resolve(__dirname, 'src/main/database/host/dbHostMain.ts')
      },
      external: [
        'electron',
        'better-sqlite3',
        'child_process',
        'path',
        'fs',
        'http',
        'https',
        'url',
        'os',
        'stream',
        'events',
        'util',
        'buffer',
        'crypto',
        'net',
        'tls',
        'zlib',
        'querystring',
        'node:fs',
        'node:fs/promises',
        'node:https',
        'node:path',
        'node:url',
        'node:os',
        'node:crypto',
        'node:child_process',
        // 组合推荐快照是 gzip 的，主进程用 zlib 解（渲染进程那边没有 zlib）
        'node:zlib'
      ],
      output: {
        format: 'cjs',
        entryFileNames: '[name].js',
        chunkFileNames: 'chunks/[name]-[hash].js'
      }
    },
    minify: false
  }
})
