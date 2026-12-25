/** 应用外框：侧边导航、顶栏、主题切换与全局提示容器，页面结构来自 admin_shell.tmpl。 */
import { subscribeToasts } from '../api/toast'
import { auth, logout } from '../store/auth'
import { brand } from '../store/brand'
import { t } from '../store/i18n'
import { esc, qs } from './dom'
import { templates } from './templates'
import { displayName } from './labels'

// ---- 主题与全局提示容器 ----
const THEME_KEY = 'ims_theme'
let shellCreated = false
let toastContainer: HTMLElement | null = null
let navItems: Array<{ key: string; name: string; group: string }> = []

/** 应用启动时恢复本地主题并挂载提示容器，订阅 toasts 更新；仅在入口调用一次。 */
export function initShell(): void {
  const theme = localStorage.getItem(THEME_KEY)
  if (theme === 'dark' || theme === 'light') {
    document.documentElement.dataset.theme = theme
  }
  toastContainer = document.createElement('div')
  toastContainer.className = 'toasts'
  document.body.appendChild(toastContainer)
  subscribeToasts((items) => {
    if (!toastContainer) return
    toastContainer.innerHTML = templates.render('toasts', { items })
  })
}

/** 切换 data-theme 并写入 localStorage，同时同步顶栏按钮文案。 */
export function toggleTheme(): void {
  const current = document.documentElement.dataset.theme === 'dark' ? 'dark' : 'light'
  const next = current === 'dark' ? 'light' : 'dark'
  document.documentElement.dataset.theme = next
  localStorage.setItem(THEME_KEY, next)
  const button = document.querySelector<HTMLButtonElement>('[data-theme-toggle]')
  if (button) button.textContent = next === 'dark' ? '浅色' : '深色'
}

// ---- 导航渲染 ----
/** 缓存服务端按权限下发的导航项；请求失败时传入空数组，供下次导航渲染使用。 */
export function setNavItems(items: Array<{ key: string; name: string; group: string }>): void {
  navItems = items
}

/** 将导航 key 映射为 hash 路径：AI 配置统一指向专用页面，其余走 /m/:key。 */
function navHref(key: string): string {
  if (key === 'ai') return '#/ai'
  if (key === 'aiMcpServer' || key === 'aiSkill' || key === 'aiModel') return '#/ai-models'
  if (key === 'auditLog') return '#/m/auditLog'
  if (key === 'sysSetting') return '#/settings'
  return `#/m/${key}`
}

/** 合并服务端菜单与固定入口并去重、按分组排序；activePath 决定高亮，合并重复配置避免多处同时高亮。 */
function navHtml(activePath: string): string {
  // ---- 汇总服务端导航项并剔除合并入口 ----
  const groups = new Map<string, Array<{ key: string; name: string }>>()
  // 这三项配置统一在「AI 模型管理」页维护，避免同一页面出现多个重复入口与同时高亮。
  const mergedKeys = new Set(['aiMcpServer', 'aiSkill', 'aiModel'])
  for (const item of navItems) {
    if (mergedKeys.has(item.key)) continue
    const list = groups.get(item.group) || []
    list.push({ key: item.key, name: displayName(item.name) })
    groups.set(item.group, list)
  }
  // ---- 追加固定功能入口并去重 ----
  const extra: Array<{ group: string; label: string; href: string; match: string }> = [
    { group: '工作台', label: '工作台', href: '#/dashboard', match: '/dashboard' },
    { group: '智能助手', label: '智能助手', href: '#/ai', match: '/ai' },
    { group: '系统管理', label: '角色与权限', href: '#/permissions', match: '/permissions' },
    { group: '系统管理', label: '图像设置', href: '#/settings', match: '/settings' },
    { group: '系统管理', label: '运行日志', href: '#/log-settings', match: '/log-settings' },
    { group: '系统管理', label: '运行支撑状态', href: '#/infra-status', match: '/infra-status' },
    { group: '系统管理', label: '清空系统数据', href: '#/data-reset', match: '/data-reset' },
    { group: '系统管理', label: 'AI 模型管理', href: '#/ai-models', match: '/ai-models' },
    { group: '毕业论文管理', label: '学生状态批量设置', href: '#/student-status', match: '/student-status' },
    { group: '毕业论文管理', label: '问卷题目配置', href: '#/survey-questions', match: '/survey-questions' },
    { group: '毕业论文管理', label: '指导教师问卷统计', href: '#/survey-stats', match: '/survey-stats' },
    { group: '毕业论文管理', label: '试卷管理', href: '#/exam-papers', match: '/exam-papers' },
    { group: '毕业论文管理', label: '考试成绩与标注', href: '#/exam-stats', match: '/exam-stats' },
    { group: '毕业论文管理', label: '届别比例与评分窗口', href: '#/dissertation-config', match: '/dissertation-config' },
    { group: '毕业论文管理', label: '师生分配', href: '#/teacher-assign', match: '/teacher-assign' },
    { group: '个人', label: '个人设置', href: '#/profile', match: '/profile' }
  ]
  for (const item of extra) {
    const list = groups.get(item.group) || []
    if (!list.some((entry) => navHref(entry.key) === item.href)) {
      list.push({ key: item.href, name: item.label })
    }
    groups.set(item.group, list)
  }
  // ---- 分组排序与高亮渲染 ----
  const order = ['工作台', '业务数据', '系统管理', '智能助手', '个人']
  const keys = [...groups.keys()].sort((a, b) => {
    const ia = order.indexOf(a)
    const ib = order.indexOf(b)
    return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib) || a.localeCompare(b)
  })
  return templates.render('nav_groups', {
    groups: keys.map((group) => ({
      name: group,
      links: (groups.get(group) || []).map((item) => {
        const href = item.key.startsWith('#/') ? item.key : navHref(item.key)
        const active = activePath === href.slice(1) || (href === '#/m/' + activePath.split('/')[2] && activePath.startsWith('/m/'))
        return { label: item.name, href, active }
      })
    }))
  })
}

