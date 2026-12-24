/** 全局轻量提示：所有接口异常统一转成业务语言展示。 */
import type { ErrorLike, ToastItem, ToastType } from '../types/api'

// ---- 订阅与状态 ----
let seed = 0
const listeners = new Set<(items: ToastItem[]) => void>()
let items: ToastItem[] = []

/** 订阅提示列表变化，订阅时立即回调当前列表；返回退订函数供组件销毁时调用。 */
export function subscribeToasts(listener: (items: ToastItem[]) => void): () => void {
  listeners.add(listener)
  listener(items)
  return () => listeners.delete(listener)
}

/** 追加一条带递增 id 的提示并广播，3.6 秒后自动移除，避免提示长期堆积。 */
function push(message: string, type: ToastType): void {
  const item: ToastItem = { id: ++seed, message, type }
  items = [...items, item]
  listeners.forEach((listener) => listener(items))
  window.setTimeout(() => {
    items = items.filter((entry) => entry.id !== item.id)
    listeners.forEach((listener) => listener(items))
  }, 3600)
}

// ---- 提示入口 ----
/** 显示普通提示，type 缺省为 info。 */
export function toast(message: string, type: ToastType = 'info'): void {
  push(message, type)
}

/** 显示成功提示，等价于 toast(message, 'success')。 */
export function toastSuccess(message: string): void {
  push(message, 'success')
}

/** 显示错误提示；兼容任意抛出值，提取 message，缺失时用兜底文案避免显示 [object Object]。 */
export function toastError(error: unknown): void {
  const candidate = error as ErrorLike | null
  const message = typeof candidate?.message === 'string' && candidate.message
    ? candidate.message
    : '操作失败，请稍后重试'
  push(message, 'error')
}
