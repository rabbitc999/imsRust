/**
 * Hash 路由与登录守卫（如 /#/m/employee）。
 * 守卫只判断令牌与页面级入口，细粒度权限由服务端在 schema 与接口里判定。
 */
import { api } from './api/http'
import { auth, can, loadMe } from './store/auth'
import { brand, loadBrand } from './store/brand'
import { features, loadFeatures } from './store/features'
import { loadStrings, t } from './store/i18n'
import { ensureShell, resetShell, setNavItems, setShellTitle } from './ui/shell'
import type { NavItem } from './types/models'

/** 视图模块统一入口；default 返回值若为函数，则在离开该路由前调用以释放监听、定时器与对象 URL。 */
export interface ViewModule {
  default: (root: HTMLElement, params: Record<string, string>, query: URLSearchParams) => void | (() => void)
}

/** 路由定义：public 跳过登录与外框，minLevel/feature 仅做页面级入口守卫，细粒度权限在后端判定。 */
interface RouteDef {
  pattern: RegExp
  title: string
  load: () => Promise<ViewModule>
  public?: boolean
  minLevel?: number
  feature?: 'ai' | 'aiModels'
}

// ---- 路由表：数组顺序决定匹配优先级 ----
const routes: RouteDef[] = [
  { pattern: /^\/login$/, title: 'nav.login', public: true, load: () => import('./views/login') },
  { pattern: /^\/dashboard$/, title: 'nav.dashboard', load: () => import('./views/dashboard') },
  { pattern: /^\/m\/permission$/, title: 'nav.admin.permission_points', load: () => import('./views/permission-points') },
  { pattern: /^\/m\/([^/]+)$/, title: 'nav.data', load: () => import('./views/model') },
  { pattern: /^\/permissions$/, title: 'nav.admin.roles', load: () => import('./views/permissions') },
  { pattern: /^\/settings$/, title: 'nav.admin.site_settings', load: () => import('./views/settings') },
  { pattern: /^\/log-settings$/, title: 'nav.admin.log_settings', minLevel: 4, load: () => import('./views/log-settings') },
  { pattern: /^\/infra-status$/, title: 'nav.admin.infra_status', minLevel: 4, load: () => import('./views/infra-status') },
  { pattern: /^\/data-reset$/, title: 'nav.admin.data_reset', minLevel: 4, load: () => import('./views/data-reset') },
  { pattern: /^\/student-status$/, title: 'nav.admin.student_status', minLevel: 4, load: () => import('./views/student-status') },
  { pattern: /^\/survey-questions$/, title: 'nav.admin.survey_questions', minLevel: 4, load: () => import('./views/survey-questions') },
  { pattern: /^\/survey-stats$/, title: 'nav.admin.survey_stats', minLevel: 4, load: () => import('./views/survey-stats') },
  { pattern: /^\/exam-papers$/, title: 'nav.admin.exam_papers', minLevel: 4, load: () => import('./views/exam-papers') },
  { pattern: /^\/exam-stats$/, title: 'nav.admin.exam_stats', minLevel: 4, load: () => import('./views/exam-stats') },
  { pattern: /^\/dissertation-config$/, title: 'nav.admin.dissertation_config', minLevel: 4, load: () => import('./views/dissertation-config') },
  { pattern: /^\/teacher-assign$/, title: 'nav.admin.teacher_assign', minLevel: 4, load: () => import('./views/teacher-assign') },
  { pattern: /^\/ai-models$/, title: 'nav.admin.ai_models', feature: 'aiModels', load: () => import('./views/ai-models') },
  { pattern: /^\/ai$/, title: 'nav.admin.assistant', feature: 'ai', load: () => import('./views/ai') },
  { pattern: /^\/profile$/, title: 'nav.profile', load: () => import('./views/profile') }
]

// ---- 渲染状态 ----
let cleanup: (() => void) | undefined
let rendering = false

