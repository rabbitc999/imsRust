/** 运行日志（/#/log-settings）：超级管理员调整归档保留天数（0~3650），并按最低级别与关键字查看最近 100 条服务器日志。 */
import { api } from '../api/http'
import { toastSuccess } from '../api/toast'
import { esc, errorText, on, qs } from '../ui/dom'
import type { LogSettings } from '../types/models'

/** /admin/logs 响应：lines 为受 limit 截断后的最近日志行，total 为匹配总数。 */
interface ServerLogResponse {
  lines: string[]
  total: number
  file: string
}

const STYLE = `<style>
.ls-panel { max-width: 680px; padding: 20px; }
.ls-path { overflow-wrap: anywhere; }
.ls-form { max-width: 420px; margin-top: 18px; }
.ls-actions { margin-top: 12px; display: flex; gap: 8px; }
.ls-logs-panel { max-width: 960px; margin-top: 18px; padding: 20px; }
.ls-filters { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin: 14px 0 10px; }
.ls-filters .input { flex: 1; min-width: 180px; }
.ls-status { margin: 6px 0 10px; font-size: 12.5px; }
.ls-lines { max-height: 420px; overflow: auto; margin: 0; padding: 12px 14px; background: var(--panel-2); border: 1px solid var(--border); border-radius: var(--radius-sm); white-space: pre-wrap; overflow-wrap: anywhere; }
.ls-line { line-height: 1.65; }
.ls-line.warn { color: var(--warn); }
.ls-line.error { color: var(--danger); }
</style>`

/** 按行内级别标记返回 warn/error 高亮类；仅识别固定关键字，不把服务端文本当 HTML 解析。 */
function lineClass(line: string): string {
  const match = /\b(ERROR|WARN|INFO|DEBUG|TRACE)\b/.exec(line)
  if (!match) return ''
  const level = match[1].toLowerCase()
  return level === 'warn' || level === 'error' ? ` ${level}` : ''
}

