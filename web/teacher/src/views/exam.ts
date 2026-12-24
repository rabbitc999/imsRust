/** 教师端出题与试卷页（#/exam）：创建/编辑试卷与试题、分享给其他教师并管理分享名单；仅试卷所有者可删除与分享，canEdit 控制编辑权限，补考试卷只能关联非补考原卷，比例合计超限时后端返回 ratioWarning 提示。 */
import { api } from '../api/http'
import { esc, errorText, qs, toast } from '../ui/dom'

// ---- 数据接口类型 ----
/** 试卷列表行，包含权限标记 canEdit/isOwner 与作答统计。 */
interface TeacherPaper {
  id: string
  title: string
  description: string
  totalScore: string | number
  passScore: string | number
  enabled: boolean
  ownerTeacherId: string
  ownerTeacherName: string
  audience: string
  showAnswerAfterSubmit: boolean
  useForFinalScore: boolean
  examMode: string
  targetStudentId: string
  timeLimitMinutes: number
  startAt: string
  endAt: string
  scoreRatio: string | number
  retakeOfPaperId: string
  retakeRatio: string | number
  questionCount: number
  attemptCount: number
  avgScore: string | number
  shareCount: number
  canEdit: boolean
  isOwner: boolean
}

/** 试题选项，isCorrect 标记是否为正确答案。 */
interface ExamOption {
  id: string
  label: string
  isCorrect: boolean
}

/** 试题定义；TEXT 题型使用 standardAnswer，选择题使用 options。 */
interface ExamQuestion {
  id: string
  title: string
  kind: 'SINGLE' | 'MULTI' | 'TEXT'
  score: string | number
  sortNo: number
  standardAnswer: string
  options: ExamOption[]
}

/** 试卷分享记录，canEdit 决定被分享者能否共同编辑。 */
interface ShareRow {
  teacherId: string
  teacherName: string
  canEdit: boolean
}

/** 可供分享的教师基本信息。 */
interface TeacherInfo {
  id: string
  name: string
  account: string
}

/** 新增/编辑试题时正在编辑的选项草稿。 */
interface DraftOption {
  label: string
  isCorrect: boolean
}

const KIND_LABEL: Record<string, string> = { SINGLE: '单选', MULTI: '多选', TEXT: '主观题' }

