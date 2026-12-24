/** 试卷管理（/#/exam-papers）：维护试卷设置、答案可见策略、限时与远程答辩配置，以及试题与正确答案。 */
import { api } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { esc, errorText, qs } from '../ui/dom'

/** 试卷设置与统计摘要。 */
interface ExamPaper {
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
}

/** 选择题选项及是否为正确项。 */
interface ExamOption {
  id: string
  label: string
  isCorrect: boolean
  sortNo: number
}

/** 试题定义，主观题使用 standardAnswer 作为参考答案。 */
interface ExamQuestion {
  id: string
  paperId: string
  title: string
  kind: 'SINGLE' | 'MULTI' | 'TEXT'
  score: string | number
  sortNo: number
  enabled: boolean
  standardAnswer: string
  options: ExamOption[]
}

/** 试题表单中的选项草稿。 */
interface DraftOption {
  label: string
  isCorrect: boolean
}

const KIND_LABEL: Record<string, string> = { SINGLE: '单选', MULTI: '多选', TEXT: '主观题' }
const MODE_LABEL: Record<string, string> = { NORMAL: '普通测验', REMOTE_DEFENSE: '远程答辩' }

/**
 * 渲染试卷列表与详情：选中试卷后加载其试题，支持新增/编辑/删除试卷与试题。
 * 保存后重新加载以保持列表与统计同步；远程答辩模式才显示指定学生输入框。
 */
