/** 届别比例与评分窗口（/#/dissertation-config）：维护各届分数比例、默认名额与评分窗口；届别结束后比例锁定只读。 */
import { api } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { esc, errorText, qs } from '../ui/dom'

/** 单个届别的分数比例及锁定原因。 */
interface CohortWeights {
  cohort: number
  thesisWeight: string | number
  defenseWeight: string | number
  examWeight: string | number
  locked: boolean
  lockReason: string
}

/** 单个评分阶段的起止时间窗口。 */
interface ScoreWindow {
  startAt: string
  endAt: string
}

/** /admin/dissertation/config 的完整配置响应。 */
interface DissertationConfig {
  thesisWeight: string | number
  defenseWeight: string | number
  examWeight: string | number
  advisorCapacity: number
  defenseCapacity: number
  similarityThreshold: string | number
  deadlines: Record<string, string>
  windows: Record<string, ScoreWindow>
  cohortWeights: Record<string, CohortWeights>
  cohorts: number[]
}

// 过程性评价的四个评分阶段，code 需与后端 windows 字段键一致。
const WINDOW_STAGES: Array<{ code: string; label: string }> = [
  { code: 'PROPOSAL_REVIEW', label: '开题评审' },
  { code: 'MIDTERM_SUBMIT', label: '中期检查' },
  { code: 'ADVISOR_REVIEW', label: '指导教师审阅' },
  { code: 'DEFENSE', label: '答辩评分' }
]

