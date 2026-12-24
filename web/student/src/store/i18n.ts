/** 学生端集中字符串目录：从 /api/student/strings 拉取扁平字典，失败时静默保持内置默认文案。 */
const LOCALE_KEY = 'ims.locale'
const DEFAULT_LOCALE = 'zh_cn'

// ---- 内置兜底文案与多语言状态 ----
/** 内置兜底键；与 i18n/zh_cn.toml 中核心文案保持一致。 */
const DEFAULTS: Record<string, string> = {
  'project.name': '信息管理系统',
  'project.login_page_title': '登录 · {name}',
  'project.page_title': '{title} · {name}',
  'project.login_title': '请使用账号登录{name}',
  'nav.login': '登录',
  'nav.dashboard': '工作台',
  'nav.student.progress': '过程材料',
  'nav.student.score': '成绩与等级',
  'nav.student.pay': '服务购买',
  'nav.student.survey': '评价指导老师',
  'nav.admin.assistant': '智能助手',
  'portal.brand_name': '毕业论文全过程管理',
  'portal.student_name': '学生端',
  'auth.login_button': '登录'
}

/** 当前生效的字符串字典；就地更新以保留已导入对象的引用。 */
export const strings: Record<string, string> = { ...DEFAULTS }

/** 服务端多语言配置；未获取到配置时视为关闭，固定使用默认语言。 */
let enabled = false
let browserPersist = false
let defaultLocale = DEFAULT_LOCALE
let configLoaded = false

/** 当前语言（默认 zh_cn）。 */
export let locale: string = DEFAULT_LOCALE

// ---- 配置与字典请求 ----
/** 归一接口前缀；空串时默认 '/api'。 */
function basePath(apiPrefix: string): string {
  return apiPrefix.replace(/\/+$/, '') || '/api'
}

/** 仅当多语言启用且允许浏览器持久化时读取本地语言偏好。 */
function readStoredLocale(): string {
  if (!enabled || !browserPersist) return ''
  try {
    return localStorage.getItem(LOCALE_KEY) || ''
  } catch {
    return ''
  }
}

/** 尝试读取多语言配置接口；失败时静默保持默认配置。 */
async function loadConfig(base: string): Promise<void> {
  if (configLoaded) return
  const candidates = base === '/api' ? ['/api/i18n/locales'] : [`${base}/i18n/locales`, '/api/i18n/locales']
  for (const path of candidates) {
    try {
      const response = await fetch(path, { headers: { Accept: 'application/json' } })
      if (!response.ok) continue
      const payload: unknown = await response.json()
      if (!payload || typeof payload !== 'object' || Array.isArray(payload)) continue
      const data = payload as Record<string, unknown>
      enabled = data.enabled === true
      browserPersist = data.browserPersist === true
      if (typeof data.defaultLocale === 'string' && data.defaultLocale.trim()) {
        defaultLocale = data.defaultLocale.trim()
      }
      configLoaded = true
      return
    } catch {
      // 配置接口不可用时继续尝试下一个候选或保持默认配置
    }
  }
}

/** 拼接字符串目录接口路径；仅显式指定语言时附带 locale 查询参数。 */
function stringsUrl(base: string, targetLocale?: string): string {
  const url = new URL(`${base}/strings`, window.location.origin)
  if (targetLocale) url.searchParams.set('locale', targetLocale)
  return url.toString()
}

/** 拉取字符串字典并合并；失败时静默保持内置默认，不抛异常。 */
export async function loadStrings(targetLocale?: string, apiPrefix = ''): Promise<void> {
  const base = basePath(apiPrefix)
  await loadConfig(base)
  const explicit = typeof targetLocale === 'string' && targetLocale.trim() !== ''
  const wanted = explicit ? (targetLocale as string).trim() : (readStoredLocale() || defaultLocale || DEFAULT_LOCALE)
  const queryLocale = explicit || (enabled && browserPersist) ? wanted : undefined
  try {
    const response = await fetch(stringsUrl(base, queryLocale), {
      headers: { Accept: 'application/json' }
    })
    if (!response.ok) return
    const payload: unknown = await response.json()
    if (!payload || typeof payload !== 'object' || Array.isArray(payload)) return
    const fetched: Record<string, string> = {}
    for (const [key, value] of Object.entries(payload as Record<string, unknown>)) {
      if (typeof value === 'string') fetched[key] = value
    }
    if (Object.keys(fetched).length === 0) return
    for (const key of Object.keys(strings)) delete strings[key]
    Object.assign(strings, DEFAULTS, fetched)
    locale = wanted
  } catch {
    // 服务端不可用时静默保持内置默认文案
  }
}

// ---- 对外接口 ----
/** 切换语言并重新拉取；仅在 enabled && browserPersist 时持久化到 localStorage。 */
export async function setLocale(nextLocale: string, apiPrefix = ''): Promise<void> {
  const clean = nextLocale.trim()
  if (!clean) return
  const base = basePath(apiPrefix)
  await loadConfig(base)
  if (enabled && browserPersist) {
    try {
      localStorage.setItem(LOCALE_KEY, clean)
    } catch {
      // 隐私模式下忽略本地存储失败
    }
  }
  await loadStrings(clean, apiPrefix)
}

/** 按 key 取文案，缺失时回退内置默认或键名；支持 {name} 占位符大小写不敏感替换。 */
export function t(key: string, vars?: Record<string, string>): string {
  const template = strings[key] ?? DEFAULTS[key] ?? key
  if (!vars) return template
  return template.replace(/\{([^{}]+)\}/g, (match, token: string) => {
    const name = token.trim()
    if (Object.prototype.hasOwnProperty.call(vars, name)) return vars[name]
    const lower = name.toLowerCase()
    const found = Object.keys(vars).find((candidate) => candidate.toLowerCase() === lower)
    return found ? vars[found] : match
  })
}
