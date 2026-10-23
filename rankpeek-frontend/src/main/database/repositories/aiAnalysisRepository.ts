import type {
  AiAnalysisCursor,
  AiAnalysisPage,
  AiMemoryExportPayload,
  AiMemoryStats,
  AiAnalysisDeleteOptions,
  AiAnalysisDeleteResult,
  AiAnalysisListOptions,
  AiAnalysisRepository,
  AiAnalysisResult,
  AiAnalysisResultInput,
  SqliteDatabase
} from '../types.ts'
import {
  createStatementCache,
  jsonText,
  normalizedLimit,
  normalizedOffset,
  nullableString,
  nowIso
} from './helpers.ts'

/**
 * 记忆导出等大查询的分批大小：每批最多 200 行（含 output_json 大文本），
 * 读一批就让出一次事件循环，主进程不会被单个同步 SQL 长时间占住。
 */
export const AI_MEMORY_EXPORT_BATCH_SIZE = 200

interface AiAnalysisResultRow {
  id: number
  account_puuid: string
  match_id: string | null
  analysis_type: string
  subject_key: string | null
  game_version: string | null
  model_name: string | null
  prompt_version: string | null
  input_hash: string | null
  output_json: string
  created_at: string
  updated_at: string
}

interface AiMemoryTypeCountRow {
  analysis_type: string
  count: number
}

interface AiMemorySummaryRow {
  total_count: number
  linked_match_count: number
  earliest_created_at: string | null
  latest_created_at: string | null
}