/** 渲染届别比例表、默认设置表单与评分窗口表单；保存成功后重新加载配置，返回空清理函数。 */
export default function render(root: HTMLElement): () => void {
  let config: DissertationConfig | null = null

  // ---- 页面骨架与表单 HTML ----
  root.innerHTML = `<div class="page-title"><h1>届别比例与评分窗口</h1><button class="btn ghost sm" type="button" data-refresh>刷新</button></div>
    <section class="card panel" style="margin-bottom:14px">
      <div class="panel-head"><h3>各届别分数比例</h3><span class="muted small">届别结束后自动锁定，无法再修改</span></div>
      <div data-cohorts><div class="empty">加载中…</div></div>
    </section>
    <div class="split">
      <section class="card panel">
        <div class="panel-head"><h3>默认比例与名额</h3></div>
        <form data-default-form>
          <div class="field row" style="gap:10px">
            <div class="field grow"><label>默认论文比例</label><input class="input" name="thesisWeight" type="number" min="0" max="1" step="0.01" /></div>
            <div class="field grow"><label>默认答辩比例</label><input class="input" name="defenseWeight" type="number" min="0" max="1" step="0.01" /></div>
            <div class="field grow"><label>默认考试比例</label><input class="input" name="examWeight" type="number" min="0" max="1" step="0.01" /></div>
          </div>
          <div class="field row" style="gap:10px">
            <div class="field grow"><label>默认指导名额</label><input class="input" name="advisorCapacity" type="number" min="1" max="1000" /></div>
            <div class="field grow"><label>默认答辩名额</label><input class="input" name="defenseCapacity" type="number" min="1" max="1000" /></div>
            <div class="field grow"><label>查重阈值（%）</label><input class="input" name="similarityThreshold" type="number" min="0" max="100" step="0.1" /></div>
          </div>
          <div class="error-box hidden" data-default-error></div>
          <button class="btn primary sm" type="submit">保存默认设置</button>
        </form>
      </section>
      <section class="card panel">
        <div class="panel-head"><h3>过程性评价评分窗口</h3></div>
        <form data-window-form>
          ${WINDOW_STAGES.map((s) => `<div class="field" style="margin-bottom:10px">
            <label>${esc(s.label)}</label>
            <div class="row" style="gap:8px">
              <input class="input grow" data-win-start="${esc(s.code)}" placeholder="开始：例如 2026-05-01 08:00:00" />
              <input class="input grow" data-win-end="${esc(s.code)}" placeholder="结束：例如 2026-05-30 18:00:00" />
            </div>
          </div>`).join('')}
          <div class="error-box hidden" data-window-error></div>
          <button class="btn primary sm" type="submit">保存评分窗口</button>
        </form>
      </section>
    </div>`

  const cohortsBox = qs<HTMLElement>(root, '[data-cohorts]')
  const defaultForm = qs<HTMLFormElement>(root, '[data-default-form]')
  const defaultError = qs<HTMLElement>(root, '[data-default-error]')
  const windowForm = qs<HTMLFormElement>(root, '[data-window-form]')
  const windowError = qs<HTMLElement>(root, '[data-window-error]')

  /** 按届别渲染分数比例行，缺失自定义比例时展示默认值；locked 的行禁用输入且无保存按钮。 */
  // ---- 届别比例与配置加载 ----
  function drawCohorts(): void {
    const cfg = config
    if (!cfg) return
    const rows = cfg.cohorts.map((cohort) => cfg.cohortWeights[String(cohort)] || {
      cohort,
      thesisWeight: cfg.thesisWeight,
      defenseWeight: cfg.defenseWeight,
      examWeight: cfg.examWeight,
      locked: false,
      lockReason: ''
    })
    cohortsBox.innerHTML = rows.length ? `<table class="table"><thead><tr>
      <th>届别</th><th>论文比例</th><th>答辩比例</th><th>考试比例</th><th>状态</th><th>操作</th>
    </tr></thead><tbody>${rows.map((row) => `<tr data-cohort-row="${esc(String(row.cohort))}">
      <td><strong>${esc(String(row.cohort))} 届</strong></td>
      <td><input class="input" style="width:90px" data-cw="thesis" data-cohort="${esc(String(row.cohort))}" value="${esc(String(row.thesisWeight))}" ${row.locked ? 'disabled' : ''} /></td>
      <td><input class="input" style="width:90px" data-cw="defense" data-cohort="${esc(String(row.cohort))}" value="${esc(String(row.defenseWeight))}" ${row.locked ? 'disabled' : ''} /></td>
      <td><input class="input" style="width:90px" data-cw="exam" data-cohort="${esc(String(row.cohort))}" value="${esc(String(row.examWeight))}" ${row.locked ? 'disabled' : ''} /></td>
      <td>${row.locked ? `<span class="badge">已锁定</span><div class="muted small">${esc(row.lockReason)}</div>` : '<span class="badge primary">可调整</span>'}</td>
      <td>${row.locked ? '<span class="muted small">只读</span>' : `<button class="btn primary sm" type="button" data-cw-save="${esc(String(row.cohort))}">保存</button>`}</td>
    </tr>`).join('')}</tbody></table>` : '<div class="empty">暂无届别数据</div>'
    cohortsBox.querySelectorAll<HTMLButtonElement>('[data-cw-save]').forEach((btn) => {
      btn.addEventListener('click', () => void saveCohort(Number(btn.dataset.cwSave || '0')))
    })
  }

  /** 拉取 /admin/dissertation/config 并回填届别比例、默认设置与四个评分窗口。 */
  async function load(): Promise<void> {
    try {
      config = await api<DissertationConfig>('/admin/dissertation/config')
      drawCohorts()
      const set = (name: string, value: string): void => {
        const el = defaultForm.querySelector<HTMLInputElement>(`[name="${name}"]`)
        if (el) el.value = value
      }
      set('thesisWeight', String(config.thesisWeight))
      set('defenseWeight', String(config.defenseWeight))
      set('examWeight', String(config.examWeight))
      set('advisorCapacity', String(config.advisorCapacity))
      set('defenseCapacity', String(config.defenseCapacity))
      set('similarityThreshold', String(config.similarityThreshold))
      for (const stage of WINDOW_STAGES) {
        const win = config.windows[stage.code]
        const start = windowForm.querySelector<HTMLInputElement>(`[data-win-start="${stage.code}"]`)
        const end = windowForm.querySelector<HTMLInputElement>(`[data-win-end="${stage.code}"]`)
        if (start) start.value = win?.startAt || ''
        if (end) end.value = win?.endAt || ''
      }
    } catch (err) {
      cohortsBox.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 读取指定届别的三项比例并提交 POST /admin/dissertation/cohort-weights，成功后重载。 */
  async function saveCohort(cohort: number): Promise<void> {
    const read = (kind: string): number => {
      const el = cohortsBox.querySelector<HTMLInputElement>(`[data-cw="${kind}"][data-cohort="${cohort}"]`)
      return Number(el?.value || 0)
    }
    try {
      await api('/admin/dissertation/cohort-weights', {
        method: 'POST',
        body: {
          cohort,
          thesisWeight: read('thesis'),
          defenseWeight: read('defense'),
          examWeight: read('exam')
        }
      })
      toastSuccess(`${cohort} 届分数比例已保存`)
      await load()
    } catch (err) {
      toastError(err)
    }
  }

  // 保存默认比例、指导/答辩名额与查重阈值；失败在表单内展示错误。
  // ---- 表单提交与刷新事件 ----
  defaultForm.addEventListener('submit', async (event) => {
    event.preventDefault()
    defaultError.classList.add('hidden')
    const data = new FormData(defaultForm)
    try {
      await api('/admin/dissertation/config', {
        method: 'PUT',
        body: {
          thesisWeight: Number(data.get('thesisWeight') || 0),
          defenseWeight: Number(data.get('defenseWeight') || 0),
          examWeight: Number(data.get('examWeight') || 0),
          advisorCapacity: Number(data.get('advisorCapacity') || 10),
          defenseCapacity: Number(data.get('defenseCapacity') || 10),
          similarityThreshold: Number(data.get('similarityThreshold') || 30)
        }
      })
      toastSuccess('默认设置已保存')
      await load()
    } catch (err) {
      defaultError.textContent = errorText(err)
      defaultError.classList.remove('hidden')
    }
  })

  // 起止时间均为空的阶段提交 null 以清除窗口，其余阶段整体 PUT 保存。
  windowForm.addEventListener('submit', async (event) => {
    event.preventDefault()
    windowError.classList.add('hidden')
    const windows: Record<string, { startAt: string; endAt: string } | null> = {}
    for (const stage of WINDOW_STAGES) {
      const start = windowForm.querySelector<HTMLInputElement>(`[data-win-start="${stage.code}"]`)?.value.trim() || ''
      const end = windowForm.querySelector<HTMLInputElement>(`[data-win-end="${stage.code}"]`)?.value.trim() || ''
      windows[stage.code] = start || end ? { startAt: start, endAt: end } : null
    }
    try {
      await api('/admin/dissertation/config', { method: 'PUT', body: { windows } })
      toastSuccess('评分窗口已保存')
      await load()
    } catch (err) {
      windowError.textContent = errorText(err)
      windowError.classList.remove('hidden')
    }
  })

  // 点击刷新重新拉取配置。
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  void load()
  return () => {}
}
