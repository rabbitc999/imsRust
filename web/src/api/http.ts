/**
 * 统一 HTTP 客户端：令牌管理、错误包装、文件上传与逐行对话事件流。
 * 网络层失败统一包装为 status=0 的 ApiError；401 响应会清除本地令牌以触发重新登录。
 */
import type { ApiErrorFields, ApiErrorPayload, ApiOptions, QueryParams, UploadResult } from '../types/api'
import type { ChatEvent, StreamChatRequest } from '../types/ai'

// ---- 令牌与错误类型 ----
const TOKEN_KEY = 'ims_token'

/** 读取 localStorage 中的 Bearer 令牌；不存在或无存储权限时返回 null。 */
export function getToken(): string | null {
  return localStorage.getItem(TOKEN_KEY)
}

/** 写入令牌或传入 null 清除本地令牌；401 与退出登录均通过它避免过期凭据继续附带。 */
export function setToken(token: string | null): void {
  if (token) {
    localStorage.setItem(TOKEN_KEY, token)
  } else {
    localStorage.removeItem(TOKEN_KEY)
  }
}

/** 统一异常对象：status=0 表示网络层失败；source/detail 由流式错误事件补充诊断。 */
export class ApiError extends Error implements ApiErrorFields {
  status: number
  source?: string
  detail?: string

  /** 固定 name 便于调用方识别，并保存 HTTP 状态供错误文案分流。 */
  constructor(message: string, status: number) {
    super(message)
    this.name = 'ApiError'
    this.status = status
  }
}

/** 从未知响应体中提取非空 message；响应不是对象或字段缺失时回退兜底文案，避免显示空错误。 */
function errorMessage(payload: unknown, fallback: string): string {
  if (payload && typeof payload === 'object' && 'message' in payload) {
    const message = (payload as ApiErrorPayload).message
    if (typeof message === 'string' && message) return message
  }
  return fallback
}

// ---- 通用 JSON 请求 ----
/**
 * 调用后端接口：路径以 / 开头并自动加 /api 前缀，params 中的空值被忽略。
 * 自动附带 Bearer 令牌；401 时清除本地令牌，网络异常抛 ApiError(status=0)。
 * responseType='blob' 仅在响应成功时直接返回二进制，用于文件下载。
 */
export async function api<T = unknown>(path: string, options: ApiOptions & { responseType: 'blob' }): Promise<Blob>
export async function api<T = unknown>(path: string, options?: ApiOptions): Promise<T>
export async function api<T = unknown>(path: string, options: ApiOptions = {}): Promise<T | Blob> {
  const { method = 'GET', body, params, responseType } = options
  const url = new URL('/api' + path, window.location.origin)
  if (params) {
    for (const [key, value] of Object.entries(params)) {
      if (value === undefined || value === null || value === '') continue
      url.searchParams.set(key, String(value))
    }
  }

  const headers: Record<string, string> = { Accept: 'application/json' }
  if (body !== undefined) headers['Content-Type'] = 'application/json'
  const token = getToken()
  if (token) headers.Authorization = `Bearer ${token}`

  let response: Response
  try {
    response = await fetch(url, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body)
    })
  } catch {
    throw new ApiError('无法连接服务端，请确认后端已启动', 0)
  }

  if (response.ok && responseType === 'blob') return response.blob()
  const text = await response.text()
  let payload: unknown = null
  if (text) {
    try {
      payload = JSON.parse(text) as unknown
    } catch {
      payload = { message: text }
    }
  }

  if (!response.ok) {
    if (response.status === 401) {
      setToken(null)
    }
    throw new ApiError(errorMessage(payload, `请求失败（${response.status}）`), response.status)
  }
  return payload as T
}

// ---- 文件上传与查询串 ----
/** 上传单个文件到 /api + path；Content-Type 由浏览器生成 multipart 边界。
 * 附带 Bearer 令牌，网络失败或响应非 2xx 时抛 ApiError 并附带原始异常 detail。
 * 与 api() 不同，上传失败不主动清除令牌。 */
export async function upload(path: string, file: File): Promise<UploadResult> {
  const form = new FormData()
  form.append('file', file)
  const headers: Record<string, string> = { Accept: 'application/json' }
  const token = getToken()
  if (token) headers.Authorization = `Bearer ${token}`

  let response: Response
  try {
    response = await fetch(new URL('/api' + path, window.location.origin), {
      method: 'POST',
      headers,
      body: form
    })
  } catch (cause) {
    throw Object.assign(new ApiError('无法连接服务端，请确认后端已启动', 0), { detail: String(cause) })
  }
  const payload = await response.json().catch(() => null) as UploadResult | null
  if (!response.ok) {
    throw new ApiError(errorMessage(payload, `上传失败（${response.status}）`), response.status)
  }
  return payload as UploadResult
}

/** 将查询参数拼成带 ? 的查询串，忽略 undefined/null/空串；无有效参数时返回空串。 */
export function query(params: QueryParams): string {
  const search = new URLSearchParams()
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null || value === '') continue
    search.set(key, String(value))
  }
  const text = search.toString()
  return text ? `?${text}` : ''
}

// ---- 流式对话 ----
/** 消费 /api/ai/chat/stream 的逐行 JSON 事件，TextDecoder 保证跨块中文不乱码。
 * 401 时清令牌；error 事件或缺少 done 事件会抛错并附带 source/detail。
 * 异常不会回滚已显示的回复与已执行的操作，finally 中始终释放 reader。 */
export async function streamChat(
  body: StreamChatRequest,
  onEvent: (event: ChatEvent) => void
): Promise<void> {
  // ---- 建立流式连接与响应校验 ----
  const headers: Record<string, string> = { Accept: 'application/x-ndjson', 'Content-Type': 'application/json' }
  const token = getToken()
  if (token) headers.Authorization = `Bearer ${token}`
  let response: Response
  try {
    response = await fetch('/api/ai/chat/stream', {
      method: 'POST', headers, body: JSON.stringify(body)
    })
  } catch (cause) {
    throw Object.assign(new ApiError('无法连接服务端', 0), { detail: String(cause) })
  }
  if (!response.ok) {
    if (response.status === 401) setToken(null)
    const error = await response.json().catch(() => null) as ApiErrorPayload | null
    throw new ApiError(errorMessage(error, `请求失败（${response.status}）`), response.status)
  }
  if (!response.body) throw new Error('对话连接中断，已显示的回复和已执行的操作仍然有效')
  // ---- 逐块解码与事件消费 ----
  const reader = response.body.getReader()
  const decoder = new TextDecoder()
  let pending = ''
  let finished = false
  /** 解析单行事件并回调 onEvent；error 事件直接抛出 ApiError，done 标记正常结束。 */
  const consume = (line: string): void => {
    if (!line.trim()) return
    const event = JSON.parse(line) as ChatEvent
    if (event.type === 'error') {
      throw Object.assign(new ApiError(event.message || '模型调用失败', event.status as number), {
        source: event.source,
        detail: event.detail
      })
    }
    if (event.type === 'done') finished = true
    onEvent(event)
  }
  try {
    while (true) {
      const { value, done } = await reader.read()
      pending += done ? decoder.decode() : decoder.decode(value, { stream: true })
      let end: number
      while ((end = pending.indexOf('\n')) >= 0) {
        consume(pending.slice(0, end))
        pending = pending.slice(end + 1)
      }
      if (done) break
    }
    consume(pending)
    if (!finished) throw new Error('对话连接中断，已显示的回复和已执行的操作仍然有效')
  } finally {
    await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
}