/** 从 hash 中剥离查询串得到路径；空 hash 或非 / 开头的地址一律回退到 /dashboard。 */
function currentPath(): string {
  const raw = window.location.hash.replace(/^#/, '')
  const path = raw.startsWith('/') ? raw : '/dashboard'
  const index = path.indexOf('?')
  return index >= 0 ? path.slice(0, index) : path
}

/** 跳转到指定页面并补齐前导 /；目标 hash 与当前相同时直接重渲染，避免守卫状态过期。 */
export function navigate(path: string): void {
  const target = path.startsWith('/') ? path : '/' + path
  if (window.location.hash === '#' + target) {
    void render()
  } else {
    window.location.hash = '#' + target
  }
}

/** 拉取 /nav 获取按权限过滤的菜单；失败时置空，防止切换账号后残留旧入口。 */
async function loadNav(): Promise<void> {
  try {
    setNavItems(await api<NavItem[]>('/nav'))
  } catch {
    setNavItems([])
  }
}

/**
 * 按路由表解析当前 hash，依次完成用户态、文案与品牌加载，再执行登录/等级/功能守卫。
 * 守卫未通过时重定向到登录页或工作台；通过则先执行上一视图的清理函数，再挂载新视图。
 * rendering 标记防止 hashchange 与主动跳转并发导致重复渲染。
 */
export async function render(): Promise<void> {
  if (rendering) return
  rendering = true
  try {
    // ---- 初始化用户态与站点资源 ----
    if (!auth.ready) await loadMe()
    await loadStrings()
    await loadBrand()
    let path = currentPath()
    let route = routes.find((item) => item.pattern.test(path))

    if (!route) {
      navigate('/dashboard')
      return
    }
    // ---- 公共登录页：隐藏外框，已登录用户直接回工作台 ----
    if (route.public) {
      if (auth.token) {
        navigate('/dashboard')
        return
      }
      cleanup?.()
      cleanup = undefined
      resetShell()
      document.title = t('project.login_page_title', { name: brand.siteName || t('project.name') })
      const root = document.getElementById('app') as HTMLElement
      root.innerHTML = '<div id="view-root"></div>'
      const view = await route.load()
      const dispose = view.default(document.getElementById('view-root') as HTMLElement, {}, new URLSearchParams())
      cleanup = typeof dispose === 'function' ? dispose : undefined
      return
    }

    // ---- 登录、等级与功能开关守卫 ----
    if (!auth.token) {
      const redirect = encodeURIComponent(path)
      navigate(`/login?redirect=${redirect}`)
      return
    }
    if (route.minLevel && (auth.user?.level ?? 0) < route.minLevel) {
      navigate('/dashboard')
      return
    }
    if (route.feature === 'ai' || route.feature === 'aiModels') {
      await loadFeatures()
      if (!features.aiAvailable || (route.feature === 'ai' && (!features.ai || !can('ai:use')))
        || (route.feature === 'aiModels' && !auth.user?.isAdmin)) {
        navigate('/dashboard')
        return
      }
    }
    // ---- 挂载外框并渲染目标视图 ----
    await loadNav()

    cleanup?.()
    cleanup = undefined
    const page = ensureShell(path)
    const title = t(route.title)
    setShellTitle(title)
    document.title = t('project.page_title', { title, name: brand.siteName || t('project.name') })
    const match = route.pattern.exec(path) || []
    const query = new URLSearchParams(window.location.hash.includes('?')
      ? window.location.hash.split('?').slice(1).join('?') : '')
    const params: Record<string, string> = {}
    if (route.pattern.source.includes('([^/]+)') && match[1] !== undefined) {
      params.key = decodeURIComponent(match[1])
    } else {
      const names = ['id', 'key']
      names.forEach((name, index) => {
        if (match[index + 1] !== undefined) params[name] = decodeURIComponent(match[index + 1])
      })
    }
    const view = await route.load()
    const dispose = view.default(page, params, query)
    cleanup = typeof dispose === 'function' ? dispose : undefined
  } finally {
    rendering = false
  }
}

/** 监听 hashchange 并立即渲染当前地址；后续所有页面切换都由 hash 驱动。 */
export function startRouter(): void {
  window.addEventListener('hashchange', () => { void render() })
  void render()
}
