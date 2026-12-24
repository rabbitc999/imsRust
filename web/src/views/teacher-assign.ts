/** 师生分配（/#/teacher-assign）：按届别/院系/待分配筛选，支持逐生手动保存或按届别自动分配；指导与答辩老师不会是同一人。 */
import { api } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { esc, errorText, qs } from '../ui/dom'

// ---- 总览数据结构 ----
/** 教师名额与已用情况。 */
interface TeacherRow {
  id: string
  name: string
  teacherNo: string
  status: string
  advisorCapacity: number
  advisorUsed: number
  advisorRemaining: number
  advisorFull: boolean
  defenseCapacity: number
  defenseUsed: number
  defenseRemaining: number
  defenseFull: boolean
}

/** 学生当前分配、意向教师及异常标记。 */
interface StudentRow {
  studentId: string
  studentNo: string
  studentName: string
  status: string
  cohort: number
  departmentId: string
  departmentName: string
  paperId: string
  advisorTeacherId: string
  advisorTeacherName: string
  defenseTeacherId: string
  defenseTeacherName: string
  preferredTeacherId: string
  preferredTeacherName: string
  preferredFull: boolean
  advisorMissing: boolean
  defenseMissing: boolean
  sameTeacher: boolean
}

/** /admin/dissertation/assignments 的响应总览。 */
interface Overview {
  teachers: TeacherRow[]
  students: StudentRow[]
  defaultAdvisorCapacity: number
  defaultDefenseCapacity: number
  total: number
  unassigned: number
  preferredFull: number
}

/** 师生分配页布局：学生明细表需要更宽，教师名额表保持紧凑；窄屏改为上下排列。 */
const STYLE = `<style>
.ta-split { grid-template-columns: minmax(0, 1.7fr) minmax(260px, 0.8fr); }
.ta-table td:nth-child(4), .ta-table td:nth-child(5) { min-width: 210px; }
.ta-table .select { min-width: 200px; }
@media (max-width: 1120px) { .ta-split { grid-template-columns: minmax(0, 1fr); } }
</style>`

