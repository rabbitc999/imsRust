/** 学生端在线答题页（#/exam）：允许空答提交，限时试卷按 remainingSeconds 倒计时并在归零时强制提交；submitting 标志防止重复交卷，交卷后按 showAnswerAfterSubmit 决定展示答案与得分，返回清理函数以清除定时器。 */
import { api } from '../api/http'
import { esc, errorText, qs, toast } from '../ui/dom'

// ---- 试卷、试题与作答数据类型 ----
/** 试卷列表行，包含交卷状态、我的得分与补考折算信息。 */
interface PaperListItem {
  id: string
  title: string
  description: string
  totalScore: string | number
  passScore: string | number
  showAnswerAfterSubmit: boolean
  useForFinalScore: boolean
  examMode: string
  timeLimitMinutes: number
  startAt: string
  endAt: string
  scoreRatio: string | number
  retakeOfPaperId: string
  retakeRatio: string | number
  submitted: boolean
  myScore: string | number
}

/** 试题选项；isCorrect 仅在允许展示答案时由后端下发。 */
interface ExamOption {
  id: string
  label: string
  isCorrect?: boolean
}

/** 试卷中的单道试题。 */
interface ExamQuestion {
  id: string
  title: string
  kind: 'SINGLE' | 'MULTI' | 'TEXT'
  score: string | number
  sortNo: number
  standardAnswer?: string
  options: ExamOption[]
}

/** 交卷后返回的本人作答与得分明细。 */
interface MyAnswer {
  questionId: string
  selectedOptions: string
  textAnswer: string
  score: string | number
  correct: boolean
}

/** 试卷详情响应，包含剩余秒数、是否已交卷、成绩与我方答案。 */
interface PaperDetail {
  paper: {
    id: string
    title: string
    description: string
    totalScore: string | number
    passScore: string | number
    showAnswerAfterSubmit: boolean
    examMode: string
    timeLimitMinutes: number
    scoreRatio: string | number
    retakeOfPaperId: string
    retakeRatio: string | number
    remainingSeconds: number | null
    expired: boolean
  }
  questions: ExamQuestion[]
  submitted: boolean
  myResult: {
    totalScore: string | number
    passed: boolean
    submittedAt: string
    showAnswers: boolean
  } | null
  myAnswers: MyAnswer[] | null
}

/** /submit 的响应结构，forcedSubmit 表示由超时触发的强制提交。 */
interface SubmitResult {
  totalScore: string | number
  passed: boolean
  forcedSubmit: boolean
  showAnswers: boolean
  details: Array<{ questionId: string; correct: boolean; score: string | number }>
}

const KIND_LABEL: Record<string, string> = { SINGLE: '单选', MULTI: '多选', TEXT: '主观题' }

