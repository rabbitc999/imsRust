/** 接口封装：统一携带本地令牌、处理 401 与错误提示，供示例页面复用现有后端接口。 */

const TOKEN_KEY = 'ims_token'
const USER_KEY = 'ims_user'

// ---- 接口数据类型 ----
/** 登录成功后返回的用户信息，字段随后端接口可能略有差异。 */
export interface AuthUser {
  username?: string
  displayName?: string
  name?: string
  role?: string
}

/** /auth/login 的响应结构，token 为后续请求的 Bearer 凭证。 */
export interface LoginResult {
  token: string
  user?: AuthUser
}

/** 导航菜单项，key 用于页面匹配，group 用于分组展示。 */
export interface NavItem {
  key: string
  name: string
  icon?: string
  group?: string
}

/** 工作台统计卡片数据。 */
export interface StatCard {
  key: string
  name: string
  icon?: string
  count: number
}

/** /stats 的响应结构，cards 为卡片列表，其余字段由示例页面按需读取。 */
export interface StatsResult {
  cards: StatCard[]
  [key: string]: unknown
}

/** 毕业论文进度与成绩概况，需管理端权限。 */
export interface DissertationStatsResult {
  total?: number
  overdue?: number
  byStage?: unknown[]
  score?: { count?: number; average?: string | number; [key: string]: unknown }
  [key: string]: unknown
}

/** 论文列表单行记录，字段与后端管理端分页接口保持一致。 */
export interface PaperRow {
  id: string
  title: string
  studentName: string
  studentNo: string
  cohort: string
  departmentName: string
  currentStageName: string
  teacherName: string
  comprehensiveScore: string
  grade: string
}

/** 管理端论文分页响应，包含总条数与总页数。 */
export interface PapersPage {
  rows: Record<string, unknown>[]
  total: number
  page: number
  size: number
  pages: number
}

/** 带 HTTP 状态的接口错误，便于页面区分展示。 */
export class ApiError extends Error {
  status: number

  /** 用服务端提示文案与状态码构造异常；无法连接后端时状态码为 0。 */
  constructor(message: string, status: number) {
    super(message)
    this.name = 'ApiError'
    this.status = status
  }
}

// ---- 本地登录态与通知 ----
/** 读取本地保存的 Bearer 令牌；未登录时返回 null。 */
export function getToken(): string | null {
  return localStorage.getItem(TOKEN_KEY)
}

/** 通知路由层刷新登录态。 */
function notifyAuth(): void {
  window.dispatchEvent(new Event('ims:auth'))
}

/** 写入令牌与可选用户信息，并派发 ims:auth 事件通知路由刷新登录态。 */
export function saveAuth(token: string, user?: AuthUser): void {
  localStorage.setItem(TOKEN_KEY, token)
  if (user) localStorage.setItem(USER_KEY, JSON.stringify(user))
  else localStorage.removeItem(USER_KEY)
  notifyAuth()
}

/** 清除令牌与用户信息并派发 ims:auth 事件，用于退出或 401 会话失效。 */
export function clearAuth(): void {
  localStorage.removeItem(TOKEN_KEY)
  localStorage.removeItem(USER_KEY)
  notifyAuth()
}

/** 读取本地缓存的用户信息；JSON 损坏或不存在时返回 null。 */
export function getCurrentUser(): AuthUser | null {
  const raw = localStorage.getItem(USER_KEY)
  if (!raw) return null
  try {
    return JSON.parse(raw) as AuthUser
  } catch {
    return null
  }
}

/** 从响应体中提取 message 字段，缺省时回退到兜底文案。 */
function errorMessage(payload: unknown, fallback: string): string {
  if (payload && typeof payload === 'object' && 'message' in payload) {
    const message = (payload as { message?: unknown }).message
    if (typeof message === 'string' && message) return message
  }
  return fallback
}

// ---- 底层请求 ----
/** 统一拼接 /api 前缀并携带 Bearer 令牌；401 时自动清除登录态，非 JSON 响应作为 message 文本，网络异常转为 status 0 的 ApiError。 */
async function request<T>(path: string, options: { method?: string; body?: unknown } = {}): Promise<T> {
  const { method = 'GET', body } = options
  const headers: Record<string, string> = { Accept: 'application/json' }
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
    throw new ApiError('无法连接服务端，请确认后端已启动', 0)
  }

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
    if (response.status === 401) clearAuth()
    throw new ApiError(errorMessage(payload, `请求失败（${response.status}）`), response.status)
  }
  return payload as T
}

// ---- 业务接口 ----
/** 提交账号密码登录；仅保存返回的令牌，不在此处跳转页面。 */
export function login(username: string, password: string): Promise<LoginResult> {
  return request<LoginResult>('/auth/login', {
    method: 'POST',
    body: { username, password }
  })
}

/** 获取当前账号可见的导航菜单，依赖已保存的 Bearer 令牌。 */
export function getNav(): Promise<NavItem[]> {
  return request<NavItem[]>('/nav')
}

/** 获取工作台概览统计卡片数据。 */
export function getStats(): Promise<StatsResult> {
  return request<StatsResult>('/stats')
}

/** 获取毕业论文进度与成绩概况（需要管理端权限）。 */
export function getDissertationStats(): Promise<DissertationStatsResult> {
  return request<DissertationStatsResult>('/admin/dissertation/stats')
}

/** 分页获取毕业论文清单（需要管理端权限）。 */
export function getPapers(page = 1, size = 10): Promise<PapersPage> {
  return request<PapersPage>(`/admin/dissertation/papers?page=${page}&size=${size}`)
}

// ---- 响应字段兼容工具 ----
/** 把未知错误转成可直接展示的中文文案。 */
export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : '操作失败，请稍后再试'
}

/** 将未知响应安全转为记录对象。 */
export function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : {}
}

/** 按候选字段名读取文本，缺失时返回空串或默认值。 */
/** 按候选键名顺序取第一个非空文本，全缺失时返回 fallback。 */
export function textOf(row: Record<string, unknown>, fallback = '—', ...keys: string[]): string {
  for (const key of keys) {
    const value = row[key]
    if (value !== null && value !== undefined && value !== '') return String(value)
  }
  return fallback
}

/** 按候选字段名读取数值，缺失时返回 0。 */
/** 按候选键名顺序取第一个有限数值，忽略空串与非法数字，全缺失时返回 0。 */
export function numberOf(row: Record<string, unknown>, ...keys: string[]): number {
  for (const key of keys) {
    const value = row[key]
    if (typeof value === 'number' && Number.isFinite(value)) return value
    if (typeof value === 'string' && value.trim() !== '') {
      const parsed = Number(value)
      if (Number.isFinite(parsed)) return parsed
    }
  }
  return 0
}
