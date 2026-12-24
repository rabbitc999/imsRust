/**
 * 集中字符串目录：从服务端公开接口拉取扁平字典，失败时静默保持内置默认文案。
 * 仅在启用多语言且允许浏览器持久化时读写 localStorage 中的语言偏好。
 */
const LOCALE_KEY = 'ims.locale'
const DEFAULT_LOCALE = 'zh_cn'

// ---- 内置默认文案 ----
/** 内置兜底键；与 i18n/zh_cn.toml 中核心文案保持一致，避免接口不可用时出现原始键名。 */
const DEFAULTS: Record<string, string> = {
  'project.name': '信息管理系统',
  'project.login_page_title': '登录 · {name}',
  'project.page_title': '{title} · {name}',
  'project.login_title': '请使用账号登录{name}',
  'nav.login': '登录',
  'nav.dashboard': '工作台',
  'nav.data': '数据',
  'nav.profile': '个人设置',
  'nav.admin.permission_points': '权限点',
  'nav.admin.roles': '角色与权限',
  'nav.admin.site_settings': '图像设置',
  'nav.admin.log_settings': '运行日志',
  'nav.admin.infra_status': '运行支撑状态',
  'nav.admin.data_reset': '清空系统数据',
  'nav.admin.student_status': '学生状态批量设置',
  'nav.admin.ai_models': 'AI 模型管理',
  'nav.admin.assistant': '智能助手',
  'auth.username': '账号',
  'auth.password': '密码',
  'auth.username_placeholder': '请输入账号',
  'auth.password_placeholder': '请输入密码',
  'auth.login_button': '登录'
}

/** 当前生效的字符串字典；刷新时先删旧键再合并，以保留已导入对象的引用。 */
export const strings: Record<string, string> = { ...DEFAULTS }

// ---- 多语言配置 ----
/** 服务端多语言配置；未获取到配置时视为关闭，固定使用默认语言。 */
let enabled = false
let browserPersist = false
let defaultLocale = DEFAULT_LOCALE
let configLoaded = false

/** 当前生效语言；未成功拉取服务端字典时保持 zh_cn。 */
export let locale: string = DEFAULT_LOCALE

// ---- 配置与字典加载 ----
/** 去除接口前缀尾部斜杠；空串回退 /api，以兼容自定义后端前缀。 */
function basePath(apiPrefix: string): string {
  return apiPrefix.replace(/\/+$/, '') || '/api'
}

/** 仅在多语言启用且允许浏览器持久化时读取 localStorage；隐私模式异常返回空串。 */
function readStoredLocale(): string {
  if (!enabled || !browserPersist) return ''
  try {
    return localStorage.getItem(LOCALE_KEY) || ''
  } catch {
    return ''
  }
}

/** 依次尝试候选路径读取多语言配置，只成功加载一次；失败时保持默认配置不抛错。 */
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

/** 拼接字典接口路径；仅显式指定语言或允许浏览器持久化时附带 locale 参数。 */
function stringsUrl(base: string, targetLocale?: string): string {
  const url = new URL(`${base}/strings`, window.location.origin)
  if (targetLocale) url.searchParams.set('locale', targetLocale)
  return url.toString()
}

/** 拉取并合并服务端字典；空字典或请求失败时保留现有文案，不抛异常。 */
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

/** 切换语言并重新拉取字典；空语言码忽略，仅在多语言启用且允许持久化时写入 localStorage。 */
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

// ---- 文案读取 ----
/** 按 key 取文案，缺失时依次回退内置默认与键名；{name} 占位符大小写不敏感替换，未提供的保持原样。 */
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