// ---- 视图实现：试卷管理、试题草稿与分享名单 ----
/** 渲染出题与试卷页面；左侧选卷，右侧按权限展示试题编辑、试卷设置与分享区域，返回清理函数供路由切页调用。 */
export default function render(root: HTMLElement): () => void {
  // 视图状态：缓存试卷、试题、分享与教师列表及当前选中试卷。
  let papers: TeacherPaper[] = []
  let questions: ExamQuestion[] = []
  let shares: ShareRow[] = []
  let teachers: TeacherInfo[] = []
  let selectedId = ''
  let draftOptions: DraftOption[] = [{ label: '', isCorrect: true }, { label: '', isCorrect: false }]

  // 页面骨架：试卷列表、试卷表单与详情容器。
  root.innerHTML = `<div class="page-title"><h1>出题与试卷</h1><button class="btn ghost sm" type="button" data-refresh>刷新</button></div>
    <div class="error-box hidden" data-ratio-warning></div>
    <div class="split">
      <section class="card panel">
        <div class="panel-head"><h3>我的试卷</h3><button class="btn primary sm" type="button" data-new-paper>新建试卷</button></div>
        <div data-list><div class="empty">加载中…</div></div>
      </section>
      <section class="card panel">
        <form data-paper-form class="hidden" style="margin-bottom:14px">
          <div class="panel-head"><h3 data-paper-title>新建试卷</h3><button class="btn ghost sm" type="button" data-cancel-paper>收起</button></div>
          <div class="field"><label>试卷名称</label><input class="input" name="title" maxlength="255" placeholder="例如：远程答辩综合测验" /></div>
          <div class="field"><label>试卷说明</label><input class="input" name="description" maxlength="255" placeholder="例如：允许空答，限时完成" /></div>
          <div class="row" style="gap:10px">
            <div class="field grow"><label>及格线</label><input class="input" name="passScore" type="number" min="0" max="100" step="0.1" value="60" /></div>
            <div class="field grow"><label>限时（分钟，0 不限）</label><input class="input" name="timeLimitMinutes" type="number" min="0" max="600" value="0" /></div>
            <div class="field grow"><label>占分数比例（0~100）</label><input class="input" name="scoreRatio" type="number" min="0" max="100" step="0.1" value="100" /></div>
          </div>
          <div class="row" style="gap:10px">
            <div class="field grow"><label>补考原试卷（可空）</label><select class="select" name="retakeOfPaperId"><option value="">不是补考试卷</option></select></div>
            <div class="field grow"><label>补考折算比例（0~1，默认 1）</label><input class="input" name="retakeRatio" type="number" min="0" max="1" step="0.05" value="1" /></div>
          </div>
          <div class="row" style="gap:10px">
            <div class="field grow"><label>作答范围</label><select class="select" name="audience"><option value="ADVISED">所带学生</option><option value="ALL">全部学生</option></select></div>
            <div class="field grow"><label>试卷用途</label><select class="select" name="examMode"><option value="NORMAL">普通测验</option><option value="REMOTE_DEFENSE">远程答辩</option></select></div>
          </div>
          <div class="field hidden" data-target-area><label>远程答辩指定学生编号</label><input class="input" name="targetStudentId" maxlength="255" placeholder="填写学生档案编号" /></div>
          <div class="row" style="gap:10px">
            <div class="field grow"><label>开放开始时间（可空）</label><input class="input" name="startAt" placeholder="例如：2026-05-01 08:00:00" /></div>
            <div class="field grow"><label>开放截止时间（可空）</label><input class="input" name="endAt" placeholder="例如：2026-05-30 18:00:00" /></div>
          </div>
          <div class="field row" style="gap:14px">
            <label class="check-line"><input type="checkbox" name="enabled" checked /> 开放作答</label>
            <label class="check-line"><input type="checkbox" name="showAnswerAfterSubmit" /> 交卷后展示答案</label>
            <label class="check-line"><input type="checkbox" name="useForFinalScore" /> 用于最终评分标注</label>
          </div>
          <div class="error-box hidden" data-paper-error></div>
          <button class="btn primary sm" type="submit">保存试卷</button>
        </form>
        <div data-detail><div class="empty">请选择左侧试卷</div></div>
      </section>
    </div>`

  const list = qs<HTMLElement>(root, '[data-list]')
  const detail = qs<HTMLElement>(root, '[data-detail]')
  const paperForm = qs<HTMLFormElement>(root, '[data-paper-form]')
  const paperError = qs<HTMLElement>(root, '[data-paper-error]')
  const targetArea = qs<HTMLElement>(root, '[data-target-area]')
  const examMode = qs<HTMLSelectElement>(paperForm, '[name="examMode"]')

  // ---- 试卷新建 / 编辑表单 ----
  /** 展开试卷表单并回填已有配置；补考原卷候选中排除自身与其他补考试卷，避免形成嵌套补考链。 */
  function showPaperForm(id: string): void {
    paperForm.dataset.editId = id
    paperForm.classList.remove('hidden')
    paperError.classList.add('hidden')
    qs<HTMLElement>(root, '[data-paper-title]').textContent = id ? '编辑试卷' : '新建试卷'
    const paper = papers.find((p) => p.id === id)
    // 按字段名回填输入值的辅助函数。
    const set = (name: string, value: string): void => {
      const el = paperForm.querySelector<HTMLInputElement | HTMLSelectElement>(`[name="${name}"]`)
      if (el) el.value = value
    }
    // 按字段名回填复选框状态的辅助函数。
    const check = (name: string, value: boolean): void => {
      const el = paperForm.querySelector<HTMLInputElement>(`[name="${name}"]`)
      if (el) el.checked = value
    }
    set('title', paper?.title || '')
    set('description', paper?.description || '')
    set('passScore', paper ? String(paper.passScore) : '60')
    set('timeLimitMinutes', paper ? String(paper.timeLimitMinutes) : '0')
    set('audience', paper?.audience || 'ADVISED')
    set('examMode', paper?.examMode || 'NORMAL')
    set('targetStudentId', paper?.targetStudentId || '')
    set('startAt', paper?.startAt || '')
    set('endAt', paper?.endAt || '')
    set('scoreRatio', paper ? String(paper.scoreRatio) : '100')
    set('retakeRatio', paper ? String(paper.retakeRatio) : '1')
    const retakeSel = paperForm.querySelector<HTMLSelectElement>('[name="retakeOfPaperId"]')
    if (retakeSel) {
      retakeSel.innerHTML = '<option value="">不是补考试卷</option>' + papers
        .filter((p) => p.id !== id && !p.retakeOfPaperId)
        .map((p) => `<option value="${esc(p.id)}">${esc(p.title)}</option>`).join('')
      retakeSel.value = paper?.retakeOfPaperId || ''
    }
    check('enabled', paper ? paper.enabled : true)
    check('showAnswerAfterSubmit', paper ? paper.showAnswerAfterSubmit : false)
    check('useForFinalScore', paper ? paper.useForFinalScore : false)
    // 仅远程答辩模式展示指定学生编号输入框。
    targetArea.classList.toggle('hidden', examMode.value !== 'REMOTE_DEFENSE')
  }

  // ---- 试卷列表绘制 ----
  /** 渲染试卷标题、题量、作答数、限时、占比与分享数，并标记「我出题」或「分享给我」；点击卡片切换当前试卷。 */
  function drawList(): void {
    if (!papers.length) {
      list.innerHTML = '<div class="empty">暂无试卷，点击上方按钮新建</div>'
      return
    }
    list.innerHTML = papers.map((p) => `<div class="card card-pad" style="margin-bottom:10px;cursor:pointer" data-select="${esc(p.id)}">
      <div class="row" style="justify-content:space-between;align-items:center">
        <strong>${esc(p.title)}</strong>
        <span class="badge ${selectedId === p.id ? 'primary' : ''}">${p.isOwner ? '我出题' : '分享给我'}</span>
      </div>
      <div class="muted small" style="margin-top:6px">${esc(String(p.questionCount))} 题 · ${esc(String(p.attemptCount))} 份作答 · ${p.showAnswerAfterSubmit ? '交卷后可看答案' : '交卷后隐藏答案'}</div>
      <div class="muted small" style="margin-top:4px">${p.useForFinalScore ? '用于最终评分标注' : '不计入最终标注'}${p.timeLimitMinutes > 0 ? ` · 限时 ${esc(String(p.timeLimitMinutes))} 分钟` : ''} · 占比 ${esc(String(p.scoreRatio ?? 100))}%${p.retakeOfPaperId ? ` · 补考折算 ${esc(String(p.retakeRatio ?? 1))}` : ''} · 分享 ${esc(String(p.shareCount))} 人</div>
    </div>`).join('')
    // 为每张试卷卡片绑定选中事件。
    list.querySelectorAll<HTMLElement>('[data-select]').forEach((el) => {
      el.addEventListener('click', () => {
        selectedId = el.dataset.select || ''
        drawList()
        void loadDetail()
      })
    })
  }

  // ---- 试题选项草稿绘制 ----
  /** 根据当前题型渲染选项编辑区：主观题隐藏选项并显示参考答案；选择题最多 20 个选项，实时同步标签与正确答案勾选。 */
  function drawOptionInputs(): void {
    const area = detail.querySelector<HTMLElement>('[data-draft-options]')
    const answerArea = detail.querySelector<HTMLElement>('[data-draft-answer]')
    const kind = detail.querySelector<HTMLSelectElement>('[data-question-form] [name="kind"]')?.value || 'SINGLE'
    if (answerArea) answerArea.classList.toggle('hidden', kind !== 'TEXT')
    if (!area) return
    if (kind === 'TEXT') {
      area.innerHTML = ''
      return
    }
    area.innerHTML = `<div class="field"><label>选项与正确答案</label>
      ${draftOptions.map((opt, index) => `<div class="row" style="margin-bottom:8px">
        <label class="check-line"><input type="checkbox" data-opt-ok="${index}" ${opt.isCorrect ? 'checked' : ''} /></label>
        <input class="input grow" data-opt-label="${index}" maxlength="255" placeholder="选项内容" value="${esc(opt.label)}" />
        <button class="btn ghost sm" type="button" data-opt-del="${index}">删除</button>
      </div>`).join('')}
      <button class="btn ghost sm" type="button" data-opt-add>添加选项</button>
    </div>`
    // 选项文本与正确答案变动同步回 draftOptions。
    area.querySelectorAll<HTMLInputElement>('[data-opt-label]').forEach((el) => {
      el.addEventListener('input', () => {
        const i = Number(el.dataset.optLabel || '0')
        if (draftOptions[i]) draftOptions[i].label = el.value
      })
    })
    area.querySelectorAll<HTMLInputElement>('[data-opt-ok]').forEach((el) => {
      el.addEventListener('change', () => {
        const i = Number(el.dataset.optOk || '0')
        if (draftOptions[i]) draftOptions[i].isCorrect = el.checked
      })
    })
    // 删除选项并重绘，保留剩余草稿。
    area.querySelectorAll<HTMLButtonElement>('[data-opt-del]').forEach((el) => {
      el.addEventListener('click', () => {
        const i = Number(el.dataset.optDel || '0')
        draftOptions = draftOptions.filter((_, idx) => idx !== i)
        drawOptionInputs()
      })
    })
    // 添加空白选项，上限 20 个。
    area.querySelector<HTMLButtonElement>('[data-opt-add]')?.addEventListener('click', () => {
      if (draftOptions.length >= 20) return
      draftOptions.push({ label: '', isCorrect: false })
      drawOptionInputs()
    })
  }

  // ---- 试卷详情、试题表单与分享区 ----
  /** 按 canEdit / isOwner 渲染编辑试题表单与分享控件；试题表单提交时校验选择题至少两个选项、全部填写且至少勾选一个正确答案，保存成功后清空草稿并刷新试题。 */
  function drawDetail(): void {
    const paper = papers.find((p) => p.id === selectedId)
    if (!paper) {
      detail.innerHTML = '<div class="empty">请选择左侧试卷</div>'
      return
    }
    detail.innerHTML = `<div class="row" style="justify-content:space-between;align-items:center;margin-bottom:10px">
      <div><strong>${esc(paper.title)}</strong><div class="muted small">总分 ${esc(String(paper.totalScore))} · 及格线 ${esc(String(paper.passScore))} · ${paper.canEdit ? '可编辑' : '仅查看'}</div></div>
      <div class="row" style="gap:8px">
        <button class="btn ghost sm" type="button" data-edit-paper ${paper.canEdit ? '' : 'disabled'}>编辑试卷</button>
        <button class="btn ghost sm" type="button" data-del-paper ${paper.isOwner ? '' : 'disabled'}>删除试卷</button>
      </div>
    </div>
    <div class="panel-head"><h3>试题</h3><button class="btn ghost sm" type="button" data-refresh-q>刷新试题</button></div>
    <div data-q-list><div class="empty">加载中…</div></div>
    ${paper.canEdit ? `<div class="panel-head" style="margin-top:12px"><h3 data-q-form-title>新增试题</h3></div>
    <form data-question-form>
      <div class="field"><label>题干</label><input class="input" name="title" maxlength="255" placeholder="例如：论文选题应遵循什么原则？" /></div>
      <div class="row" style="gap:10px">
        <div class="field grow"><label>题型</label><select class="select" name="kind"><option value="SINGLE">单选</option><option value="MULTI">多选</option><option value="TEXT">主观题</option></select></div>
        <div class="field grow"><label>分值</label><input class="input" name="score" type="number" min="0.1" max="100" step="0.1" value="10" /></div>
        <div class="field grow"><label>排序号</label><input class="input" name="sortNo" type="number" min="0" max="100000" value="0" /></div>
      </div>
      <div data-draft-options></div>
      <div class="field hidden" data-draft-answer><label>参考答案</label><input class="input" name="standardAnswer" maxlength="255" /></div>
      <div class="error-box hidden" data-q-error></div>
      <div class="row"><button class="btn primary sm" type="submit">保存试题</button><button class="btn ghost sm" type="button" data-q-reset>清空重填</button></div>
    </form>` : '<div class="muted small">该试卷由其他老师共享，仅可查看。</div>'}
    ${paper.isOwner ? `<div class="panel-head" style="margin-top:14px"><h3>分享给其他老师</h3></div>
    <div class="row" style="gap:8px;margin-bottom:8px">
      <select class="select grow" data-share-teacher><option value="">选择教师</option></select>
      <label class="check-line"><input type="checkbox" data-share-edit /> 允许共同编辑</label>
      <button class="btn primary sm" type="button" data-do-share>分享</button>
    </div>
    <div data-shares></div>` : ''}`

    // ---- 详情按钮与试题表单事件 ----
    detail.querySelector<HTMLButtonElement>('[data-edit-paper]')?.addEventListener('click', () => showPaperForm(paper.id))
    detail.querySelector<HTMLButtonElement>('[data-del-paper]')?.addEventListener('click', () => void deletePaper(paper.id))
    detail.querySelector<HTMLButtonElement>('[data-refresh-q]')?.addEventListener('click', () => void loadQuestions())
    const qForm = detail.querySelector<HTMLFormElement>('[data-question-form]')
    if (qForm) {
      const qError = qs<HTMLElement>(detail, '[data-q-error]')
      // 切换题型时重绘选项与参考答案区域。
      qs<HTMLSelectElement>(qForm, '[name="kind"]').addEventListener('change', drawOptionInputs)
      // 清空重填：退出编辑态并重置选项草稿。
      qs<HTMLButtonElement>(detail, '[data-q-reset]').addEventListener('click', () => {
        qForm.dataset.editId = ''
        qs<HTMLElement>(detail, '[data-q-form-title]').textContent = '新增试题'
        qForm.reset()
        qError.classList.add('hidden')
        draftOptions = [{ label: '', isCorrect: true }, { label: '', isCorrect: false }]
        drawOptionInputs()
      })
      // 保存试题：选择题校验选项数与正确答案，主观题仅提交 standardAnswer。
      qForm.addEventListener('submit', async (event) => {
        event.preventDefault()
        qError.classList.add('hidden')
        const data = new FormData(qForm)
        const kind = String(data.get('kind') || 'SINGLE')
        const options = kind === 'TEXT' ? [] : draftOptions.map((o) => ({ label: o.label.trim(), isCorrect: o.isCorrect }))
        if (kind !== 'TEXT' && (options.length < 2 || options.some((o) => !o.label) || !options.some((o) => o.isCorrect))) {
          qError.textContent = '选择题至少两个选项，全部填写内容并至少勾选一个正确答案'
          qError.classList.remove('hidden')
          return
        }
        const id = qForm.dataset.editId || ''
        try {
          await api(id ? '/teacher/exam/questions/' + encodeURIComponent(id) : '/teacher/exam/questions', {
            method: id ? 'PUT' : 'POST',
            body: {
              id,
              paperId: paper.id,
              title: String(data.get('title') || '').trim(),
              kind,
              score: Number(data.get('score') || 0),
              sortNo: Number(data.get('sortNo') || 0),
              enabled: true,
              standardAnswer: kind === 'TEXT' ? String(data.get('standardAnswer') || '').trim() : '',
              options
            }
          })
          toast('试题已保存', 'success')
          qForm.dataset.editId = ''
          qs<HTMLElement>(detail, '[data-q-form-title]').textContent = '新增试题'
          qForm.reset()
          draftOptions = [{ label: '', isCorrect: true }, { label: '', isCorrect: false }]
          drawOptionInputs()
          await loadQuestions()
        } catch (err) {
          qError.textContent = errorText(err)
          qError.classList.remove('hidden')
        }
      })
      drawOptionInputs()
    }
    // ---- 分享教师下拉框 ----
    const shareSel = detail.querySelector<HTMLSelectElement>('[data-share-teacher]')
    if (shareSel) {
      shareSel.innerHTML = '<option value="">选择教师</option>' + teachers
        .filter((t) => !shares.some((s) => s.teacherId === t.id))
        .map((t) => `<option value="${esc(t.id)}">${esc(t.name)}（${esc(t.account)}）</option>`).join('')
      detail.querySelector<HTMLButtonElement>('[data-do-share]')?.addEventListener('click', () => void sharePaper(paper.id))
    }
    drawShares()
  }

  // ---- 分享名单绘制与撤销 ----
  /** 展示已分享教师及共同编辑权限，只有试卷所有者可见；绑定逐行撤销分享按钮。 */
  function drawShares(): void {
    const box = detail.querySelector<HTMLElement>('[data-shares]')
    if (!box) return
    box.innerHTML = shares.length ? `<table class="data"><thead><tr><th>教师</th><th>共同编辑</th><th>操作</th></tr></thead><tbody>
      ${shares.map((s) => `<tr><td>${esc(s.teacherName)}</td><td>${s.canEdit ? '允许' : '只读'}</td>
        <td><button class="btn ghost sm" type="button" data-unshare="${esc(s.teacherId)}">撤销</button></td></tr>`).join('')}
    </tbody></table>` : '<div class="empty">尚未分享给其他老师</div>'
    box.querySelectorAll<HTMLButtonElement>('[data-unshare]').forEach((btn) => {
      btn.addEventListener('click', () => void unsharePaper(selectedId, btn.dataset.unshare || ''))
    })
  }

  // ---- 试题列表绘制与编辑回填 ----
  /** 展示试题题型、分值、选项或参考答案，绑定编辑（回填表单与选项草稿）和删除按钮。 */
  function drawQuestions(): void {
    const box = detail.querySelector<HTMLElement>('[data-q-list]')
    if (!box) return
    box.innerHTML = questions.length ? questions.map((q) => `<div class="card card-pad" style="margin-bottom:8px">
      <div class="row" style="justify-content:space-between;align-items:center"><strong>${esc(q.title)}</strong><span class="badge">${esc(KIND_LABEL[q.kind] || q.kind)} · ${esc(String(q.score))} 分</span></div>
      <div class="muted small" style="margin-top:6px">${q.options.length
        ? q.options.map((o) => `${esc(o.label)}${o.isCorrect ? '（正确）' : ''}`).join(' · ')
        : `参考答案：${esc(q.standardAnswer || '未填写')}`}</div>
      <div class="row" style="margin-top:8px;gap:8px">
        <button class="btn ghost sm" type="button" data-edit-q="${esc(q.id)}">编辑</button>
        <button class="btn ghost sm" type="button" data-del-q="${esc(q.id)}">删除</button>
      </div>
    </div>`).join('') : '<div class="empty">暂无试题</div>'
    box.querySelectorAll<HTMLButtonElement>('[data-edit-q]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const q = questions.find((item) => item.id === btn.dataset.editQ)
        const qForm = detail.querySelector<HTMLFormElement>('[data-question-form]')
        if (!q || !qForm) return
        qForm.dataset.editId = q.id
        // 按字段名回填试题表单输入值。
        const set = (name: string, value: string): void => {
          const el = qForm.querySelector<HTMLInputElement | HTMLSelectElement>(`[name="${name}"]`)
          if (el) el.value = value
        }
        set('title', q.title)
        set('kind', q.kind)
        set('score', String(q.score))
        set('sortNo', String(q.sortNo))
        set('standardAnswer', q.standardAnswer)
        draftOptions = q.options.length
          ? q.options.map((o) => ({ label: o.label, isCorrect: o.isCorrect }))
          : [{ label: '', isCorrect: true }, { label: '', isCorrect: false }]
        const title = detail.querySelector<HTMLElement>('[data-q-form-title]')
        if (title) title.textContent = '编辑试题'
        drawOptionInputs()
      })
    })
    box.querySelectorAll<HTMLButtonElement>('[data-del-q]').forEach((btn) => {
      btn.addEventListener('click', () => void deleteQuestion(btn.dataset.delQ || ''))
    })
  }

  // ---- 数据加载与增删改操作 ----
  /** 并行拉取试卷与教师列表，展示后端返回的比例告警，选中试卷无效时回落到第一份并加载详情。 */
  async function load(): Promise<void> {
    try {
      const [paperData, teacherData] = await Promise.all([
        api<{ papers: TeacherPaper[]; totalRatio?: string | number; ratioWarning?: string }>('/teacher/exam/papers'),
        api<{ teachers: TeacherInfo[] }>('/teacher/exam/teachers')
      ])
      papers = paperData.papers || []
      teachers = teacherData.teachers || []
      const warningBox = root.querySelector<HTMLElement>('[data-ratio-warning]')
      if (warningBox) {
        warningBox.textContent = paperData.ratioWarning || ''
        warningBox.classList.toggle('hidden', !paperData.ratioWarning)
      }
      if (!papers.some((p) => p.id === selectedId)) selectedId = papers[0]?.id || ''
      drawList()
      if (selectedId) await loadDetail()
      else drawDetail()
    } catch (err) {
      list.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 并行加载当前试卷的试题与分享名单；分享接口失败时按空名单处理，不阻断试题展示。 */
  async function loadDetail(): Promise<void> {
    drawDetail()
    if (!selectedId) return
    try {
      const [qData, sData] = await Promise.all([
        api<{ questions: ExamQuestion[] }>('/teacher/exam/papers/' + encodeURIComponent(selectedId) + '/questions'),
        api<{ shares: ShareRow[] }>('/teacher/exam/papers/' + encodeURIComponent(selectedId) + '/shares').catch(() => ({ shares: [] }))
      ])
      questions = qData.questions || []
      shares = sData.shares || []
      drawQuestions()
      drawShares()
    } catch (err) {
      const box = detail.querySelector<HTMLElement>('[data-q-list]')
      if (box) box.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 删除试卷后清空选中态并隐藏表单，重新加载列表。 */
  async function deletePaper(id: string): Promise<void> {
    try {
      await api('/teacher/exam/papers/' + encodeURIComponent(id), { method: 'DELETE' })
      toast('试卷已删除', 'success')
      selectedId = ''
      paperForm.classList.add('hidden')
      await load()
    } catch (err) {
      toast(errorText(err), 'error')
    }
  }

  /** 单独刷新当前试卷的试题列表，用于保存或删除试题后同步界面。 */
  async function loadQuestions(): Promise<void> {
    if (!selectedId) return
    try {
      const qData = await api<{ questions: ExamQuestion[] }>('/teacher/exam/papers/' + encodeURIComponent(selectedId) + '/questions')
      questions = qData.questions || []
      drawQuestions()
    } catch (err) {
      const box = detail.querySelector<HTMLElement>('[data-q-list]')
      if (box) box.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 删除单道试题并刷新试题列表。 */
  async function deleteQuestion(id: string): Promise<void> {
    try {
      await api('/teacher/exam/questions/' + encodeURIComponent(id), { method: 'DELETE' })
      toast('试题已删除', 'success')
      await loadQuestions()
    } catch (err) {
      toast(errorText(err), 'error')
    }
  }

  /** 将所选教师加入分享名单，可授予共同编辑权限；未选择教师时仅提示不发送请求。 */
  async function sharePaper(paperId: string): Promise<void> {
    const teacherId = detail.querySelector<HTMLSelectElement>('[data-share-teacher]')?.value || ''
    const canEdit = detail.querySelector<HTMLInputElement>('[data-share-edit]')?.checked || false
    if (!teacherId) {
      toast('请选择要分享的教师', 'error')
      return
    }
    try {
      await api('/teacher/exam/papers/' + encodeURIComponent(paperId) + '/shares', {
        method: 'POST',
        body: { teacherId, canEdit }
      })
      toast('试卷已分享', 'success')
      await loadDetail()
    } catch (err) {
      toast(errorText(err), 'error')
    }
  }

  /** 撤销指定教师对该试卷的分享并重新加载详情。 */
  async function unsharePaper(paperId: string, teacherId: string): Promise<void> {
    try {
      await api('/teacher/exam/papers/' + encodeURIComponent(paperId) + '/shares/' + encodeURIComponent(teacherId), { method: 'DELETE' })
      toast('已撤销分享', 'success')
      await loadDetail()
    } catch (err) {
      toast(errorText(err), 'error')
    }
  }

  // ---- 顶层事件绑定 ----
  // 远程答辩模式下才显示指定学生编号。
  examMode.addEventListener('change', () => targetArea.classList.toggle('hidden', examMode.value !== 'REMOTE_DEFENSE'))
  // 新建/收起试卷表单与刷新列表。
  qs<HTMLButtonElement>(root, '[data-new-paper]').addEventListener('click', () => showPaperForm(''))
  qs<HTMLButtonElement>(root, '[data-cancel-paper]').addEventListener('click', () => paperForm.classList.add('hidden'))
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  // 保存试卷（新建或编辑）：提交全部配置项，并透传后端比例告警。
  paperForm.addEventListener('submit', async (event) => {
    event.preventDefault()
    paperError.classList.add('hidden')
    const id = paperForm.dataset.editId || ''
    const data = new FormData(paperForm)
    try {
      const saved = await api<{ id: string; ratioWarning?: string }>(id ? '/teacher/exam/papers/' + encodeURIComponent(id) : '/teacher/exam/papers', {
        method: id ? 'PUT' : 'POST',
        body: {
          id,
          title: String(data.get('title') || '').trim(),
          description: String(data.get('description') || '').trim(),
          passScore: Number(data.get('passScore') || 0),
          enabled: data.get('enabled') === 'on',
          audience: String(data.get('audience') || 'ADVISED'),
          showAnswerAfterSubmit: data.get('showAnswerAfterSubmit') === 'on',
          useForFinalScore: data.get('useForFinalScore') === 'on',
          examMode: String(data.get('examMode') || 'NORMAL'),
          targetStudentId: String(data.get('targetStudentId') || '').trim(),
          timeLimitMinutes: Number(data.get('timeLimitMinutes') || 0),
          startAt: String(data.get('startAt') || '').trim(),
          endAt: String(data.get('endAt') || '').trim(),
          scoreRatio: Number(data.get('scoreRatio') || 100),
          retakeOfPaperId: String(data.get('retakeOfPaperId') || '').trim(),
          retakeRatio: Number(data.get('retakeRatio') || 1)
        }
      })
      toast('试卷已保存', 'success')
      if (saved.ratioWarning) toast(saved.ratioWarning, 'error')
      selectedId = saved.id
      paperForm.classList.add('hidden')
      await load()
    } catch (err) {
      paperError.textContent = errorText(err)
      paperError.classList.remove('hidden')
    }
  })

  // ---- 初始加载 ----
  void load()
  // 当前页面无需额外清理；倒计时/轮询类资源由其他视图自行返回清理函数。
  return () => {}
}
