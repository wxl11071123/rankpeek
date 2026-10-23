import { statSync } from 'fs'
import type Database from 'better-sqlite3'
import type { LocalStorageHealthStats, LocalStorageRetentionResult, SqliteDatabase } from '../types.ts'

const MATCH_RECORDS_PER_ACCOUNT_LIMIT = 200

type PreparedStatement = Database.Statement

export interface StorageMaintenanceRepository {
  runStorageRetention(): LocalStorageRetentionResult
  getStorageHealthStats(databasePath: string): LocalStorageHealthStats
}

export function createStorageMaintenanceRepository(connection: SqliteDatabase): StorageMaintenanceRepository {
  const listMatchRecordAccounts = connection.prepare(`
    SELECT DISTINCT account_puuid AS accountPuuid
    FROM match_records
  `)

  /*
   * 每个账号只保留最新 200 场。
   *
   * 旧实现用 ROW_NUMBER() 窗口函数对**全表**排序一次，库大了会一次性扫全库；
   * 现在按账号循环，只坐在 idx_match_records_account_retention
   * (account_puuid, COALESCE(game_creation, 0) DESC, id DESC) 上取前 200 行 + 删除剩余，
   * 每个账号的工作量与该账号的条数相关，不再是全表排序。
   */
  const deleteOverflowMatchRecords = connection.prepare(`
    DELETE FROM match_records
    WHERE id IN (
      SELECT id
      FROM match_records
      WHERE account_puuid = @accountPuuid
      ORDER BY COALESCE(game_creation, 0) DESC, id DESC
      LIMIT -1 OFFSET @limit
    )
  `)

  const deleteOrphanedAiAnalysis = connection.prepare(`
    DELETE FROM ai_analysis_results
    WHERE match_id IS NOT NULL
      AND match_id <> ''
      AND NOT EXISTS (
        SELECT 1
        FROM match_records
        WHERE match_records.account_puuid = ai_analysis_results.account_puuid
          AND match_records.match_id = ai_analysis_results.match_id
      )
  `)

  const deleteOrphanedMatchDetails = connection.prepare(`
    DELETE FROM match_details
    WHERE NOT EXISTS (
      SELECT 1
      FROM match_records
      WHERE match_records.region = match_details.region
        AND match_records.match_id = match_details.match_id
    )
  `)

  const countMatchRecords = connection.prepare('SELECT COUNT(*) AS count FROM match_records')

  const runRetentionTransaction = connection.transaction((): LocalStorageRetentionResult => {
    let matchRecordsDeleted = 0
    const accounts = listMatchRecordAccounts.all() as Array<{ accountPuuid: string }>
    for (const account of accounts) {
      matchRecordsDeleted += deleteOverflowMatchRecords.run({
        accountPuuid: account.accountPuuid,
        limit: MATCH_RECORDS_PER_ACCOUNT_LIMIT
      }).changes
    }

    const aiAnalysisDeleted = deleteOrphanedAiAnalysis.run().changes
    const matchDetailsDeleted = deleteOrphanedMatchDetails.run().changes
    const retained = countMatchRecords.get() as { count: number }

    return {
      matchRecordsDeleted,
      matchDetailsDeleted,
      aiAnalysisDeleted,
      matchRecordsRetained: retained.count
    }
  })

  // 存储健康统计（设置页打开时看）：统计语句预编译复用，避免每次重编译。
  const readPageCount = connection.prepare('PRAGMA page_count')
  const readPageSize = connection.prepare('PRAGMA page_size')
  const readFreelistCount = connection.prepare('PRAGMA freelist_count')
  const recordCounts = connection.prepare(`
    SELECT
      (SELECT COUNT(*) FROM summoner_accounts) AS accountCount,
      (SELECT COUNT(*) FROM match_records) AS matchRecordCount,
      (SELECT COUNT(*) FROM match_details) AS matchDetailCount,
      (SELECT COUNT(*) FROM ai_analysis_results) AS aiAnalysisCount,
      (
        SELECT COUNT(*)
        FROM ai_analysis_results
        WHERE match_id IS NOT NULL
          AND match_id <> ''
          AND NOT EXISTS (
            SELECT 1
            FROM match_records
            WHERE match_records.account_puuid = ai_analysis_results.account_puuid
              AND match_records.match_id = ai_analysis_results.match_id
          )
      ) AS orphanSingleMatchAiCount
  `)
  const jsonStats = connection.prepare(`
    SELECT
      (SELECT AVG(LENGTH(raw_summary_json)) FROM match_records) AS matchSummaryJsonAvgBytes,
      (SELECT MAX(LENGTH(raw_summary_json)) FROM match_records) AS matchSummaryJsonMaxBytes,
      (SELECT AVG(LENGTH(raw_detail_json)) FROM match_details) AS matchDetailJsonAvgBytes,
      (SELECT MAX(LENGTH(raw_detail_json)) FROM match_details) AS matchDetailJsonMaxBytes,
      (SELECT AVG(LENGTH(output_json)) FROM ai_analysis_results) AS aiOutputJsonAvgBytes,
      (SELECT MAX(LENGTH(output_json)) FROM ai_analysis_results) AS aiOutputJsonMaxBytes
  `)
  const maxMatchesPerAccount = connection.prepare(`
    SELECT account_puuid AS accountPuuid, COUNT(*) AS matchCount
    FROM match_records
    GROUP BY account_puuid
    ORDER BY matchCount DESC, account_puuid ASC
    LIMIT 10
  `)

  function getStorageHealthStats(databasePath: string): LocalStorageHealthStats {
    const counts = recordCounts.get() as {
      accountCount: number
      matchRecordCount: number
      matchDetailCount: number
      aiAnalysisCount: number
      orphanSingleMatchAiCount: number
    }
    const json = jsonStats.get() as {
      matchSummaryJsonAvgBytes: number | null
      matchSummaryJsonMaxBytes: number | null
      matchDetailJsonAvgBytes: number | null
      matchDetailJsonMaxBytes: number | null
      aiOutputJsonAvgBytes: number | null
      aiOutputJsonMaxBytes: number | null
    }

    return {
      databasePath,
      fileBytes: statSync(databasePath).size,
      pageCount: readPragmaNumber(readPageCount),
      pageSize: readPragmaNumber(readPageSize),
      freelistCount: readPragmaNumber(readFreelistCount),
      ...counts,
      maxMatchesPerAccount: maxMatchesPerAccount.all() as Array<{ accountPuuid: string; matchCount: number }>,
      ...json
    }
  }

  return {
    runStorageRetention() {
      return runRetentionTransaction()
    },
    getStorageHealthStats
  }
}

function readPragmaNumber(statement: PreparedStatement): number {
  const row = statement.get() as Record<string, number> | undefined
  const value = row ? Object.values(row)[0] : 0
  return typeof value === 'number' && Number.isFinite(value) ? value : 0
}
