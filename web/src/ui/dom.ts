/** 原生 DOM 工具：模板渲染、事件绑定、弹层与业务单元格格式化。 */
import type { SchemaField } from '../types/models'

// ---- 查询与转义 ----
/** 转义 HTML 特殊字符，所有服务端与用户输入插入模板前都必须经过此函数。 */
export function esc(value: unknown): string {
  if (value === null || value === undefined) return ''
  return String(value)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/** 类型安全的单个元素查询；找不到时直接抛错，以便尽早暴露模板错误。 */
export function qs<T extends Element = HTMLElement>(root: ParentNode, selector: string): T {
  const found = root.querySelector<T>(selector)
  if (!found) throw new Error(`页面缺少必要元素 ${selector}`)
  return found
}

/** 查询全部匹配元素并返回数组；无匹配时返回空数组，不抛错。 */
export function qsa<T extends Element = HTMLElement>(root: ParentNode, selector: string): T[] {
  return Array.from(root.querySelectorAll<T>(selector))
}

/** 绑定事件并返回解绑函数；视图销毁时统一调用，避免重复挂载造成监听器泄漏。 */
export function on<K extends keyof HTMLElementEventMap>(
  target: EventTarget,
  type: K,
  handler: (event: HTMLElementEventMap[K]) => void
): () => void {
  const listener = handler as EventListener
  target.addEventListener(type, listener)
  return () => target.removeEventListener(type, listener)
}

// ---- 弹层与下载 ----
/** 创建遮罩弹层并返回 close；支持 Esc、点击遮罩与关闭按钮关闭。
 * body/footer 为 HTML 字符串，动态值需由调用方先 esc；onMount 挂载后执行以绑定业务事件。 */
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
  const close = (): void => {
    mask.remove()
    document.removeEventListener('keydown', onKey)
  }
  const onKey = (event: KeyboardEvent): void => {
    if (event.key === 'Escape') close()
  }
  document.addEventListener('keydown', onKey)
  qs<HTMLButtonElement>(mask, '[data-close]').addEventListener('click', close)
  mask.addEventListener('click', (event) => {
    if (event.target === mask) close()
  })
  onMount?.(mask, close)
  return close
}

/** 显示二次确认弹层并返回 Promise<boolean>；settled 保证只结算一次，取消或关闭均视为 false。 */
export function confirmDialog(message: string, title = '请确认'): Promise<boolean> {
  return new Promise((resolve) => {
    let settled = false
    const finish = (ok: boolean, close: () => void): void => {
      if (settled) return
      settled = true
      close()
      resolve(ok)
    }
    openModal(
      title,
      `<p class="confirm-text">${esc(message)}</p>`,
      `<button class="btn" type="button" data-cancel>取消</button>
       <button class="btn danger" type="button" data-ok>确定</button>`,
      (root, close) => {
        qs<HTMLButtonElement>(root, '[data-cancel]').addEventListener('click', () => finish(false, close))
        qs<HTMLButtonElement>(root, '[data-ok]').addEventListener('click', () => finish(true, close))
      }
    )
  })
}

/** 用临时链接触发 Blob 下载，延迟 1 秒释放 object URL 以确保浏览器已开始读取。 */
export function downloadBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = filename
  document.body.appendChild(link)
  link.click()
  link.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 1000)
}

// ---- 格式化与标识 ----
/** 把业务值格式化为表格可读文本；枚举显示中文标签，布尔显示「是/否」。 */
export function formatCell(field: SchemaField | undefined, value: unknown): string {
  if (value === null || value === undefined || value === '') {
    return field?.type === 'BOOLEAN' ? '否' : ''
  }
  if (field?.type === 'BOOLEAN') {
    return value === true || value === 'true' || value === '1' ? '是' : '否'
  }
  if (typeof value === 'object') {
    if (Array.isArray(value)) return value.map((item) => String(item)).join('、')
    const record = value as Record<string, unknown>
    return typeof record.name === 'string' ? record.name : JSON.stringify(record)
  }
  const text = String(value)
  if (field?.type === 'ENUM' && field.options) {
    return field.options[text] ?? text
  }
  return text
}

/** 生成 UUID v4，用于本轮对话标识与临时附件键。 */
export function newId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID()
  }
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (char) => {
    const rand = Math.floor(Math.random() * 16)
    const code = char === 'x' ? rand : (rand & 0x3) | 0x8
    return code.toString(16)
  })
}

/** 与 toastError 一致的错误兜底文案：仅提取 message，缺失时返回通用提示，不暴露堆栈。 */
export function errorText(error: unknown): string {
  const candidate = error as { message?: unknown } | null
  return typeof candidate?.message === 'string' && candidate.message ? candidate.message : '操作失败，请稍后重试'
}