// ---- 视图实现 ----
/** 渲染试卷列表与答题详情两个视图；切换视图时重置倒计时，返回清理函数供路由切页释放定时器。 */
export default function render(root: HTMLElement): () => void {
  // 当前试卷 ID、倒计时句柄与提交锁。
  let selectedId = ''
  let timer: number | undefined
  let submitting = false

  // 页面骨架：列表视图与详情视图。
  root.innerHTML = `<div class="page-title"><h1>在线答题</h1><button class="btn ghost sm" type="button" data-back hidden>返回试卷列表</button></div>
    <div data-list-view><div class="empty">加载中…</div></div>
    <div data-detail-view class="hidden"></div>`

  const listView = qs<HTMLElement>(root, '[data-list-view]')
  const detailView = qs<HTMLElement>(root, '[data-detail-view]')
  const backBtn = qs<HTMLButtonElement>(root, '[data-back]')

  // ---- 倒计时清理 ----
  /** 清除正在运行的倒计时定时器并重置句柄，切页或重新加载前调用。 */
  function clearTimer(): void {
    if (timer !== undefined) {
      window.clearInterval(timer)
      timer = undefined
    }
  }

  // ---- 试卷列表绘制 ----
  /** 展示可作答与已交卷试卷，标注总分、及格线、限时、交卷后是否展示答案、占比与补考折算，并绑定打开按钮。 */
  function drawList(items: PaperListItem[]): void {
    listView.innerHTML = items.length ? items.map((p) => `<div class="card card-pad" style="margin-bottom:10px">
      <div class="row" style="justify-content:space-between;align-items:center">
        <strong>${esc(p.title)}</strong>
        <span class="badge ${p.submitted ? '' : 'primary'}">${p.submitted ? '已交卷' : '待作答'}</span>
      </div>
      <div class="muted small" style="margin-top:6px">${esc(p.description || '允许空答直接提交')}</div>
      <div class="muted small" style="margin-top:4px">
        总分 ${esc(String(p.totalScore))} · 及格线 ${esc(String(p.passScore))}
        ${p.timeLimitMinutes > 0 ? ` · 限时 ${esc(String(p.timeLimitMinutes))} 分钟` : ''}
        · ${p.showAnswerAfterSubmit ? '交卷后可查看答案' : '交卷后不展示答案'}
        ${p.examMode === 'REMOTE_DEFENSE' ? ' · 远程答辩' : ''}
        · 占比 ${esc(String(p.scoreRatio ?? 100))}%${p.retakeOfPaperId ? ` · 补考折算 ${esc(String(p.retakeRatio ?? 1))}` : ''}
      </div>
      <div class="row" style="margin-top:10px;gap:8px">
        <button class="btn primary sm" type="button" data-open="${esc(p.id)}">${p.submitted ? '查看结果' : '开始答题'}</button>
        ${p.submitted ? `<span class="muted small">得分 ${esc(String(p.myScore ?? '-'))}</span>` : ''}
      </div>
    </div>`).join('') : '<div class="empty">当前没有可作答的试卷</div>'
    listView.querySelectorAll<HTMLButtonElement>('[data-open]').forEach((btn) => {
      btn.addEventListener('click', () => void openPaper(btn.dataset.open || ''))
    })
  }

  // ---- 返回试卷列表 ----
  /** 清理倒计时并切回列表视图，重新拉取试卷与作答状态。 */
  async function loadList(): Promise<void> {
    clearTimer()
    selectedId = ''
    backBtn.classList.add('hidden')
    listView.classList.remove('hidden')
    detailView.classList.add('hidden')
    try {
      const data = await api<{ papers: PaperListItem[] }>('/student/exam/papers')
      drawList(data.papers || [])
    } catch (err) {
      listView.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  // ---- 答题详情与倒计时渲染 ----
  /** 渲染试卷题目与作答控件；已交卷时禁用输入并按需展示正确答案、参考答案和得分；限时试卷启动倒计时，归零后自动强制提交。 */
  function drawDetail(detail: PaperDetail): void {
    const paper = detail.paper
    const showAnswers = detail.submitted && paper.showAnswerAfterSubmit
    const answerMap = new Map<string, MyAnswer>()
    for (const a of detail.myAnswers || []) answerMap.set(a.questionId, a)
    detailView.innerHTML = `<div class="card card-pad" style="margin-bottom:12px">
      <div class="row" style="justify-content:space-between;align-items:center">
        <div><strong>${esc(paper.title)}</strong><div class="muted small">总分 ${esc(String(paper.totalScore))} · 及格线 ${esc(String(paper.passScore))} · 占比 ${esc(String(paper.scoreRatio ?? 100))}%${paper.retakeOfPaperId ? ` · 补考折算 ${esc(String(paper.retakeRatio ?? 1))}` : ''} · 允许空答</div></div>
        <div data-timer class="badge"></div>
      </div>
      ${detail.submitted && detail.myResult ? `<div class="muted small" style="margin-top:8px">已交卷 · 得分 ${esc(String(detail.myResult.totalScore))} · ${detail.myResult.passed ? '及格' : '未及格'} · ${esc(detail.myResult.submittedAt)}</div>` : ''}
      ${paper.description ? `<div class="muted small" style="margin-top:6px">${esc(paper.description)}</div>` : ''}
    </div>
    ${detail.questions.map((q, index) => {
      const my = answerMap.get(q.id)
      const selected = new Set((my?.selectedOptions || '').split(',').filter(Boolean))
      const correctOpt = q.options.find((o) => o.isCorrect === true)
      return `<div class="card card-pad" style="margin-bottom:10px" data-question="${esc(q.id)}">
        <div class="row" style="justify-content:space-between;align-items:center">
          <strong>${esc(String(index + 1))}. ${esc(q.title)}</strong>
          <span class="badge">${esc(KIND_LABEL[q.kind] || q.kind)} · ${esc(String(q.score))} 分</span>
        </div>
        ${q.kind === 'TEXT' ? `<div class="field" style="margin-top:8px">
          <textarea class="input" rows="3" maxlength="255" data-answer-text="${esc(q.id)}" ${detail.submitted ? 'disabled' : ''} placeholder="${detail.submitted ? '未作答' : '请输入你的回答，可留空'}">${esc(my?.textAnswer || '')}</textarea>
        </div>` : `<div style="margin-top:8px">${q.options.map((opt) => `<label class="check-line" style="display:block;margin:6px 0">
          <input type="${q.kind === 'SINGLE' ? 'radio' : 'checkbox'}" name="q_${esc(q.id)}" value="${esc(opt.id)}"
            ${selected.has(opt.id) ? 'checked' : ''} ${detail.submitted ? 'disabled' : ''} />
          ${esc(opt.label)}${showAnswers && opt.isCorrect ? '（正确答案）' : ''}
        </label>`).join('')}</div>`}
        ${showAnswers ? `<div class="muted small" style="margin-top:8px">
          本题得分 ${esc(String(my?.score ?? 0))} · ${my?.correct ? '正确' : '未得分'}
          ${q.standardAnswer ? ` · 参考答案：${esc(q.standardAnswer)}` : correctOpt ? ` · 正确答案：${esc(correctOpt.label)}` : ''}
        </div>` : ''}
      </div>`
    }).join('')}
    ${detail.submitted ? '<div class="muted small">已交卷</div>' : `<div class="row" style="margin-top:12px;gap:8px">
      <button class="btn primary" type="button" data-submit>提交答卷</button>
      <button class="btn ghost" type="button" data-blank>空答提交</button>
    </div>`}
    <div class="error-box hidden" data-submit-error></div>`

    // ---- 倒计时与超时强制提交 ----
    const timerEl = detailView.querySelector<HTMLElement>('[data-timer]')
    if (timerEl && !detail.submitted) {
      let left = Math.max(0, paper.remainingSeconds ?? 0)
      const paint = (): void => {
        if (left <= 0) {
          timerEl.textContent = '已超时，将强制提交'
          timerEl.classList.add('badge')
          return
        }
        const min = Math.floor(left / 60)
        const sec = left % 60
        timerEl.textContent = `剩余 ${String(min).padStart(2, '0')}:${String(sec).padStart(2, '0')}`
      }
      paint()
      if (paper.timeLimitMinutes > 0) {
        clearTimer()
        timer = window.setInterval(() => {
          left = Math.max(0, left - 1)
          paint()
          if (left === 0) {
            clearTimer()
            if (!submitting) void submitAnswers(true)
          }
        }, 1000)
      }
    } else if (timerEl) {
      timerEl.textContent = '已交卷'
    }

    // ---- 提交与空答提交按钮 ----
    detailView.querySelector<HTMLButtonElement>('[data-submit]')?.addEventListener('click', () => void submitAnswers(false))
    detailView.querySelector<HTMLButtonElement>('[data-blank]')?.addEventListener('click', () => void submitAnswers(true))
  }

  // ---- 收集作答 ----
  /** 遍历题目收集非空文本答案与勾选的选项 ID；未作答题目不写入数组，由后端按空答处理。 */
  function collectAnswers(): Array<Record<string, unknown>> {
    const answers: Array<Record<string, unknown>> = []
    for (const qEl of Array.from(detailView.querySelectorAll<HTMLElement>('[data-question]'))) {
      const qid = qEl.dataset.question || ''
      if (!qid) continue
      const textEl = qEl.querySelector<HTMLTextAreaElement>(`[data-answer-text="${qid}"]`)
      if (textEl) {
        const text = textEl.value.trim()
        if (text) answers.push({ questionId: qid, text })
        continue
      }
      const checked = Array.from(qEl.querySelectorAll<HTMLInputElement>('input[type="radio"]:checked, input[type="checkbox"]:checked'))
        .map((el) => el.value)
      if (checked.length) answers.push({ questionId: qid, optionIds: checked })
    }
    return answers
  }

  // ---- 提交答卷 ----
  /** 由 submitting 标志防止重复提交；forceBlank 为真时提交空答案数组（超时或空答提交），成功后重新打开试卷展示结果，失败在页内显示错误。 */
  async function submitAnswers(forceBlank: boolean): Promise<void> {
    if (submitting || !selectedId) return
    submitting = true
    try {
      const payload = forceBlank ? { answers: [] } : { answers: collectAnswers() }
      const result = await api<SubmitResult>('/student/exam/papers/' + encodeURIComponent(selectedId) + '/submit', {
        method: 'POST',
        body: payload
      })
      toast(result.forcedSubmit ? '已超时，答卷已强制提交' : '答卷已提交', 'success')
      await openPaper(selectedId)
    } catch (err) {
      const box = detailView.querySelector<HTMLElement>('[data-submit-error]')
      if (box) {
        box.textContent = errorText(err)
        box.classList.remove('hidden')
      }
    } finally {
      submitting = false
    }
  }

  // ---- 打开试卷详情 ----
  /** 清理旧倒计时、切到详情视图并拉取试卷详情；请求失败时显示错误信息。 */
  async function openPaper(id: string): Promise<void> {
    clearTimer()
    selectedId = id
    backBtn.classList.remove('hidden')
    listView.classList.add('hidden')
    detailView.classList.remove('hidden')
    detailView.innerHTML = '<div class="empty">加载中…</div>'
    try {
      const detail = await api<PaperDetail>('/student/exam/papers/' + encodeURIComponent(id))
      drawDetail(detail)
    } catch (err) {
      detailView.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  // ---- 返回按钮与初始化 ----
  backBtn.addEventListener('click', () => void loadList())
  void loadList()
  // 返回清理函数：离开页面时停止倒计时。
  return () => clearTimer()
}
