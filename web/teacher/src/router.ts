/** 教师端 Hash 路由与登录守卫。 */
import { getToken } from './api/http'
import { clearMe, loadMe } from './store/auth'
import { loadStrings, t } from './store/i18n'
import { ensureShell, resetShell, setShellTitle, signedIn } from './ui/shell'

/** 视图模块约定：default 接收挂载节点与路由参数，可返回清理函数供切页时调用。 */
export interface ViewModule {
  default: (root: HTMLElement, params: Record<string, string>) => void | (() => void)
}

/** 单条路由定义；public 为 true 时跳过登录守卫，不匹配任何路由时回落工作台。 */
interface RouteDef {
  pattern: RegExp
  title: string
  load: () => Promise<ViewModule>
  public?: boolean
}

const routes: RouteDef[] = [
  { pattern: /^\/login$/, title: 'nav.login', public: true, load: () => import('./views/login') },
  { pattern: /^\/dashboard$/, title: 'nav.dashboard', load: () => import('./views/dashboard') },
  { pattern: /^\/papers$/, title: 'nav.teacher.papers', load: () => import('./views/papers') },
  { pattern: /^\/review$/, title: 'nav.teacher.review', load: () => import('./views/review') },
  { pattern: /^\/score$/, title: 'nav.teacher.score', load: () => import('./views/score') },
  { pattern: /^\/scores$/, title: 'nav.teacher.scores', load: () => import('./views/scores') },
  { pattern: /^\/survey$/, title: 'nav.teacher.survey', load: () => import('./views/survey') },
  { pattern: /^\/exam$/, title: 'nav.teacher.exam', load: () => import('./views/exam') },
  { pattern: /^\/exam-marks$/, title: 'nav.teacher.exam_marks', load: () => import('./views/exam-marks') },
  { pattern: /^\/files$/, title: 'nav.teacher.files', load: () => import('./views/files') },
  { pattern: /^\/ai$/, title: 'nav.admin.assistant', load: () => import('./views/ai') }
]

let cleanup: (() => void) | undefined
let rendering = false

// ---- 路由解析与状态 ----
/** 剥离 hash 与查询串得到纯路径；空路径或非法前缀一律按 /dashboard 处理。 */
function currentPath(): string {
  const raw = window.location.hash.replace(/^#/, '')
  const path = raw.startsWith('/') ? raw : '/dashboard'
  const index = path.indexOf('?')
  return index >= 0 ? path.slice(0, index) : path
}

/** 跳转到指定路径；若目标与当前 hash 相同则强制重绘，用于同一路由刷新数据。 */
export function navigate(path: string): void {
  const target = path.startsWith('/') ? path : '/' + path
  if (window.location.hash === '#' + target) void render()
  else window.location.hash = '#' + target
}

// ---- 渲染与登录守卫 ----
/** 渲染当前 Hash 路由：先拉取文案，再区分公开登录页与受保护页面；未登录时带 redirect 跳转登录，切换视图前执行上一页的清理函数。 */
export async function render(): Promise<void> {
  if (rendering) return
  rendering = true
  try {
    // ---- 加载多语言文案并匹配路由 ----
    await loadStrings(undefined, '/api/teacher')
    let path = currentPath()
    const route = routes.find((item) => item.pattern.test(path))
    if (!route) {
      navigate('/dashboard')
      return
    }
    // ---- 清理上一视图并渲染公共登录页 ----
    cleanup?.()
    cleanup = undefined

    if (route.public) {
      resetShell()
      clearMe()
      document.title = t('project.login_page_title', { name: t('portal.teacher_name') })
      const root = document.getElementById('app') as HTMLElement
      root.innerHTML = '<div id="view-root"></div>'
      const view = await route.load()
      const dispose = view.default(document.getElementById('view-root') as HTMLElement, {})
      cleanup = typeof dispose === 'function' ? dispose : undefined
      return
    }

    // ---- 登录态与用户态校验 ----
    if (!signedIn()) {
      navigate('/login?redirect=' + encodeURIComponent(path))
      return
    }
    await loadMe()
    if (!getToken()) {
      navigate('/login')
      return
    }
    // ---- 挂载外框并渲染目标视图 ----
    const page = ensureShell(path)
    const title = t(route.title)
    setShellTitle(title)
    document.title = t('project.page_title', { title, name: t('portal.teacher_name') })
    const match = route.pattern.exec(path) || []
    const params: Record<string, string> = {}
    if (match[1] !== undefined) params.id = decodeURIComponent(match[1])
    const view = await route.load()
    const dispose = view.default(page, params)
    cleanup = typeof dispose === 'function' ? dispose : undefined
  } finally {
    rendering = false
  }
}

/** 监听 hashchange 并首次渲染；rendering 标志防止并发重入。 */
export function startRouter(): void {
  window.addEventListener('hashchange', () => { void render() })
  void render()
}