/** 渲染日志策略与日志查看器并绑定事件；销毁时解绑监听，通过 disposed 忽略迟到响应。 */
export default function render(root: HTMLElement, _params: Record<string, string>, _query: URLSearchParams): () => void {
  let disposed = false
  let busy = false
  let days: number | null = null
  let logFile = ''
  let logBusy = false

  // ---- 状态与页面骨架 ----
  root.innerHTML = `${STYLE}
    <div class="page-title"><h1>运行日志</h1></div>
    <section class="card ls-panel">
      <h2>日志保留策略</h2>
      <p class="muted">服务按日写入运行日志，达到保留期限或大小上限时生成压缩归档；缩短期限后，超期归档会被清理。</p>
      <p data-log-file class="hidden">当前日志文件 <code class="mono ls-path" data-log-file-text></code></p>
      <form class="ls-form" data-log-form>
        <div class="field">
          <label for="retention-days">归档保留天数</label>
          <input id="retention-days" class="input" type="number" min="0" max="3650" step="1" required disabled data-days />
        </div>
        <div class="error-box hidden" data-error></div>
        <div class="ls-actions">
          <button class="btn primary" type="submit" data-save disabled>保存保留策略</button>
          <button class="btn hidden" type="button" data-retry>重试</button>
        </div>
      </form>
    </section>
    <section class="card ls-logs-panel">
      <h2>服务器运行日志</h2>
      <p class="muted">查看服务最近写入的运行记录，可按最低级别与关键字筛选，点击刷新获取最新内容。</p>
      <div class="ls-filters">
        <select class="select" aria-label="最低日志级别" data-level>
          <option value="">全部级别</option>
          <option value="info">信息及以上</option>
          <option value="warn">警告及以上</option>
          <option value="error">仅错误</option>
          <option value="debug">调试及以上</option>
          <option value="trace">全部明细</option>
        </select>
        <input class="input" type="search" placeholder="按关键字筛选" aria-label="日志关键字" data-keyword />
        <button class="btn" type="button" data-refresh>刷新日志</button>
      </div>
      <p class="muted ls-status" data-log-status></p>
      <div class="error-box hidden" data-log-error></div>
      <div class="ls-lines mono" data-log-lines></div>
    </section>`

  const fileLine = qs<HTMLElement>(root, '[data-log-file]')
  const fileText = qs<HTMLElement>(root, '[data-log-file-text]')
  const input = qs<HTMLInputElement>(root, '[data-days]')
  const errorBox = qs<HTMLElement>(root, '[data-error]')
  const saveBtn = qs<HTMLButtonElement>(root, '[data-save]')
  const retryBtn = qs<HTMLButtonElement>(root, '[data-retry]')
  const form = qs<HTMLFormElement>(root, '[data-log-form]')
  const levelSelect = qs<HTMLSelectElement>(root, '[data-level]')
  const keywordInput = qs<HTMLInputElement>(root, '[data-keyword]')
  const refreshBtn = qs<HTMLButtonElement>(root, '[data-refresh]')
  const statusLine = qs<HTMLElement>(root, '[data-log-status]')
  const logsError = qs<HTMLElement>(root, '[data-log-error]')
  const linesBox = qs<HTMLElement>(root, '[data-log-lines]')

  // ---- 表单状态与错误提示 ----
  /** 显示保留策略错误并露出重试按钮。 */
  function showError(message: string): void {
    errorBox.textContent = message
    errorBox.classList.remove('hidden')
    retryBtn.classList.remove('hidden')
  }

  /** 清空保留策略错误并隐藏重试按钮。 */
  function clearError(): void {
    errorBox.textContent = ''
    errorBox.classList.add('hidden')
    retryBtn.classList.add('hidden')
  }

  /** 同步日志文件路径、天数输入框与保存/重试按钮的禁用态和文案。 */
  function sync(): void {
    if (logFile) {
      fileText.textContent = logFile
      fileLine.classList.remove('hidden')
    } else {
      fileLine.classList.add('hidden')
    }
    input.value = days === null ? '' : String(days)
    input.disabled = busy || days === null
    saveBtn.disabled = busy || days === null
    saveBtn.textContent = busy ? '保存中…' : '保存保留策略'
    retryBtn.disabled = busy
  }

  /** 同步日志区刷新按钮与筛选控件的禁用态和文案。 */
  function syncLogs(): void {
    refreshBtn.disabled = logBusy
    refreshBtn.textContent = logBusy ? '读取中…' : '刷新日志'
    levelSelect.disabled = logBusy
    keywordInput.disabled = logBusy
  }

  /** 显示日志读取错误。 */
  function showLogsError(message: string): void {
    logsError.textContent = message
    logsError.classList.remove('hidden')
  }

  /** 清空日志读取错误。 */
  function clearLogsError(): void {
    logsError.textContent = ''
    logsError.classList.add('hidden')
  }

  // ---- 策略读取与保存 ----
  /** 读取 /system/log-settings 填充保留天数与日志文件路径；失败展示重试入口。 */
  async function load(): Promise<void> {
    busy = true
    clearError()
    sync()
    try {
      const data = await api<LogSettings>('/system/log-settings')
      if (disposed) return
      days = data.retentionDays
      logFile = data.logFile || ''
    } catch (error) {
      if (!disposed) showError(errorText(error))
    } finally {
      busy = false
      if (!disposed) sync()
    }
  }

  /** 校验 0~3650 的整数天数后 PUT /system/log-settings；缩短期限会清理超期归档。 */
  async function save(): Promise<void> {
    if (busy || days === null) return
    const raw = input.value.trim()
    const value = Number(raw)
    if (!Number.isInteger(value) || value < 0 || value > 3650) {
      showError('保留天数需在 0 至 3650 之间')
      return
    }
    busy = true
    clearError()
    sync()
    try {
      const data = await api<LogSettings>('/system/log-settings', {
        method: 'PUT',
        body: { retentionDays: value }
      })
      if (disposed) return
      days = data.retentionDays
      logFile = data.logFile || logFile
      toastSuccess('日志保留策略已保存')
    } catch (error) {
      if (!disposed) showError(errorText(error))
    } finally {
      busy = false
      if (!disposed) sync()
    }
  }

  // ---- 服务器日志读取 ----
  /** 按级别、关键字与 limit=100 拉取 /admin/logs 并安全转义渲染；logBusy 防重复读取。 */
  async function loadLogs(): Promise<void> {
    if (logBusy || disposed) return
    logBusy = true
    clearLogsError()
    syncLogs()
    try {
      const data = await api<ServerLogResponse>('/admin/logs', {
        params: {
          level: levelSelect.value,
          keyword: keywordInput.value.trim(),
          limit: 100
        }
      })
      if (disposed) return
      const suffix = data.total > data.lines.length ? `，显示最近 ${data.lines.length} 条` : ''
      statusLine.textContent = `共 ${data.total} 条匹配记录${suffix}`
      linesBox.innerHTML = data.lines.length
        ? data.lines.map((line) => `<div class="ls-line${lineClass(line)}">${esc(line)}</div>`).join('')
        : '<div class="ls-line muted">暂无符合条件的日志记录</div>'
      if (data.file) {
        logFile = data.file
        sync()
      }
    } catch (error) {
      if (!disposed) {
        statusLine.textContent = ''
        showLogsError(errorText(error))
      }
    } finally {
      logBusy = false
      if (!disposed) syncLogs()
    }
  }

  // ---- 事件绑定与清理 ----
  // 保留策略表单提交时阻止默认跳转并保存。
  const offSubmit = on(form, 'submit', (event) => {
    event.preventDefault()
    void save()
  })
  // 点击重试重新拉取保留策略。
  const offRetry = on(retryBtn, 'click', () => { void load() })
  // 点击刷新获取最新服务器日志。
  const offRefresh = on(refreshBtn, 'click', () => { void loadLogs() })
  // 切换最低日志级别时立即重新查询。
  const offLevel = on(levelSelect, 'change', () => { void loadLogs() })
  // 关键字框按 Enter 执行查询；使用 keydown 避免 form 提交行为。
  const offKeyword = on(keywordInput, 'keydown', (event) => {
    if (event.key === 'Enter') {
      event.preventDefault()
      void loadLogs()
    }
  })

  void load()
  void loadLogs()

  return () => {
    disposed = true
    offSubmit()
    offRetry()
    offRefresh()
    offLevel()
    offKeyword()
  }
}
