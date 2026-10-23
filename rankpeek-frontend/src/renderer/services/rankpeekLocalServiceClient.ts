import { backendBaseUrl } from '../api/backendUrl.ts'

/** 没配 VITE_RANKPEEK_LOCAL_SERVICE_BASE_URL 时的默认值：主进程挑中的后端端口。 */
export const DEFAULT_RANKPEEK_LOCAL_SERVICE_BASE_URL = backendBaseUrl()

export const RANKPEEK_LOCAL_SERVICE_BASE_URL = normalizeRankPeekLocalServiceBaseUrl(
  import.meta.env?.VITE_RANKPEEK_LOCAL_SERVICE_BASE_URL
)

export function normalizeRankPeekLocalServiceBaseUrl(value: string | undefined): string {
  const trimmed = value?.trim()
  if (!trimmed) {
    return DEFAULT_RANKPEEK_LOCAL_SERVICE_BASE_URL
  }
  return trimmed.replace(/\/+$/, '')
}

export interface LocalApiResponse<T> {
  success?: boolean
  code?: number
  message?: string
  data?: T
  error?: {
    code?: string
    message?: string
  } | null
}

export async function parseLocalJson<T>(response: Response): Promise<LocalApiResponse<T>> {
  try {
    return await response.json() as LocalApiResponse<T>
  } catch {
    return {}
  }
}
