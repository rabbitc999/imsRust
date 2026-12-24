/** 教师身份缓存：从 /auth/me 读取，凭证变化时失效。 */
import { api, asRecord, pick, setToken, str } from '../api/http'

/** 从 /teacher/auth/me 归一化得到的教师身份信息。 */
export interface PortalUser {
  name: string
  account: string
  cohort: string
  departmentId: string
  portal: string
}

let cachedToken: string | null = null
let currentUser: PortalUser | null = null

/** 返回内存中已缓存的教师身份，未加载或已退出时为 null。 */
export function currentMe(): PortalUser | null {
  return currentUser
}

/** 清空身份缓存与关联令牌标记，供退出或进入登录页时调用。 */
export function clearMe(): void {
  currentUser = null
  cachedToken = null
}

/** 按 localStorage 中的教师令牌拉取身份；令牌未变时复用缓存，请求失败返回 null 而不抛异常。 */
export async function loadMe(): Promise<PortalUser | null> {
  const token = localStorage.getItem('teacher_token')
  if (!token) return null
  if (currentUser && cachedToken === token) return currentUser
  try {
    const payload = await api<unknown>('/teacher/auth/me')
    const record = asRecord(payload)
    const userRecord = asRecord(record.user ?? record)
    currentUser = {
      name: str(pick(userRecord, 'name', 'realName', 'teacherName'), '教师'),
      account: str(pick(userRecord, 'account', 'teacherNo', 'username')),
      cohort: str(pick(userRecord, 'cohort')),
      departmentId: str(pick(userRecord, 'departmentId', 'department_id')),
      portal: str(pick(userRecord, 'portal'), 'teacher')
    }
    cachedToken = token
    return currentUser
  } catch {
    return null
  }
}

/** 写入新令牌后清空身份缓存，确保下次读取使用新会话重新拉取 /auth/me。 */
export function signIn(token: string): void {
  setToken(token)
  clearMe()
}
