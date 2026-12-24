/** 原生 DOM 工具：转义、查询、事件与轻提示。 */
/** 转义 HTML 特殊字符；null/undefined 视为空串，用于拼接 innerHTML 前的安全处理。 */
export function esc(value: unknown): string {
  if (value === null || value === undefined) return ''
  return String(value)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/** 查询必需元素，找不到时抛出带选择器的错误，便于快速定位页面模板缺失。 */
export function qs<T extends Element = HTMLElement>(root: ParentNode, selector: string): T {
  const found = root.querySelector<T>(selector)
  if (!found) throw new Error(`页面缺少必要元素 ${selector}`)
  return found
}

/** 查询所有匹配元素并返回数组，允许结果为空。 */
export function qsa<T extends Element = HTMLElement>(root: ParentNode, selector: string): T[] {
  return Array.from(root.querySelectorAll<T>(selector))
}

/** 绑定事件并返回解绑函数，供视图清理时释放监听。 */
export function on<K extends keyof HTMLElementEventMap>(
  target: EventTarget,
  type: K,
  handler: (event: HTMLElementEventMap[K]) => void
): () => void {
  const listener = handler as EventListener
  target.addEventListener(type, listener)
  return () => target.removeEventListener(type, listener)
}

/** 弹出提示，内容始终转义后写入。 */
export function toast(message: string, kind: 'info' | 'error' | 'success' = 'info'): void {
  let holder = document.getElementById('portal-toasts')
  if (!holder) {
    holder = document.createElement('div')
    holder.id = 'portal-toasts'
    holder.className = 'toasts'
    document.body.appendChild(holder)
  }
  const item = document.createElement('div')
  item.className = `toast ${kind}`
  item.textContent = message
  holder.appendChild(item)
  window.setTimeout(() => item.remove(), 3600)
}

/** 构造弹层；body 与 footer 的 HTML 由调用方先转义。 */
export function openModal(
  title: string,
  body: string,
  footer: string,
  onMount?: (root: HTMLElement, close: () => void) => void
): () => void {
  const mask = document.createElement('div')
  mask.className = 'modal-mask'
  mask.innerHTML = `<div class="modal" role="dialog" aria-modal="true">
    <header><h3>${esc(title)}</h3><button class="btn ghost sm" type="button" data-close>关闭</button></header>
    <div class="body">${body}</div>
    <footer>${footer}</footer>
  </div>`
  document.body.appendChild(mask)
  const onKey = (event: KeyboardEvent): void => {
    if (event.key === 'Escape') close()
  }
  const close = (): void => {
    mask.remove()
    document.removeEventListener('keydown', onKey)
  }
  document.addEventListener('keydown', onKey)
  qs<HTMLButtonElement>(mask, '[data-close]').addEventListener('click', close)
  mask.addEventListener('click', (event) => {
    if (event.target === mask) close()
  })
  onMount?.(mask, close)
  return close
}

/** 把异常转为可展示文案；仅读取 Error.message，缺省时返回通用失败提示。 */
export function errorText(error: unknown): string {
  const candidate = error as { message?: unknown } | null
  return typeof candidate?.message === 'string' && candidate.message
    ? candidate.message
    : '操作失败，请稍后重试'
}
