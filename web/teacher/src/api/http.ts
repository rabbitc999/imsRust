/** 教师端接口客户端：独立登录态、错误提取与列表形状兼容。 */
const TOKEN_KEY = 'teacher_token'
const LOGIN_PATH = '/teacher/auth/login'

/** 单次请求的可选参数；method 省略时为 GET，body 非 undefined 时按 JSON 发送。 */
export interface ApiOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'DELETE'
  body?: unknown
  accept?: string
}

/** 携带 HTTP 状态码的接口异常，供上层区分 401 会话失效与其他错误。 */
export class ApiError extends Error {
  status: number

  /** 用服务端提示文案与状态码构造异常；网络不可达时状态码为 0。 */
  constructor(message: string, status: number) {
    super(message)
    this.name = 'ApiError'
    this.status = status
  }
}

// ---- 本地凭证与会话失效处理 ----
/** 读取教师端保存在 localStorage 的 Bearer 令牌；未登录时返回 null。 */
export function getToken(): string | null {
  return localStorage.getItem(TOKEN_KEY)
}

/** 写入登录令牌；传入 null 或空串时清除，避免在浏览器留下失效凭证。 */
export function setToken(token: string | null): void {
  if (token) localStorage.setItem(TOKEN_KEY, token)
  else localStorage.removeItem(TOKEN_KEY)
}

/** 从响应体取非空 message 文案，缺失或类型不符时回退到 fallback。 */
function errorMessage(payload: unknown, fallback: string): string {
  const record = asRecord(payload)
  const message = record.message
  if (typeof message === 'string' && message.trim()) return message
  return fallback
}

/** 收到 401 时清除本地凭证并跳转登录页；登录接口自身的 401 不跳转，以免循环。 */
function handleUnauthorized(path: string): void {
  setToken(null)
  if (path === LOGIN_PATH) return
  if (window.location.hash !== '#/login') window.location.hash = '#/login'
}

// ---- 底层请求 ----
/** 统一拼接 /api 前缀并附加 Bearer 令牌；204 返回空载荷，非 JSON 响应作为 message 文本，网络异常转为 status 0 的 ApiError。 */
async function request(path: string, options: ApiOptions): Promise<{ response: Response; payload: unknown }> {
  const { method = 'GET', body, accept } = options
  const headers: Record<string, string> = { Accept: accept || 'application/json' }
  if (body !== undefined) headers['Content-Type'] = 'application/json'
  const token = getToken()
  if (token) headers.Authorization = `Bearer ${token}`

  let response: Response
  try {
    response = await fetch(new URL('/api' + path, window.location.origin), {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body)
    })
  } catch {
    throw new ApiError('暂时无法连接服务，请稍后重试', 0)
  }

  if (response.ok && response.status === 204) return { response, payload: null }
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
    if (response.status === 401) handleUnauthorized(path)
    throw new ApiError(errorMessage(payload, `请求失败（${response.status}）`), response.status)
  }
  return { response, payload }
}

/** 调用接口并返回解析后的响应体；具体类型由调用方通过泛型断言，不做运行时校验。 */
export async function api<T = unknown>(path: string, options: ApiOptions = {}): Promise<T> {
  const { payload } = await request(path, options)
  return payload as T
}

/** 获取接口返回的二进制内容（如二维码图片），与 api 共用鉴权与 401 处理。 */
export async function apiBlob(path: string, options: ApiOptions = {}): Promise<Blob> {
  const { response } = await request(path, options)
  return response.blob()
}

// ---- 响应形状兼容工具：后端不同接口可能采用驼峰、下划线或包装对象 ----
/** 把未知值安全转为普通键值记录；数组、null 与基本类型一律返回空对象。 */
export function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : {}
}

/** 从数组或 items/list/records/rows/data 等包装字段中提取列表，找不到时返回空数组。 */
export function toList<T = Record<string, unknown>>(payload: unknown): T[] {
  if (Array.isArray(payload)) return payload as T[]
  const record = asRecord(payload)
  for (const key of ['items', 'list', 'records', 'rows', 'data']) {
    const candidate = record[key]
    if (Array.isArray(candidate)) return candidate as T[]
  }
  return []
}

/** 下载受保护文件：附 Bearer 令牌读取响应，并按服务端给出的文件名保存到本地。 */
export async function downloadFile(path: string, fallbackName: string): Promise<void> {
  const headers: Record<string, string> = {}
  const token = getToken()
  if (token) headers.Authorization = `Bearer ${token}`
  // ---- 请求文件与错误处理 ----
  const response = await fetch('/api' + path, { headers })
  if (response.status === 401) {
    handleUnauthorized(path)
    throw new ApiError('登录状态已失效，请重新登录', 401)
  }
  if (!response.ok) {
    const payload = await response.json().catch(() => null)
    throw new ApiError(errorMessage(payload, '下载失败，请稍后重试'), response.status)
  }
  // ---- 解析下载文件名并触发保存 ----
  const disposition = response.headers.get('Content-Disposition') || ''
  const matched = /filename\*=UTF-8''([^;]+)/i.exec(disposition)
  let name = fallbackName
  if (matched) {
    try { name = decodeURIComponent(matched[1]) } catch { name = fallbackName }
  }
  const url = URL.createObjectURL(await response.blob())
  const link = document.createElement('a')
  link.href = url
  link.download = name
  document.body.appendChild(link)
  link.click()
  link.remove()
  URL.revokeObjectURL(url)
}

/** 上传分类文件：以 multipart 提交 file 字段与分类参数，附 Bearer 令牌并处理 401。 */
export async function uploadFile(path: string, file: File, category: string): Promise<unknown> {
  const form = new FormData()
  form.append('file', file)
  const query = category ? '?category=' + encodeURIComponent(category) : ''
  const headers: Record<string, string> = {}
  const token = getToken()
  if (token) headers.Authorization = `Bearer ${token}`
  let response: Response
  try {
    response = await fetch('/api' + path + query, { method: 'POST', headers, body: form })
  } catch {
    throw new ApiError('暂时无法连接服务，请稍后重试', 0)
  }
  if (response.status === 401) {
    handleUnauthorized(path)
    throw new ApiError('登录状态已失效，请重新登录', 401)
  }
  const payload = await response.json().catch(() => null)
  if (!response.ok) throw new ApiError(errorMessage(payload, '上传失败，请稍后重试'), response.status)
  return payload
}

/** 按候选键名顺序取第一个非空值，跳过 undefined、null 与空串以兼容后端字段别名。 */
export function pick(record: Record<string, unknown>, ...keys: string[]): unknown {
  for (const key of keys) {
    const value = record[key]
    if (value !== undefined && value !== null && value !== '') return value
  }
  return undefined
}

/** 转为展示文本；对象优先取 name/label/title，否则序列化为 JSON，空值使用兜底文案。 */
export function str(value: unknown, fallback = ''): string {
  if (value === undefined || value === null || value === '') return fallback
  if (typeof value === 'object') {
    const record = asRecord(value)
    const name = record.name ?? record.label ?? record.title
    if (name !== undefined) return String(name)
    return JSON.stringify(value)
  }
  return String(value)
}

/** 转为有限数值，无法解析或为 Infinity 时返回兜底值。 */
export function num(value: unknown, fallback = 0): number {
  if (typeof value === 'number' && Number.isFinite(value)) return value
  const parsed = Number(value)
  return Number.isFinite(parsed) ? parsed : fallback
}