export function createAiAnalysisRepository(connection: SqliteDatabase): AiAnalysisRepository {
  const prepareCached = createStatementCache(connection)

  const insert = connection.prepare(`
    INSERT INTO ai_analysis_results (
      account_puuid,
      match_id,
      analysis_type,
      subject_key,
      game_version,
      model_name,
      prompt_version,
      input_hash,
      output_json,
      created_at,
      updated_at
    ) VALUES (
      @accountPuuid,
      @matchId,
      @analysisType,
      @subjectKey,
      @gameVersion,
      @modelName,
      @promptVersion,
      @inputHash,
      @outputJson,
      @createdAt,
      @updatedAt
    )
    ON CONFLICT(account_puuid, match_id, analysis_type) DO UPDATE SET
      subject_key = excluded.subject_key,
      game_version = excluded.game_version,
      model_name = excluded.model_name,
      prompt_version = excluded.prompt_version,
      input_hash = excluded.input_hash,
      output_json = excluded.output_json,
      created_at = excluded.created_at,
      updated_at = excluded.updated_at
    RETURNING *
  `)

  // 单条读：getById / findByInputHash 是渲染层频繁调用的热路径，prepare 一次复用。
  const getById = connection.prepare('SELECT * FROM ai_analysis_results WHERE id = ?')
  const findByInputHash = connection.prepare(`
    SELECT *
    FROM ai_analysis_results
    WHERE input_hash = ?
    ORDER BY created_at DESC, id DESC
    LIMIT 1
  `)

  // 键集分页：按 (created_at DESC, id DESC) 翻页，导出时不会 OFFSET 漂移。
  const listFirstPage = connection.prepare(`
    SELECT *
    FROM ai_analysis_results
    WHERE account_puuid = @accountPuuid
    ORDER BY created_at DESC, id DESC
    LIMIT @limit
  `)
  const listPageAfterCursor = connection.prepare(`
    SELECT *
    FROM ai_analysis_results
    WHERE account_puuid = @accountPuuid
      AND (
        created_at < @cursorCreatedAt
        OR (created_at = @cursorCreatedAt AND id < @cursorId)
      )
    ORDER BY created_at DESC, id DESC
    LIMIT @limit
  `)

  const memorySummary = connection.prepare(`
    SELECT
      COUNT(*) AS total_count,
      COUNT(DISTINCT CASE WHEN match_id IS NOT NULL AND match_id <> '' THEN match_id END) AS linked_match_count,
      MIN(created_at) AS earliest_created_at,
      MAX(created_at) AS latest_created_at
    FROM ai_analysis_results
    WHERE account_puuid = @accountPuuid
  `)
  const memoryTypeCounts = connection.prepare(`
    SELECT analysis_type, COUNT(*) AS count
    FROM ai_analysis_results
    WHERE account_puuid = @accountPuuid
    GROUP BY analysis_type
    ORDER BY count DESC, analysis_type ASC
  `)

  function listAnalysisResults(
    accountPuuid: string,
    options: AiAnalysisListOptions | undefined
  ): AiAnalysisResult[] {
    const conditions = ['account_puuid = @accountPuuid']
    const parameters: Record<string, string | number> = {
      accountPuuid,
      limit: normalizedLimit(options?.limit),
      offset: normalizedOffset(options?.offset)
    }

    if (typeof options?.analysisType === 'string' && options.analysisType.length > 0) {
      conditions.push('analysis_type = @analysisType')
      parameters.analysisType = options.analysisType
    }

    const analysisTypesClause = createInClause(
      'analysis_type',
      normalizeStringList(options?.analysisTypes),
      'analysisTypeList',
      parameters
    )
    if (analysisTypesClause === '0') {
      return []
    }
    if (analysisTypesClause) {
      conditions.push(analysisTypesClause)
    }

    if (typeof options?.matchId === 'string' && options.matchId.length > 0) {
      conditions.push('match_id = @matchId')
      parameters.matchId = options.matchId
    }

    const matchIdsClause = createInClause(
      'match_id',
      normalizeStringList(options?.matchIds),
      'matchIdList',
      parameters
    )
    if (matchIdsClause === '0') {
      return []
    }
    if (matchIdsClause) {
      conditions.push(matchIdsClause)
    }

    // 同一筛选组合（SQL 文本相同）复用 prepared statement。
    const rows = prepareCached(`
      SELECT *
      FROM ai_analysis_results
      WHERE ${conditions.join(' AND ')}
      ORDER BY created_at DESC, id DESC
      LIMIT @limit OFFSET @offset
    `).all(parameters) as AiAnalysisResultRow[]

    return rows.map(mapAiAnalysisResultRow)
  }

  function getMemoryStats(accountPuuid: string): AiMemoryStats {
    const summary = memorySummary.get({ accountPuuid }) as AiMemorySummaryRow
    const typeCounts = memoryTypeCounts.all({ accountPuuid }) as AiMemoryTypeCountRow[]

    return {
      accountPuuid,
      totalCount: summary.total_count,
      linkedMatchCount: summary.linked_match_count,
      earliestCreatedAt: summary.earliest_created_at,
      latestCreatedAt: summary.latest_created_at,
      analysisTypeCounts: typeCounts.map((row) => ({
        analysisType: row.analysis_type,
        count: row.count
      }))
    }
  }

  /**
   * 读一页（键集游标）。进程内与宿主进程两种模式共用同一份 SQL 语义，
   * 所以导出走这条路径时结果顺序（created_at DESC, id DESC）与原来完全一致。
   */
  function listAnalysisResultsPage(
    accountPuuid: string,
    cursor: AiAnalysisCursor | null,
    batchSize?: number
  ): AiAnalysisPage {
    const limit = normalizeBatchSize(batchSize)
    const rows = (cursor
      ? listPageAfterCursor.all({
          accountPuuid,
          limit,
          cursorCreatedAt: cursor.createdAt,
          cursorId: cursor.id
        })
      : listFirstPage.all({ accountPuuid, limit })) as AiAnalysisResultRow[]

    if (rows.length === 0) {
      return { records: [], nextCursor: null }
    }

    const lastRow = rows[rows.length - 1]

    return {
      records: rows.map(mapAiAnalysisResultRow),
      // 只有"读满了整页"才可能还有下一页；否则下一页一定是空的。
      nextCursor: rows.length < limit
        ? null
        : {
            createdAt: lastRow.created_at,
            id: lastRow.id
          }
    }
  }

  function* iterateAnalysisResults(accountPuuid: string, batchSize = AI_MEMORY_EXPORT_BATCH_SIZE): Generator<AiAnalysisResult[]> {
    let cursor: AiAnalysisCursor | null = null

    while (true) {
      const page = listAnalysisResultsPage(accountPuuid, cursor, batchSize)

      if (page.records.length === 0) {
        return
      }

      yield page.records

      if (!page.nextCursor) {
        return
      }

      cursor = page.nextCursor
    }
  }

  function deleteAnalysisResults(
    accountPuuid: string,
    options: AiAnalysisDeleteOptions | undefined
  ): AiAnalysisDeleteResult {
    const conditions = ['account_puuid = @accountPuuid']
    const parameters: Record<string, string | number> = { accountPuuid }
    const analysisTypesClause = createInClause(
      'analysis_type',
      normalizeStringList(options?.analysisTypes),
      'analysisTypeList',
      parameters
    )
    if (analysisTypesClause === '0') {
      return { deletedCount: 0 }
    }
    if (analysisTypesClause) {
      conditions.push(analysisTypesClause)
    }

    const result = prepareCached(`DELETE FROM ai_analysis_results WHERE ${conditions.join(' AND ')}`).run(parameters)

    return { deletedCount: result.changes }
  }

  return {
    saveAnalysisResult(result) {
      return mapAiAnalysisResultRow(insert.get(toAiAnalysisParameters(result)) as AiAnalysisResultRow)
    },

    listAnalysisResultsByAccount(accountPuuid, options) {
      return listAnalysisResults(accountPuuid, options)
    },

    getAnalysisResultById(id) {
      const row = getById.get(id) as AiAnalysisResultRow | undefined

      return row ? mapAiAnalysisResultRow(row) : null
    },

    findAnalysisByInputHash(inputHash) {
      const row = findByInputHash.get(inputHash) as AiAnalysisResultRow | undefined

      return row ? mapAiAnalysisResultRow(row) : null
    },

    deleteAnalysisResultsByAccount(accountPuuid, options) {
      return deleteAnalysisResults(accountPuuid, options)
    },

    getMemoryStats(accountPuuid) {
      return getMemoryStats(accountPuuid)
    },

    exportMemory(accountPuuid) {
      const exportedAt = new Date().toISOString()
      const stats = getMemoryStats(accountPuuid)
      const records: AiAnalysisResult[] = []
      for (const batch of iterateAnalysisResults(accountPuuid)) {
        records.push(...batch)
      }

      return {
        accountPuuid,
        exportedAt,
        stats,
        records
      } satisfies AiMemoryExportPayload
    },

    iterateAnalysisResultsByAccount(accountPuuid, batchSize) {
      return iterateAnalysisResults(accountPuuid, batchSize)
    },

    listAnalysisResultsPage(accountPuuid, cursor, batchSize) {
      return listAnalysisResultsPage(accountPuuid, cursor, batchSize)
    }
  }
}