/** 渲染筛选栏、KPI、学生分配明细与教师名额；筛选或保存后重新拉取总览，返回空清理函数。 */
export default function render(root: HTMLElement): () => void {
  let data: Overview | null = null

  // ---- 页面骨架与筛选控件 ----
  root.innerHTML = `${STYLE}<div class="page-title"><h1>师生分配</h1>
    <div class="row" style="gap:8px">
      <select class="select" data-cohort><option value="">全部届别</option></select>
      <select class="select" data-dept><option value="">全部院系</option></select>
      <label class="check-line"><input type="checkbox" data-only-unassigned /> 仅看待分配</label>
      <button class="btn ghost sm" type="button" data-refresh>刷新</button>
    </div>
  </div>
  <div class="row" style="gap:12px;margin-bottom:14px">
    <div class="card card-pad" style="flex:1"><div class="muted small">学生总数</div><div class="kpi" data-total>0</div></div>
    <div class="card card-pad" style="flex:1"><div class="muted small">待分配</div><div class="kpi" data-unassigned>0</div></div>
    <div class="card card-pad" style="flex:1"><div class="muted small">意向教师满额</div><div class="kpi" data-preferred-full>0</div></div>
  </div>
  <div class="row" style="gap:8px;margin-bottom:12px">
    <select class="select" data-auto-cohort><option value="">选择自动分配届别</option></select>
    <label class="check-line"><input type="checkbox" data-overwrite /> 覆盖已有分配</label>
    <button class="btn primary sm" type="button" data-auto>自动分配</button>
    <span class="muted small">优先满足学生意向，指导老师与答辩老师不会是同一人</span>
  </div>
  <div class="split ta-split">
    <section class="card panel"><div class="panel-head"><h3>学生分配明细</h3><span class="muted small" data-list-count></span></div><div data-students><div class="empty">加载中…</div></div></section>
    <section class="card panel"><div class="panel-head"><h3>教师名额</h3><span class="muted small" data-teacher-count></span></div><div data-teachers></div></section>
  </div>`

  const cohortSel = qs<HTMLSelectElement>(root, '[data-cohort]')
  const deptSel = qs<HTMLSelectElement>(root, '[data-dept]')
  const onlyUnassigned = qs<HTMLInputElement>(root, '[data-only-unassigned]')
  const autoCohort = qs<HTMLSelectElement>(root, '[data-auto-cohort]')
  const studentsBox = qs<HTMLElement>(root, '[data-students]')
  const teachersBox = qs<HTMLElement>(root, '[data-teachers]')

  /** 构造下拉选项 HTML 并保留当前选中值，动态值均经 esc 转义。 */
  function options(items: Array<{ value: string; label: string }>, selected: string): string {
    return items.map((i) => `<option value="${esc(i.value)}" ${i.value === selected ? 'selected' : ''}>${esc(i.label)}</option>`).join('')
  }

  /** 生成教师选项，附带剩余指导与答辩名额以便分配时判断。 */
  function teacherOptions(selected: string): string {
    const list = (data?.teachers || []).map((t) => ({ value: t.id, label: `${t.name}（${t.teacherNo}，余指导 ${t.advisorRemaining} / 余答辩 ${t.defenseRemaining}）` }))
    return options(list, selected)
  }

  /** 用最新总览重绘筛选下拉、KPI、学生表与教师名额表，并绑定每行的保存按钮。 */
  function draw(): void {
    if (!data) return
    qs<HTMLElement>(root, '[data-total]').textContent = String(data.total)
    qs<HTMLElement>(root, '[data-unassigned]').textContent = String(data.unassigned)
    qs<HTMLElement>(root, '[data-preferred-full]').textContent = String(data.preferredFull)
    const cohorts = Array.from(new Set(data.students.map((s) => s.cohort))).sort((a, b) => b - a)
    const selectedCohort = cohortSel.value
    cohortSel.innerHTML = options([{ value: '', label: '全部届别' }, ...cohorts.map((c) => ({ value: String(c), label: `${c} 届` }))], selectedCohort)
    autoCohort.innerHTML = options([{ value: '', label: '选择自动分配届别' }, ...cohorts.map((c) => ({ value: String(c), label: `${c} 届` }))], autoCohort.value)
    const depts = Array.from(new Map(data.students.map((s) => [s.departmentId, s.departmentName])).entries())
      .filter(([id]) => id)
      .map(([id, name]) => ({ value: id, label: name }))
    deptSel.innerHTML = options([{ value: '', label: '全部院系' }, ...depts], deptSel.value)

    qs<HTMLElement>(root, '[data-list-count]').textContent = `共 ${data.students.length} 人`
    studentsBox.innerHTML = data.students.length ? `<table class="table ta-table"><thead><tr>
      <th>学号</th><th>姓名</th><th>届别/院系</th><th>指导老师</th><th>答辩老师</th><th>意向教师</th><th>操作</th>
    </tr></thead><tbody>${data.students.map((s) => `<tr>
      <td>${esc(s.studentNo)}</td>
      <td>${esc(s.studentName)}${s.sameTeacher ? '<div class="muted small">师生同人</div>' : ''}</td>
      <td>${esc(String(s.cohort))} / ${esc(s.departmentName)}</td>
      <td><select class="select" data-advisor="${esc(s.studentId)}">${teacherOptions(s.advisorTeacherId)}</select></td>
      <td><select class="select" data-defense="${esc(s.studentId)}">${teacherOptions(s.defenseTeacherId)}</select></td>
      <td>${esc(s.preferredTeacherName || '-')}${s.preferredFull ? '<div class="muted small">意向教师满额</div>' : ''}</td>
      <td><button class="btn primary sm" type="button" data-assign="${esc(s.studentId)}">保存</button></td>
    </tr>`).join('')}</tbody></table>` : '<div class="empty">当前筛选条件下没有学生</div>'
    studentsBox.querySelectorAll<HTMLButtonElement>('[data-assign]').forEach((btn) => {
      btn.addEventListener('click', () => void assignStudent(btn.dataset.assign || ''))
    })

    qs<HTMLElement>(root, '[data-teacher-count]').textContent = `共 ${data.teachers.length} 人`
    teachersBox.innerHTML = data.teachers.length ? `<table class="table"><thead><tr>
      <th>教师</th><th>状态</th><th>指导名额</th><th>答辩名额</th>
    </tr></thead><tbody>${data.teachers.map((t) => `<tr>
      <td><strong>${esc(t.name)}</strong><div class="muted small">${esc(t.teacherNo)}</div></td>
      <td>${esc(t.status)}</td>
      <td>${esc(String(t.advisorUsed))} / ${esc(String(t.advisorCapacity))}${t.advisorFull ? '（满）' : ''}</td>
      <td>${esc(String(t.defenseUsed))} / ${esc(String(t.defenseCapacity))}${t.defenseFull ? '（满）' : ''}</td>
    </tr>`).join('')}</tbody></table>` : '<div class="empty">暂无教师</div>'
  }

  /** 根据届别、院系与「仅看待分配」构造列表查询串。 */
  function query(): string {
    const params = new URLSearchParams()
    if (cohortSel.value) params.set('cohort', cohortSel.value)
    if (deptSel.value) params.set('departmentId', deptSel.value)
    if (onlyUnassigned.checked) params.set('onlyUnassigned', '1')
    const qsText = params.toString()
    return qsText ? '?' + qsText : ''
  }

  /** 拉取 /admin/dissertation/assignments 并重绘；失败在学生列表显示错误。 */
  async function load(): Promise<void> {
    try {
      data = await api<Overview>('/admin/dissertation/assignments' + query())
      draw()
    } catch (err) {
      studentsBox.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 读取该生指导与答辩下拉的当前值并提交保存，成功后 toast 并重载，失败 toastError。 */
  async function assignStudent(studentId: string): Promise<void> {
    const advisor = studentsBox.querySelector<HTMLSelectElement>(`[data-advisor="${studentId}"]`)?.value || ''
    const defense = studentsBox.querySelector<HTMLSelectElement>(`[data-defense="${studentId}"]`)?.value || ''
    try {
      await api('/admin/dissertation/assign', {
        method: 'POST',
        body: { studentId, advisorTeacherId: advisor, defenseTeacherId: defense }
      })
      toastSuccess('分配已保存')
      await load()
    } catch (err) {
      toastError(err)
    }
  }

  // 筛选条件变化时重新拉取分配总览。
  // ---- 筛选、手动与自动分配事件 ----
  cohortSel.addEventListener('change', () => void load())
  deptSel.addEventListener('change', () => void load())
  onlyUnassigned.addEventListener('change', () => void load())
  // 点击自动分配前须选择届别；按当前院系与「覆盖已有分配」提交 AUTO 模式，成功后提示处理人数并重载。
  qs<HTMLButtonElement>(root, '[data-auto]').addEventListener('click', async () => {
    if (!autoCohort.value) {
      toastError(new Error('请先选择要自动分配的届别'))
      return
    }
    try {
      const result = await api<{ assigned?: number }>('/admin/dissertation/assign', {
        method: 'POST',
        body: {
          mode: 'AUTO',
          cohort: Number(autoCohort.value),
          departmentId: deptSel.value,
          overwrite: qs<HTMLInputElement>(root, '[data-overwrite]').checked
        }
      })
      toastSuccess(`自动分配完成，处理 ${result.assigned ?? 0} 人`)
      await load()
    } catch (err) {
      toastError(err)
    }
  })
  // 点击刷新重新拉取当前筛选下的分配数据。
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  // ---- 初始加载 ----
  void load()
  return () => {}
}
