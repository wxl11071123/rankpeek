import { dirname } from 'path'
import { closeLocalDatabase, initLocalDatabase } from '../index.ts'
import { createDbHostDispatcher } from './dispatcher.ts'
import { isDbHostInitFailedMessage, isDbHostShutdownMessage } from './protocol.ts'
import type { DbHostParentPort } from './protocol.ts'
import type { LocalDatabaseLogger } from '../types.ts'

/**
 * 数据库宿主进程入口（vite 多入口里的 dbHost → dist/main/dbHost.js）。
 *
 * 这是整个应用里唯一真正 new better-sqlite3 的地方：同步大查询都在这个进程的事件循环上跑，
 * 卡也只会卡这里，主进程继续处理窗口/IPC/鼠标事件。
 *
 * 协议（见 protocol.ts）：
 *   收 { type: 'init', databasePath, runSmokeTest } → initLocalDatabase(...) → { type: 'ready' }
 *   收 { id, path, args }                          → 调真实 LocalDatabase   → { type: 'result', id, ok, ... }
 *   收 { type: 'shutdown' }                        → close() 后退出
 */

function createPortLogger(parentPort: DbHostParentPort): LocalDatabaseLogger {
  const send = (level: 'info' | 'warn' | 'error', message: string) => {
    try {
      parentPort.postMessage({ type: 'log', level, message })
    } catch {
      // 主进程没了就算了，别在子进程里再抛
    }
  }

  return {
    info: (message) => send('info', message),
    warn: (message) => send('warn', message),
    error: (message) => send('error', message)
  }
}

function run() {
  const parentPort = (process as unknown as { parentPort?: DbHostParentPort | null }).parentPort

  if (!parentPort) {
    console.error('[db-host] process.parentPort 不可用：dbHost.js 只能在 utilityProcess 里跑')
    process.exit(1)
  }

  const logger = createPortLogger(parentPort)
  const dispatcher = createDbHostDispatcher({
    logger,
    openDatabase(databasePath, runSmokeTest) {
      return initLocalDatabase({
        // 子进程里必须显式指定进程内模式：默认值会看 process.versions.electron，
        // 而 utilityProcess 里它也是有值的 —— 不写死就会无限递归 fork。
        mode: 'in-process',
        userDataPath: dirname(databasePath),
        logger,
        runSmokeTest
      })
    },
    closeDatabase() {
      closeLocalDatabase()
    }
  })

  parentPort.on('message', (event) => {
    const message = event?.data

    if (isDbHostShutdownMessage(message)) {
      dispatcher.dispose()
      process.exit(0)
    }

    const response = dispatcher.handle(message)

    if (response) {
      parentPort.postMessage(response)
    }

    if (isDbHostInitFailedMessage(response)) {
      // 初始化失败（库文件损坏之类）：留在原地等主进程决定，但不再接活。
      logger.error('[db-host] 初始化失败，宿主进程不再处理请求')
    }
  })

  // 主进程退出 → 端口关闭 → 自杀，别留孤儿进程占着数据库文件。
  parentPort.on('close', () => {
    dispatcher.dispose()
    process.exit(0)
  })

  process.on('exit', () => {
    dispatcher.dispose()
  })
}

run()