function normalizeBatchSize(value: number | undefined): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    return AI_MEMORY_EXPORT_BATCH_SIZE
  }

  return Math.max(1, Math.min(Math.trunc(value), 1000))
}

function normalizeStringList(values: string[] | undefined): string[] | null {
  if (!Array.isArray(values)) {
    return null
  }

  return [...new Set(values.map(value => value.trim()).filter(Boolean))]
}

function createInClause(
  columnName: string,
  values: string[] | null,
  parameterPrefix: string,
  parameters: Record<string, string | number>
): string {
  if (values === null) {
    return ''
  }
  if (values.length === 0) {
    return '0'
  }

  const chunkClauses: string[] = []
  for (let chunkStart = 0; chunkStart < values.length; chunkStart += 200) {
    const chunk = values.slice(chunkStart, chunkStart + 200)
    const placeholders = chunk.map((value, index) => {
      const key = `${parameterPrefix}${chunkStart + index}`
      parameters[key] = value
      return `@${key}`
    })
    chunkClauses.push(`${columnName} IN (${placeholders.join(', ')})`)
  }

  return chunkClauses.length === 1 ? chunkClauses[0] : `(${chunkClauses.join(' OR ')})`
}

function toAiAnalysisParameters(result: AiAnalysisResultInput) {
  const timestamp = nowIso()

  return {
    accountPuuid: result.accountPuuid,
    matchId: nullableString(result.matchId),
    analysisType: result.analysisType,
    subjectKey: nullableString(result.subjectKey),
    gameVersion: nullableString(result.gameVersion),
    modelName: nullableString(result.modelName),
    promptVersion: nullableString(result.promptVersion),
    inputHash: nullableString(result.inputHash),
    outputJson: jsonText(result.outputJson),
    createdAt: timestamp,
    updatedAt: timestamp
  }
}

function mapAiAnalysisResultRow(row: AiAnalysisResultRow): AiAnalysisResult {
  return {
    id: row.id,
    accountPuuid: row.account_puuid,
    matchId: row.match_id,
    analysisType: row.analysis_type,
    subjectKey: row.subject_key,
    gameVersion: row.game_version,
    modelName: row.model_name,
    promptVersion: row.prompt_version,
    inputHash: row.input_hash,
    outputJson: row.output_json,
    createdAt: row.created_at,
    updatedAt: row.updated_at
  }
}
