import Database from 'better-sqlite3'
import { mkdirSync } from 'fs'
import { dirname } from 'path'
import type { LocalDatabaseLogger, SqliteDatabase } from './types.ts'

export function createDatabaseConnection(databasePath: string, logger: LocalDatabaseLogger): SqliteDatabase {
  mkdirSync(dirname(databasePath), { recursive: true })
  logger.info(`Local database file: ${databasePath}`)

  const connection = new Database(databasePath)
  /*
   * WAL：读写不互相阻塞，主进程写库时不会卡住读到一半的渲染层查询。
   * synchronous=NORMAL：WAL 模式下只在 checkpoint 时 fsync，省掉每次事务提交的磁盘同步，
   * 大幅减少主进程被 fsync 停顿卡住的时间；崩溃最多丢最近一小段已提交事务（本地缓存可重建）。
   * busy_timeout：多个连接/后台任务撞锁时等待而不是立刻抛 SQLITE_BUSY。
   */
  connection.pragma('journal_mode = WAL')
  connection.pragma('synchronous = NORMAL')
  connection.pragma('foreign_keys = ON')
  connection.pragma('busy_timeout = 5000')

  const journalMode = connection.pragma('journal_mode', { simple: true })
  const synchronous = connection.pragma('synchronous', { simple: true })
  logger.info(`Local database pragmas: journal_mode=${String(journalMode)}, synchronous=${String(synchronous)}`)

  return connection
}
