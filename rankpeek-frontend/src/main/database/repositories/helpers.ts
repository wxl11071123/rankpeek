import type { SqliteDatabase } from '../types.ts'

export function nowIso() {
  return new Date().toISOString()
}

export function nullableString(value: string | null | undefined): string | null {
  return typeof value === 'string' ? value : null
}

export function nullableNumber(value: number | null | undefined): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null
}

export function booleanToInteger(value: boolean | number | null | undefined): number | null {
  if (value === null || value === undefined) {
    return null
  }

  return value === true || value === 1 ? 1 : 0
}

export function integerToBoolean(value: number | null | undefined): boolean | null {
  if (value === null || value === undefined) {
    return null
  }

  return value === 1
}

export function jsonText(value: unknown): string {
  if (typeof value === 'string') {
    return value
  }

  return JSON.stringify(value)
}

export function optionalJsonText(value: unknown): string | null {
  if (value === undefined || value === null) {
    return null
  }

  return jsonText(value)
}

export function normalizedLimit(value: number | undefined, defaultValue = 50, maxValue = 200) {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    return defaultValue
  }

  return Math.max(1, Math.min(Math.trunc(value), maxValue))
}

export function normalizedOffset(value: number | undefined) {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    return 0
  }

  return Math.max(0, Math.trunc(value))
}

/**
 * 复用 prepared statement。
 *
 * better-sqlite3 的 prepare() 每次都要编译 SQL；列表/详情这类同一 SQL 反复执行的路径
 * （渲染层轮询、详情开关）之前每次调用都重新 prepare。这里按 SQL 文本缓存，
 * 动态拼 WHERE 的语句也能命中（SQL 文本相同即复用）。
 */
export type PreparedStatementCache = (source: string) => ReturnType<SqliteDatabase['prepare']>

export function createStatementCache(connection: SqliteDatabase): PreparedStatementCache {
  const cache = new Map<string, ReturnType<SqliteDatabase['prepare']>>()

  return (source) => {
    const cached = cache.get(source)
    if (cached) {
      return cached
    }

    const statement = connection.prepare(source)
    cache.set(source, statement)
    return statement
  }
}
