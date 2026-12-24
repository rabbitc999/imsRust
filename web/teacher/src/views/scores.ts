/** 教师端成绩表页（#/scores）：按届别、院系或关键词筛选所带学生成绩，支持导出 Excel、导出 Word 与打印成绩表。 */
import { api, downloadFile, toList } from '../api/http'
import { errorText, esc, qs, toast } from '../ui/dom'

/** 成绩表行数据。 */
interface ScoreRow {
  studentNo: string
  studentName: string
  cohort: string
  departmentName: string
  className: string
  title: string
  thesisScore: string
  defenseScore: string
  examScore: string
  comprehensiveScore: string
  grade: string
}

const HEADERS = ['学号', '姓名', '届别', '院系', '班级', '论文题目', '论文分', '答辩分', '考试分', '总评', '等级']

/** 渲染筛选行、导出按钮与成绩表格；打印时页面样式只保留表格与标题。 */
export default function render(root: HTMLElement): void {
  root.innerHTML = `<div class="page-title"><h1>成绩表</h1>
    <div class="row" style="gap:8px">
      <button class="btn primary sm" type="button" data-export="xlsx">导出 Excel</button>
      <button class="btn sm" type="button" data-export="docx">导出 Word</button>
      <button class="btn sm" type="button" data-print>打印成绩表</button>
    </div>
  </div>
  <section class="card panel card-pad" style="margin-bottom:14px">
    <div class="row" style="gap:8px">
      <select class="select" data-cohort style="width:130px"><option value="">全部届别</option></select>
      <select class="select" data-dept style="width:180px"><option value="">全部院系</option></select>
      <input class="input" data-keyword placeholder="搜索姓名、学号或题目" style="width:240px" />
      <button class="btn sm" type="button" data-query>查询</button>
    </div>
  </section>
  <section class="card panel print-area">
    <div class="panel-head"><h3 data-heading>学生成绩表</h3><span class="muted small" data-count></span></div>
    <div data-rows><div class="empty">加载中…</div></div>
  </section>`

  const cohort = qs<HTMLSelectElement>(root, '[data-cohort]')
  const dept = qs<HTMLSelectElement>(root, '[data-dept]')
  const keyword = qs<HTMLInputElement>(root, '[data-keyword]')

  /** 组装当前筛选条件为查询串。 */
  function query(): string {
    const params = new URLSearchParams()
    if (cohort.value) params.set('cohort', cohort.value)
    if (dept.value) params.set('departmentId', dept.value)
    if (keyword.value.trim()) params.set('keyword', keyword.value.trim())
    const text = params.toString()
    return text ? '?' + text : ''
  }

  /** 按当前筛选条件拉取成绩行并绘制表格。 */
  async function load(): Promise<void> {
    try {
      const payload = await api<{ rows: ScoreRow[] }>('/teacher/scores/rows' + query())
      const rows = payload.rows || []
      qs<HTMLElement>(root, '[data-count]').textContent = `共 ${rows.length} 条记录`
      qs<HTMLElement>(root, '[data-rows]').innerHTML = rows.length
        ? '<div class="table-wrap"><table class="data score-table"><thead><tr>'
          + HEADERS.map((h) => `<th>${esc(h)}</th>`).join('')
          + '</tr></thead><tbody>'
          + rows.map((r) => `<tr>${[
            r.studentNo, r.studentName, r.cohort, r.departmentName, r.className, r.title,
            r.thesisScore, r.defenseScore, r.examScore, r.comprehensiveScore, r.grade
          ].map((v) => `<td>${esc(String(v ?? ''))}</td>`).join('')}</tr>`).join('')
          + '</tbody></table></div>'
        : '<div class="empty">暂无符合条件的成绩记录</div>'
    } catch (error) {
      qs<HTMLElement>(root, '[data-rows]').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
    }
  }

  /** 从论文列表提取届别与院系筛选项，避免重复输入。 */
  async function loadOptions(): Promise<void> {
    try {
      const payload = await api<unknown>('/teacher/papers')
      const rows = toList<Record<string, unknown>>(payload)
      const cohorts = new Set<string>()
      const depts = new Map<string, string>()
      for (const row of rows) {
        if (row.cohort) cohorts.add(String(row.cohort))
        const id = String(row.departmentId || '')
        if (id) depts.set(id, String(row.departmentName || id))
      }
      cohort.innerHTML = '<option value="">全部届别</option>'
        + Array.from(cohorts).sort().reverse().map((c) => `<option value="${esc(c)}">${esc(c)} 届</option>`).join('')
      dept.innerHTML = '<option value="">全部院系</option>'
        + Array.from(depts.entries()).map(([id, name]) => `<option value="${esc(id)}">${esc(name)}</option>`).join('')
    } catch {
      // 筛选项加载失败时仍可直接使用关键词查询。
    }
  }

  // ---- 导出、打印与查询事件 ----
  root.querySelectorAll<HTMLButtonElement>('[data-export]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const format = btn.dataset.export === 'docx' ? 'docx' : 'xlsx'
      const base = query()
      try {
        await downloadFile('/teacher/scores/export?format=' + format + (base ? '&' + base.slice(1) : ''), '学生成绩表.' + format)
        toast('成绩表已导出', 'success')
      } catch (error) {
        toast(errorText(error), 'error')
      }
    })
  })
  qs<HTMLButtonElement>(root, '[data-print]').addEventListener('click', () => window.print())
  qs<HTMLButtonElement>(root, '[data-query]').addEventListener('click', () => void load())
  keyword.addEventListener('keydown', (event) => {
    if (event.key === 'Enter') void load()
  })

  void (async () => {
    await loadOptions()
    await load()
  })()
}