export default function render(root: HTMLElement): () => void {
  let papers: ExamPaper[] = []
  let questions: ExamQuestion[] = []
  let selectedId = ''
  let editingPaperId = ''
  let editingQuestionId = ''
  let draftOptions: DraftOption[] = [{ label: '', isCorrect: true }, { label: '', isCorrect: false }]

  // ---- 状态与页面骨架 ----
  root.innerHTML = `<div class="page-title"><h1>试卷管理</h1><button class="btn ghost sm" type="button" data-refresh>刷新</button></div>
    <div class="split">
      <section class="card panel">
        <div class="panel-head"><h3>试卷列表</h3><span class="muted small" data-count></span></div>
        <div class="row" style="margin-bottom:10px"><button class="btn primary sm" type="button" data-new-paper>新增试卷</button></div>
        <div data-list><div class="empty">加载中…</div></div>
      </section>
      <section class="card panel">
        <div class="panel-head"><h3 data-paper-form-title>试卷设置</h3><button class="btn ghost sm hidden" type="button" data-cancel-paper>收起</button></div>
        <form data-paper-form class="hidden">
          <div class="field"><label>试卷名称</label><input class="input" name="title" maxlength="255" placeholder="例如：毕业论文基础知识测验" /></div>
          <div class="field"><label>试卷说明</label><input class="input" name="description" maxlength="255" placeholder="例如：允许空答，客观题按正确答案判分" /></div>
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
            <div class="field grow"><label>作答范围</label><select class="select" name="audience"><option value="ALL">全部学生</option><option value="ADVISED">所带学生</option></select></div>
            <div class="field grow"><label>试卷用途</label><select class="select" name="examMode"><option value="NORMAL">普通测验</option><option value="REMOTE_DEFENSE">远程答辩</option></select></div>
          </div>
          <div class="field hidden" data-target-area><label>远程答辩指定学生编号</label><input class="input" name="targetStudentId" maxlength="255" placeholder="填写学生档案编号" /></div>
          <div class="row" style="gap:10px">
            <div class="field grow"><label>开放开始时间（可空）</label><input class="input" name="startAt" placeholder="例如：2026-05-01 08:00:00" /></div>
            <div class="field grow"><label>开放截止时间（可空）</label><input class="input" name="endAt" placeholder="例如：2026-05-30 18:00:00" /></div>
          </div>
          <div class="field row" style="gap:16px">
            <label class="check-line"><input type="checkbox" name="enabled" checked /> 开放作答</label>
            <label class="check-line"><input type="checkbox" name="showAnswerAfterSubmit" /> 交卷后展示答案</label>
            <label class="check-line"><input type="checkbox" name="useForFinalScore" /> 用于最终评分标注</label>
          </div>
          <div class="error-box hidden" data-paper-error></div>
          <div class="row"><button class="btn primary" type="submit">保存试卷</button></div>
        </form>
        <div data-detail><div class="empty">请选择左侧试卷查看试题</div></div>
      </section>
    </div>`

  const list = qs<HTMLElement>(root, '[data-list]')
  const count = qs<HTMLElement>(root, '[data-count]')
  const detail = qs<HTMLElement>(root, '[data-detail]')
  const paperForm = qs<HTMLFormElement>(root, '[data-paper-form]')
  const paperTitle = qs<HTMLElement>(root, '[data-paper-form-title]')
  const paperError = qs<HTMLElement>(root, '[data-paper-error]')
  const cancelPaper = qs<HTMLButtonElement>(root, '[data-cancel-paper]')
  const targetArea = qs<HTMLElement>(root, '[data-target-area]')
  const examMode = qs<HTMLSelectElement>(paperForm, '[name="examMode"]')

  // ---- 试卷表单与列表渲染 ----
  /** 打开试卷表单：空 id 为新增，补考原试卷下拉排除自身与补考试卷，避免循环引用。 */
  function showPaperForm(id: string): void {
    editingPaperId = id
    paperForm.classList.remove('hidden')
    cancelPaper.classList.remove('hidden')
    paperError.classList.add('hidden')
    const paper = papers.find((p) => p.id === id)
    paperTitle.textContent = paper ? '编辑试卷' : '新增试卷'
    const set = (name: string, value: string): void => {
      const el = paperForm.querySelector<HTMLInputElement | HTMLSelectElement>(`[name="${name}"]`)
      if (el) el.value = value
    }
    const check = (name: string, value: boolean): void => {
      const el = paperForm.querySelector<HTMLInputElement>(`[name="${name}"]`)
      if (el) el.checked = value
    }
    set('title', paper?.title || '')
    set('description', paper?.description || '')
    set('passScore', paper ? String(paper.passScore) : '60')
    set('timeLimitMinutes', paper ? String(paper.timeLimitMinutes) : '0')
    set('audience', paper?.audience || 'ALL')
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
    targetArea.classList.toggle('hidden', examMode.value !== 'REMOTE_DEFENSE')
  }

  /** 收起试卷表单并清空编辑态 id。 */
  function hidePaperForm(): void {
    editingPaperId = ''
    paperForm.classList.add('hidden')
    cancelPaper.classList.add('hidden')
  }

  /** 渲染试卷列表与模式、答案策略、占比等摘要，并绑定选中事件。 */
  function drawList(): void {
    count.textContent = `共 ${papers.length} 份试卷`
    if (!papers.length) {
      list.innerHTML = '<div class="empty">暂无试卷，点击上方按钮新增</div>'
      return
    }
    list.innerHTML = papers.map((p) => `<div class="card card-pad" style="margin-bottom:10px;cursor:pointer" data-select="${esc(p.id)}">
      <div class="row" style="justify-content:space-between;align-items:center">
        <strong>${esc(p.title)}</strong>
        <span class="badge ${selectedId === p.id ? 'primary' : ''}">${esc(MODE_LABEL[p.examMode] || p.examMode)}</span>
      </div>
      <div class="muted small" style="margin-top:6px">
        ${esc(String(p.questionCount))} 题 · ${esc(String(p.attemptCount))} 份作答 · 均分 ${esc(String(p.avgScore ?? '-'))} · ${p.enabled ? '开放' : '停用'}
      </div>
      <div class="muted small" style="margin-top:4px">
        ${p.showAnswerAfterSubmit ? '交卷后展示答案' : '交卷后隐藏答案'} · ${p.useForFinalScore ? '用于最终评分标注' : '不计入最终标注'}
        ${p.timeLimitMinutes > 0 ? ` · 限时 ${esc(String(p.timeLimitMinutes))} 分钟` : ''}
        · 占比 ${esc(String(p.scoreRatio ?? 100))}%${p.retakeOfPaperId ? ` · 补考折算 ${esc(String(p.retakeRatio ?? 1))}` : ''}
      </div>
    </div>`).join('')
    // 点击试卷卡片时选中该试卷并加载其试题。
    list.querySelectorAll<HTMLElement>('[data-select]').forEach((el) => {
      el.addEventListener('click', () => {
        selectedId = el.dataset.select || ''
        editingQuestionId = ''
        drawList()
        void loadQuestions()
      })
    })
  }

  // ---- 试题表单与详情渲染 ----
  /** 按题型切换参考答案与选项区，并绑定选项文本、正确项及增删事件；选项最多 20 个。 */
  function drawQuestionForm(): void {
    const area = detail.querySelector<HTMLElement>('[data-question-options]')
    if (!area) return
    const kind = qs<HTMLSelectElement>(detail, '[data-question-form] [name="kind"]').value
    const lengthArea = detail.querySelector<HTMLElement>('[data-question-answer]')
    if (lengthArea) lengthArea.classList.toggle('hidden', kind !== 'TEXT')
    if (kind === 'TEXT') {
      area.innerHTML = ''
      return
    }
    area.innerHTML = `<div class="field"><label>选项与正确答案（勾选为正确项）</label>
      ${draftOptions.map((opt, index) => `<div class="row" style="margin-bottom:8px">
        <label class="check-line"><input type="checkbox" data-opt-correct="${index}" ${opt.isCorrect ? 'checked' : ''} /></label>
        <input class="input grow" data-opt-label="${index}" maxlength="255" placeholder="选项内容" value="${esc(opt.label)}" />
        <button class="btn ghost sm" type="button" data-opt-remove="${index}">删除</button>
      </div>`).join('')}
      <button class="btn ghost sm" type="button" data-opt-add>添加选项</button>
    </div>`
    area.querySelectorAll<HTMLInputElement>('[data-opt-label]').forEach((el) => {
      el.addEventListener('input', () => {
        const index = Number(el.dataset.optLabel || '0')
        if (draftOptions[index]) draftOptions[index].label = el.value
      })
    })
    area.querySelectorAll<HTMLInputElement>('[data-opt-correct]').forEach((el) => {
      el.addEventListener('change', () => {
        const index = Number(el.dataset.optCorrect || '0')
        if (draftOptions[index]) draftOptions[index].isCorrect = el.checked
      })
    })
    area.querySelectorAll<HTMLButtonElement>('[data-opt-remove]').forEach((el) => {
      el.addEventListener('click', () => {
        const index = Number(el.dataset.optRemove || '0')
        draftOptions = draftOptions.filter((_, i) => i !== index)
        drawQuestionForm()
      })
    })
    const add = area.querySelector<HTMLButtonElement>('[data-opt-add]')
    if (add) add.addEventListener('click', () => {
      if (draftOptions.length >= 20) return
      draftOptions.push({ label: '', isCorrect: false })
      drawQuestionForm()
    })
  }

  /** 渲染选中试卷的详情、试卷操作按钮与试题表单，并绑定提交与取消事件。 */
  function drawDetail(): void {
    const paper = papers.find((p) => p.id === selectedId)
    if (!paper) {
      detail.innerHTML = '<div class="empty">请选择左侧试卷查看试题</div>'
      return
    }
    // ---- 试卷详情与试题表单 HTML ----
    detail.innerHTML = `<div class="row" style="justify-content:space-between;align-items:center;margin-bottom:10px">
        <div><strong>${esc(paper.title)}</strong><div class="muted small">总分 ${esc(String(paper.totalScore))} · 及格线 ${esc(String(paper.passScore))} · 出题教师 ${esc(paper.ownerTeacherName)}</div></div>
        <div class="row" style="gap:8px">
          <button class="btn ghost sm" type="button" data-edit-paper>编辑试卷</button>
          <button class="btn ghost sm" type="button" data-del-paper>删除试卷</button>
        </div>
      </div>
      <div class="panel-head"><h3>试题列表</h3><span class="muted small" data-q-count></span></div>
      <div data-q-list></div>
      <div class="panel-head" style="margin-top:14px"><h3 data-q-form-title>新增试题</h3></div>
      <form data-question-form>
        <div class="field"><label>题干</label><input class="input" name="title" maxlength="255" placeholder="例如：以下哪一项符合论文规范？" /></div>
        <div class="row" style="gap:10px">
          <div class="field grow"><label>题型</label><select class="select" name="kind"><option value="SINGLE">单选</option><option value="MULTI">多选</option><option value="TEXT">主观题</option></select></div>
          <div class="field grow"><label>分值</label><input class="input" name="score" type="number" min="0.1" max="100" step="0.1" value="10" /></div>
          <div class="field grow"><label>排序号</label><input class="input" name="sortNo" type="number" min="0" max="100000" value="0" /></div>
        </div>
        <div data-question-options></div>
        <div class="field hidden" data-question-answer><label>参考答案</label><input class="input" name="standardAnswer" maxlength="255" placeholder="供教师人工评分参考" /></div>
        <div class="error-box hidden" data-q-error></div>
        <div class="row"><button class="btn primary sm" type="submit">保存试题</button><button class="btn ghost sm" type="button" data-q-cancel>清空重填</button></div>
      </form>`
    // ---- 试卷操作与试题表单事件 ----
    const editBtn = detail.querySelector<HTMLButtonElement>('[data-edit-paper]')
    if (editBtn) editBtn.addEventListener('click', () => showPaperForm(paper.id))
    const delBtn = detail.querySelector<HTMLButtonElement>('[data-del-paper]')
    if (delBtn) delBtn.addEventListener('click', () => void deletePaper(paper.id))
    const qForm = qs<HTMLFormElement>(detail, '[data-question-form]')
    const qKind = qs<HTMLSelectElement>(qForm, '[name="kind"]')
    const qError = qs<HTMLElement>(detail, '[data-q-error]')
    qKind.addEventListener('change', drawQuestionForm)
    // 清空重填时重置编辑态与选项草稿。
    qs<HTMLButtonElement>(detail, '[data-q-cancel]').addEventListener('click', () => {
      editingQuestionId = ''
      qs<HTMLElement>(detail, '[data-q-form-title]').textContent = '新增试题'
      qForm.reset()
      qError.classList.add('hidden')
      draftOptions = [{ label: '', isCorrect: true }, { label: '', isCorrect: false }]
      drawQuestionForm()
    })
    // 选择题须至少两个非空选项且至少一项标为正确；按编辑态 PUT 或新增 POST 保存试题。
    qForm.addEventListener('submit', async (event) => {
      event.preventDefault()
      qError.classList.add('hidden')
      const data = new FormData(qForm)
      const kind = String(data.get('kind') || 'SINGLE')
      const options = kind === 'TEXT' ? [] : draftOptions.map((opt) => ({ label: opt.label.trim(), isCorrect: opt.isCorrect }))
      if (kind !== 'TEXT' && (options.length < 2 || options.some((opt) => !opt.label))) {
        qError.textContent = '选择题至少配置两个选项，且每项都要填写内容'
        qError.classList.remove('hidden')
        return
      }
      if (kind !== 'TEXT' && !options.some((opt) => opt.isCorrect)) {
        qError.textContent = '请至少勾选一个正确答案'
        qError.classList.remove('hidden')
        return
      }
      const payload = {
        id: editingQuestionId,
        paperId: paper.id,
        title: String(data.get('title') || '').trim(),
        kind,
        score: Number(data.get('score') || 0),
        sortNo: Number(data.get('sortNo') || 0),
        enabled: true,
        standardAnswer: kind === 'TEXT' ? String(data.get('standardAnswer') || '').trim() : '',
        options
      }
      try {
        await api(editingQuestionId ? '/admin/exam/questions/' + encodeURIComponent(editingQuestionId) : '/admin/exam/questions', {
          method: editingQuestionId ? 'PUT' : 'POST',
          body: payload
        })
        toastSuccess('试题已保存')
        editingQuestionId = ''
        qs<HTMLElement>(detail, '[data-q-form-title]').textContent = '新增试题'
        qForm.reset()
        draftOptions = [{ label: '', isCorrect: true }, { label: '', isCorrect: false }]
        drawQuestionForm()
        await loadQuestions()
      } catch (err) {
        qError.textContent = errorText(err)
        qError.classList.remove('hidden')
      }
    })
    drawQuestionForm()
  }

  /** 渲染试题列表并绑定编辑与删除按钮；编辑时回填题干、选项与参考答案。 */
  function drawQuestions(): void {
    const qList = detail.querySelector<HTMLElement>('[data-q-list]')
    const qCount = detail.querySelector<HTMLElement>('[data-q-count]')
    if (!qList || !qCount) return
    qCount.textContent = `共 ${questions.length} 道题`
    if (!questions.length) {
      qList.innerHTML = '<div class="empty">暂无试题，请在下方新增</div>'
      return
    }
    qList.innerHTML = questions.map((q) => `<div class="card card-pad" style="margin-bottom:8px">
      <div class="row" style="justify-content:space-between;align-items:center">
        <strong>${esc(q.title)}</strong><span class="badge">${esc(KIND_LABEL[q.kind] || q.kind)} · ${esc(String(q.score))} 分</span>
      </div>
      <div class="muted small" style="margin-top:6px">${q.options.length
        ? q.options.map((o) => `${esc(o.label)}${o.isCorrect ? '（正确）' : ''}`).join(' · ')
        : `参考答案：${esc(q.standardAnswer || '未填写')}`}</div>
      <div class="row" style="margin-top:8px;gap:8px">
        <button class="btn ghost sm" type="button" data-edit-q="${esc(q.id)}">编辑</button>
        <button class="btn ghost sm" type="button" data-del-q="${esc(q.id)}">删除</button>
      </div>
    </div>`).join('')
    // 点击编辑将试题字段回填至表单并切换标题。
    qList.querySelectorAll<HTMLButtonElement>('[data-edit-q]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const q = questions.find((item) => item.id === btn.dataset.editQ)
        const qForm = detail.querySelector<HTMLFormElement>('[data-question-form]')
        if (!q || !qForm) return
        editingQuestionId = q.id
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
        drawQuestionForm()
      })
    })
    // 点击删除调用 deleteQuestion 并重载试题列表。
    qList.querySelectorAll<HTMLButtonElement>('[data-del-q]').forEach((btn) => {
      btn.addEventListener('click', () => void deleteQuestion(btn.dataset.delQ || ''))
    })
  }

  // ---- 数据加载与删除 ----
  /** 拉取试卷列表，选中项失效时回退到首份，再加载该试卷试题。 */
  async function load(): Promise<void> {
    try {
      const data = await api<{ papers: ExamPaper[] }>('/admin/exam/papers')
      papers = Array.isArray(data.papers) ? data.papers : []
      if (!papers.some((p) => p.id === selectedId)) selectedId = papers[0]?.id || ''
      drawList()
      if (selectedId) await loadQuestions()
      else drawDetail()
    } catch (err) {
      list.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 先渲染详情骨架再拉取当前试卷的试题；失败在试题列表区显示错误。 */
  async function loadQuestions(): Promise<void> {
    drawDetail()
    if (!selectedId) return
    try {
      const data = await api<{ questions: ExamQuestion[] }>('/admin/exam/papers/' + encodeURIComponent(selectedId) + '/questions')
      questions = Array.isArray(data.questions) ? data.questions : []
      drawQuestions()
    } catch (err) {
      const qList = detail.querySelector<HTMLElement>('[data-q-list]')
      if (qList) qList.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 删除试卷后清空选中态与试卷表单并重新加载列表。 */
  async function deletePaper(id: string): Promise<void> {
    try {
      await api('/admin/exam/papers/' + encodeURIComponent(id), { method: 'DELETE' })
      toastSuccess('试卷已删除')
      selectedId = ''
      hidePaperForm()
      await load()
    } catch (err) {
      toastError(err)
    }
  }

  /** 删除试题后重新加载当前试卷的试题列表。 */
  async function deleteQuestion(id: string): Promise<void> {
    try {
      await api('/admin/exam/questions/' + encodeURIComponent(id), { method: 'DELETE' })
      toastSuccess('试题已删除')
      await loadQuestions()
    } catch (err) {
      toastError(err)
    }
  }

  // ---- 全局事件绑定 ----
  // 切换为远程答辩时显示指定学生输入框。
  examMode.addEventListener('change', () => {
    targetArea.classList.toggle('hidden', examMode.value !== 'REMOTE_DEFENSE')
  })
  qs<HTMLButtonElement>(root, '[data-new-paper]').addEventListener('click', () => showPaperForm(''))
  cancelPaper.addEventListener('click', hidePaperForm)
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  // 提交试卷表单按编辑态 PUT 或新增 POST，成功后选中保存的试卷并重载。
  paperForm.addEventListener('submit', async (event) => {
    event.preventDefault()
    paperError.classList.add('hidden')
    const data = new FormData(paperForm)
    const payload = {
      id: editingPaperId,
      title: String(data.get('title') || '').trim(),
      description: String(data.get('description') || '').trim(),
      passScore: Number(data.get('passScore') || 0),
      enabled: data.get('enabled') === 'on',
      audience: String(data.get('audience') || 'ALL'),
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
    try {
      const saved = await api<{ id: string }>(editingPaperId ? '/admin/exam/papers/' + encodeURIComponent(editingPaperId) : '/admin/exam/papers', {
        method: editingPaperId ? 'PUT' : 'POST',
        body: payload
      })
      toastSuccess('试卷已保存')
      selectedId = saved.id
      hidePaperForm()
      await load()
    } catch (err) {
      paperError.textContent = errorText(err)
      paperError.classList.remove('hidden')
    }
  })

  void load()
  return () => {}
}
