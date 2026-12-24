/** 登录状态：只保存令牌与用户快照，权限布尔量由服务端在 schema 里下发；令牌失效时统一清空。 */
import { api, getToken, setToken } from '../api/http'
import type { AuthState, AuthUser, LoginResult } from '../types/models'

/** 全局认证快照；ready 表示 /auth/me 已尝试完成（含无令牌场景），避免路由守卫重复拉取。 */
export const auth: AuthState = {
  token: getToken(),
  user: null,
  ready: false
}

/** 提交账号密码并缓存返回的令牌与用户快照；失败时抛 ApiError，由调用方展示错误。 */
export async function login(username: string, password: string): Promise<AuthUser> {
  const result = await api<LoginResult>('/auth/login', { method: 'POST', body: { username, password } })
  setToken(result.token)
  auth.token = result.token
  auth.user = result.user
  auth.ready = true
  return result.user
}

/** 有令牌时拉取 /auth/me 更新用户快照；任何失败都视为令牌失效并清除，finally 保证 ready 置位。 */
export async function loadMe(): Promise<AuthUser | null> {
  if (!auth.token) {
    auth.ready = true
    return null
  }
  try {
    auth.user = await api<AuthUser>('/auth/me')
  } catch {
    auth.token = null
    auth.user = null
    setToken(null)
  } finally {
    auth.ready = true
  }
  return auth.user
}

/** 请求后端登出（令牌已失效时忽略错误），随后清空本地令牌与用户快照。 */
export async function logout(): Promise<void> {
  try {
    await api('/auth/logout', { method: 'POST' })
  } catch {
    // 令牌已失效时忽略
  }
  setToken(null)
  auth.token = null
  auth.user = null
}

/** 修改密码并用服务端返回的新令牌替换本地凭据，同时刷新用户快照；旧令牌随之失效。 */
export async function changePassword(oldPassword: string, newPassword: string): Promise<void> {
  const result = await api<LoginResult>('/auth/password', {
    method: 'POST',
    body: { oldPassword, newPassword }
  })
  setToken(result.token)
  auth.token = result.token
  await loadMe()
}

/** 仅用于功能入口显隐：未登录返回 false，isAdmin 直通；模型级权限与数据范围仍由服务端判定。 */
export function can(code: string): boolean {
  if (!auth.user) return false
  if (auth.user.isAdmin) return true
  return (auth.user.permissions || []).includes(code)
}
