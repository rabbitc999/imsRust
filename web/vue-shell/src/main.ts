/** 应用入口：轻量 hash 路由与 Vue 实例挂载。 */
import { createApp, ref } from 'vue'
import App from './App.vue'
import './styles.css'
import { getToken } from './api'
import { loadStrings, t } from './i18n'

/** 示例壳支持的合法路由路径联合类型。 */
export type RoutePath = '/login' | '/dashboard' | '/papers' | '/about'
const ROUTES: RoutePath[] = ['/login', '/dashboard', '/papers', '/about']

/** 读取地址栏中的合法路由，未知路径回落到工作台。 */
function readRoute(): RoutePath {
  const path = window.location.hash.replace(/^#/, '').split('?')[0] as RoutePath
  return ROUTES.includes(path) ? path : '/dashboard'
}

/** 当前路由：未登录时统一回到登录页。 */
export const route = ref<RoutePath>(readRoute())

/** 响应 hashchange 与 ims:auth 事件：同步地址栏路由，非登录页且无令牌时强制回到 /login。 */
function syncRoute(): void {
  const next = readRoute()
  if (next !== '/login' && !getToken()) {
    window.location.hash = '#/login'
    return
  }
  route.value = next
}

/** 切换页面并同步地址栏。 */
export function navigate(path: RoutePath): void {
  window.location.hash = `#${path}`
  syncRoute()
}

window.addEventListener('hashchange', syncRoute)
window.addEventListener('ims:auth', syncRoute)
if (!window.location.hash) window.location.hash = '#/dashboard'
syncRoute()

void loadStrings().then(() => {
  document.title = `${t('project.name')} · Vue 页面示例`
  createApp(App).mount('#app')
})
