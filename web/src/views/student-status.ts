/** 学生状态批量设置（/#/student-status）：按届别调整学籍状态，休学/退学与已处于目标状态者由后端跳过；等级不足 4 仅可看统计。 */
import { api } from '../api/http'
import { toastSuccess } from '../api/toast'
import { esc, errorText, on, qs } from '../ui/dom'
import { auth } from '../store/auth'

const STYLE = `<style>
.ss-grid .card { padding: 18px 20px; }
.ss-grid .card h2 { font-size: 16px; margin-bottom: 6px; }
.ss-grid .card p { margin-bottom: 14px; }
.ss-grid { display: grid; grid-template-columns: minmax(280px, 420px) 1fr; gap: 18px; align-items: start; }
.ss-table { width: 100%; border-collapse: collapse; font-size: 13px; }
.ss-table th, .ss-table td { padding: 8px 10px; border-bottom: 1px solid var(--border); text-align: left; }
.ss-table th { color: var(--muted); font-weight: 500; }
.ss-badge { display: inline-block; padding: 2px 7px; border-radius: 10px; font-size: 12px; background: var(--soft); }
.ss-note { padding: 10px 12px; border-radius: 8px; background: var(--soft); color: var(--muted); font-size: 13px; line-height: 1.6; margin: 12px 0; }
.ss-actions { margin-top: 14px; display: flex; gap: 8px; align-items: center; }
@media (max-width: 900px) { .ss-grid { grid-template-columns: 1fr; } }
</style>`

/** 各届别学籍状态人数分布响应。 */
interface SummaryResponse {
  studentStatusByCohort?: Record<string, Record<string, number>>
}

/** 批量调整结果：updated 为实际更新数，skipped 为受保护跳过的数量。 */
interface BatchResult {
  updated: number
  skipped: number
  status: string
  cohort: number | null
}

const STATUS_LABELS: Record<string, string> = {
  STUDYING: '在读',
  GRADUATED: '已毕业',
  SUSPENDED: '休学',
  WITHDRAWN: '退学'
}

/** 渲染批量表单与各届分布表；请求期间禁用按钮，离开页面后置 disposed 忽略迟到响应。 */
export default function render(root: HTMLElement): () => void {
  let disposed = false
  let busy = false

  // ---- 页面骨架与表单控件 ----
  root.innerHTML = `${STYLE}
    <div class="page-title"><h1>学生状态批量设置</h1></div>
    <div class="ss-grid">
      <section class="card">
        <h2>批量调整</h2>
        <p class="muted">按届别或院系调整学生学籍状态，休学与退学等特殊状态自动跳过，已设密码与登录状态同步更新。</p>
        <form data-form>
          <div class="field">
            <label for="ss-cohort">届别</label>
            <select id="ss-cohort" class="input" data-cohort>
              <option value="2027">2027 届</option>
              <option value="2026">2026 届</option>
              <option value="2025">2025 届</option>
            </select>
          </div>
          <div class="field">
            <label for="ss-status">目标状态</label>
            <select id="ss-status" class="input" data-status>
              <option value="GRADUATED">已毕业</option>
              <option value="STUDYING">在读</option>
              <option value="SUSPENDED">休学</option>
              <option value="WITHDRAWN">退学</option>
            </select>
          </div>
          <div class="ss-note">保护规则：休学、退学属于特殊状态，批量操作只处理其余学生；已处于目标状态的学生不会重复写入。管理员每次操作均记录审计。</div>
          <div class="error-box hidden" data-error></div>
          <div class="ss-actions">
            <button class="btn primary" type="submit" data-submit>应用批量设置</button>
            <button class="btn ghost" type="button" data-refresh>刷新统计</button>
          </div>
        </form>
      </section>
      <section class="card">
        <h2>各届学籍状态分布</h2>
        <p class="muted">数据来自学生档案，状态调整后即时刷新。</p>
        <div data-summary>加载中…</div>
      </section>
    </div>`

  const form = qs<HTMLFormElement>(root, '[data-form]')
  const cohort = qs<HTMLSelectElement>(root, '[data-cohort]')
  const status = qs<HTMLSelectElement>(root, '[data-status]')
  const submit = qs<HTMLButtonElement>(root, '[data-submit]')
  const refresh = qs<HTMLButtonElement>(root, '[data-refresh]')
  const errorBox = qs<HTMLElement>(root, '[data-error]')
  const summary = qs<HTMLElement>(root, '[data-summary]')

  /** 在表单上方显示错误并展开错误框。 */
  function showError(message: string): void {
    errorBox.textContent = message
    errorBox.classList.remove('hidden')
  }

  /** 按 busy 同步提交与刷新按钮的禁用态和文案。 */
  function sync(): void {
    submit.disabled = busy
    submit.textContent = busy ? '处理中…' : '应用批量设置'
    refresh.disabled = busy
  }

  /** 拉取 /admin/dissertation/stats 并按届别倒序渲染状态分布；无数据时显示空提示。 */
  async function loadSummary(): Promise<void> {
    try {
      const data = await api<SummaryResponse>('/admin/dissertation/stats')
      if (disposed) return
      const map = data.studentStatusByCohort || {}
      const cohorts = Object.keys(map).sort().reverse()
      if (cohorts.length === 0) {
        summary.textContent = '暂无学生数据'
        return
      }
      const keys = ['STUDYING', 'GRADUATED', 'SUSPENDED', 'WITHDRAWN']
      const head = `<tr><th>届别</th>${keys.map((k) => `<th>${esc(STATUS_LABELS[k] || k)}</th>`).join('')}<th>合计</th></tr>`
      const body = cohorts.map((year) => {
        const row = map[year] || {}
        const total = keys.reduce((sum, key) => sum + (row[key] || 0), 0)
        return `<tr><td>${esc(year)} 届</td>${keys.map((k) => `<td>${row[k] || 0}</td>`).join('')}<td>${total}</td></tr>`
      }).join('')
      summary.innerHTML = `<table class="ss-table"><thead>${head}</thead><tbody>${body}</tbody></table>`
    } catch (error) {
      if (!disposed) summary.textContent = errorText(error)
    }
  }

  // 提交批量设置：busy 防重入，成功后提示更新/跳过人数并刷新统计，失败展示错误。
  // ---- 批量提交与刷新事件 ----
  on(form, 'submit', (event) => {
    event.preventDefault()
    if (busy) return
    busy = true
    errorBox.textContent = ''
    errorBox.classList.add('hidden')
    sync()
    void (async () => {
      try {
        const result = await api<BatchResult>('/admin/dissertation/students/status', {
          method: 'POST',
          body: { cohort: Number(cohort.value), status: status.value }
        })
        if (disposed) return
        toastSuccess(`已调整 ${result.updated} 人，跳过特殊状态或已相同状态 ${result.skipped} 人`)
        await loadSummary()
      } catch (error) {
        if (!disposed) showError(errorText(error))
      } finally {
        busy = false
        if (!disposed) sync()
      }
    })()
  })

  // 点击刷新重新拉取各届学籍分布。
  on(refresh, 'click', () => { void loadSummary() })

  // 权限等级不足 4 时隐藏操作表单并提示，统计区仍可查看。
  if (auth.user?.level && auth.user.level < 4) {
    showError('当前账号没有批量设置学籍状态的权限')
    form.classList.add('hidden')
  }
  void loadSummary()
  return () => { disposed = true }
}