// ---- 外框生命周期 ----
/** 首次进入已登录页面时创建外框并绑定主题/退出/个人入口；后续只刷新导航。
 * 返回 #page-root 内容容器供视图挂载。 */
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
    const user = auth.user
    const initial = user?.name.slice(0, 1) || '?'
    const avatar = user?.avatar
      ? `<img src="${esc(user.avatar)}" alt="" />`
      : esc(initial)
    root.innerHTML = templates.render('admin_shell', {
      brand: brand.siteName || t('project.name'),
      logoUrl: brand.logoUrl || '',
      userName: user?.name || '',
      username: user?.username || '',
      avatar,
      themeLabel: document.documentElement.dataset.theme === 'dark' ? '浅色' : '深色',
      logoutLabel: '退出'
    })
    qs<HTMLButtonElement>(root, '[data-theme-toggle]').addEventListener('click', toggleTheme)
    qs<HTMLButtonElement>(root, '[data-logout]').addEventListener('click', () => {
      void logout().then(() => { window.location.hash = '#/login' })
    })
    qs<HTMLElement>(root, '[data-profile]').addEventListener('click', () => {
      window.location.hash = '#/profile'
    })
    shellCreated = true
  }
  qs<HTMLElement>(root, '[data-nav]').innerHTML = navHtml(activePath)
  return qs<HTMLElement>(root, '#page-root')
}

/** 同步顶栏标题与侧边栏站点名；标题为空时回退品牌名或默认项目名。 */
export function setShellTitle(title: string): void {
  const element = document.querySelector<HTMLElement>('[data-title]')
  if (element) element.textContent = title || brand.siteName || t('project.name')
  const brandLabel = document.querySelector<HTMLElement>('.sidebar-brand span')
  if (brandLabel) brandLabel.textContent = brand.siteName || t('project.name')
}

/** 图像设置保存或缓存刷新后同步侧边栏站点名与 Logo（新增、替换或移除图片）。 */
export function refreshShellBrand(): void {
  const label = document.querySelector<HTMLElement>('.sidebar-brand span')
  if (label) label.textContent = brand.siteName || t('project.name')
  const brandEl = document.querySelector<HTMLElement>('.sidebar-brand')
  if (!brandEl) return
  const img = brandEl.querySelector('img')
  const logo = brand.logoUrl || ''
  if (logo) {
    if (img) img.src = logo
    else {
      const created = document.createElement('img')
      created.src = logo
      created.alt = ''
      brandEl.prepend(created)
    }
  } else {
    img?.remove()
  }
}

/** 仅重置 shellCreated 标记，下次进入登录态页面时重建外框，避免复用旧用户信息。 */
export function resetShell(): void {
  shellCreated = false
}
