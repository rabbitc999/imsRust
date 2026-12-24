/** 教师端页面外框：侧边导航、主题切换与退出，页面结构来自 portal_shell.tmpl。 */
import { getToken, setToken } from '../api/http'
import { currentMe } from '../store/auth'
import { t } from '../store/i18n'
import { qs } from './dom'
import { templates } from './templates'

const THEME_KEY = 'teacher_theme'
let shellCreated = false

// ---- 导航配置 ----
const NAV: Array<{ group: string; label: string; href: string }> = [
  { group: '教学', label: '工作台', href: '#/dashboard' },
  { group: '教学', label: '论文指导', href: '#/papers' },
  { group: '教学', label: '过程审核', href: '#/review' },
  { group: '教学', label: '成绩录入', href: '#/score' },
  { group: '教学', label: '成绩表', href: '#/scores' },
  { group: '教学', label: '学生评价', href: '#/survey' },
  { group: '教学', label: '出题与试卷', href: '#/exam' },
  { group: '教学', label: '答卷评阅与评分', href: '#/exam-marks' },
  { group: '服务', label: '文件管理', href: '#/files' },
  { group: '服务', label: '智能助手', href: '#/ai' }
]

// ---- 主题与导航渲染 ----
/** 从 localStorage 恢复浅色/深色主题；仅接受 dark 与 light，其他值不改动默认主题。 */
export function initShell(): void {
  const theme = localStorage.getItem(THEME_KEY)
  if (theme === 'dark' || theme === 'light') document.documentElement.dataset.theme = theme
}

/** 切换深浅主题并持久化，同时同步顶栏按钮文案。 */
export function toggleTheme(): void {
  const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark'
  document.documentElement.dataset.theme = next
  localStorage.setItem(THEME_KEY, next)
  const button = document.querySelector<HTMLButtonElement>('[data-theme-toggle]')
  if (button) button.textContent = next === 'dark' ? '浅色' : '深色'
}

/** 按导航分组渲染侧边栏链接，并对当前路径及其子路径标记选中态。 */
function navHtml(activePath: string): string {
  const groups = new Map<string, Array<{ label: string; href: string; active: boolean }>>()
  for (const item of NAV) {
    const path = item.href.slice(1)
    const active = activePath === path || activePath.startsWith(path + '/')
    const list = groups.get(item.group) || []
    list.push({ label: item.label, href: item.href, active })
    groups.set(item.group, list)
  }
  return templates.render('nav_groups', {
    groups: Array.from(groups.entries()).map(([name, links]) => ({ name, links }))
  })
}

// ---- 外框生命周期 ----
/** 首次进入已登录页面时挂载外框。 */
export function ensureShell(activePath: string): HTMLElement {
  const app = document.getElementById('app') as HTMLElement
  let root = app.querySelector<HTMLElement>('#view-root')
  if (!root) {
    root = document.createElement('div')
    root.id = 'view-root'
    app.innerHTML = ''
    app.appendChild(root)
  }
  if (!shellCreated) {
    const user = currentMe()
    root.innerHTML = templates.render('portal_shell', {
      brand: t('portal.brand_name') || t('project.name'),
      name: user?.name || '教师',
      account: user?.account || '',
      themeLabel: document.documentElement.dataset.theme === 'dark' ? '浅色' : '深色',
      logoutLabel: '退出'
    })
    qs<HTMLButtonElement>(root, '[data-theme-toggle]').addEventListener('click', toggleTheme)
    qs<HTMLButtonElement>(root, '[data-logout]').addEventListener('click', () => {
      setToken(null)
      window.location.hash = '#/login'
    })
    shellCreated = true
  }
  qs<HTMLElement>(root, '[data-nav]').innerHTML = navHtml(activePath)
  return qs<HTMLElement>(root, '#page-root')
}

/** 更新已挂载外框的顶栏标题；外框不存在时静默跳过。 */
export function setShellTitle(title: string): void {
  const element = document.querySelector<HTMLElement>('[data-title]')
  if (element) element.textContent = title
}

/** 重置外框创建标记，使下次进入已登录页面时重新构建侧边栏与身份信息。 */
export function resetShell(): void {
  shellCreated = false
}

/** 依据本地是否存在教师令牌判断是否已进入登录态。 */
export function signedIn(): boolean {
  return Boolean(getToken())
}
