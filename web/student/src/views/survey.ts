/** 学生端指导教师问卷页（#/survey）：按管理员配置的单选、多选与主观题打分，每人每师限提交一次；提交前校验主观题按字符数计算的最小/最大长度，提交成功后重新加载并切换到已完成状态。 */
import { api } from '../api/http'
import { errorText, esc, qs, toast } from '../ui/dom'

// ---- 问卷接口数据类型 ----
/** 选择题选项及其对应分值。 */
interface SurveyOption {
  id: string
  label: string
  score: string | number
  sortNo: number
}

/** 问卷题目，包含题型、是否必填与主观题字数约束。 */
interface SurveyQuestion {
  id: string
  title: string
  kind: 'SINGLE' | 'MULTI' | 'TEXT'
  required: boolean
  sortNo: number
  enabled: boolean
  minLength: number
  maxLength: number
  options: SurveyOption[]
}

/** 被评价的指导老师信息。 */
interface Advisor {
  id: string
  name: string
  teacherNo: string
}

/** 本人已提交的问卷摘要。 */
interface MySubmission {
  id: string
  avgScore: string | number
  submittedAt: string
}

/** /survey/questions 的响应结构，submitted 决定展示表单还是已完成提示。 */
interface QuestionsResponse {
  questions: SurveyQuestion[]
  advisor: Advisor | null
  submitted: boolean
  mySubmission: MySubmission | null
}

// ---- 问卷页面与提交流程 ----
/** 渲染评价表单或已完成状态；未配置题目、未分配指导老师或接口异常时展示对应空态文案。 */
export default function render(root: HTMLElement): void {
  root.innerHTML = `<div class="page-title"><h1>评价指导老师</h1></div>
    <div data-body><div class="card card-pad"><div class="empty">加载中…</div></div></div>`

  const body = qs<HTMLElement>(root, '[data-body]')

  /** 拉取问卷配置与提交状态，按已提交/未配置/可填写三种情况渲染页面并绑定提交校验。 */
  async function load(): Promise<void> {
    try {
      const data = await api<QuestionsResponse>('/survey/questions')
      const advisorName = data.advisor ? data.advisor.name : '未分配指导老师'
    // ---- 已提交状态 ----
      if (data.submitted) {
        body.innerHTML = `<div class="card card-pad">
          <h3>已完成评价</h3>
          <p class="muted">您已对指导老师「${esc(advisorName)}」提交过问卷，每人每师限评价一次。</p>
          <p>本次评分：<strong>${esc(String(data.mySubmission?.avgScore ?? '—'))} 分</strong></p>
          <p class="muted small">提交时间：${esc(data.mySubmission?.submittedAt || '')}</p>
        </div>`
        return
      }
    // ---- 未配置题目或无指导老师 ----
      if (!data.questions.length || !data.advisor) {
        body.innerHTML = `<div class="card card-pad"><div class="empty">${data.advisor ? '管理员尚未配置问卷题目' : '暂未找到您的指导老师信息'}</div></div>`
        return
      }
    // ---- 问卷表单渲染 ----
      body.innerHTML = `<div class="card card-pad">
        <p class="muted">评价对象：<strong>${esc(advisorName)}</strong>（${esc(data.advisor.teacherNo)}）</p>
        <form data-survey-form>
          ${data.questions.map((q, index) => `<div class="field" style="border-top:1px solid var(--border);padding-top:14px">
            <label>${esc(String(index + 1))}. ${esc(q.title)}${q.required ? ' *' : ''}</label>
            ${q.kind === 'TEXT'
              ? `<textarea class="textarea" data-text="${esc(q.id)}" maxlength="${esc(String(q.maxLength || 255))}" placeholder="请输入您的意见或建议" ${q.required ? 'required' : ''}></textarea>
                 <div class="muted small">${q.minLength ? `至少 ${esc(String(q.minLength))} 字` : '不限下限'}，最多 ${esc(String(q.maxLength || 255))} 字</div>`
              : `<div data-choices="${esc(q.id)}">
                  ${q.options.map((opt) => `<label class="check-line">
                    <input type="${q.kind === 'SINGLE' ? 'radio' : 'checkbox'}" data-choice="${esc(q.id)}" value="${esc(opt.id)}" />
                    <span>${esc(opt.label)}</span>
                  </label>`).join('')}
                </div>`}
          </div>`).join('')}
          <div class="error-box hidden" data-error></div>
          <button class="btn primary" type="submit">提交评价</button>
        </form>
      </div>`
      const form = qs<HTMLFormElement>(body, '[data-survey-form]')
      const errorBox = qs<HTMLElement>(body, '[data-error]')
      // ---- 提交与长度校验 ----
      form.addEventListener('submit', async (event) => {
        event.preventDefault()
        errorBox.classList.add('hidden')
        const answers = data.questions.map((q) => {
          if (q.kind === 'TEXT') {
            const el = form.querySelector<HTMLTextAreaElement>(`[data-text="${CSS.escape(q.id)}"]`)
            return { questionId: q.id, text: el ? el.value.trim() : '' }
          }
          const picked = Array.from(form.querySelectorAll<HTMLInputElement>(`[data-choice="${CSS.escape(q.id)}"]:checked`))
            .map((el) => el.value)
          return { questionId: q.id, optionIds: picked }
        })
        // 主观题长度按 Unicode 码点计数，避免 emoji 等字符被按 UTF-16 长度误判。
        for (const q of data.questions) {
          if (q.kind !== 'TEXT') continue
          const el = form.querySelector<HTMLTextAreaElement>(`[data-text="${CSS.escape(q.id)}"]`)
          const value = el ? el.value.trim() : ''
          const min = q.minLength || 0
          const max = q.maxLength || 255
          const len = [...value].length
          if (len < min || len > max) {
            errorBox.textContent = `「${q.title}」需填写 ${min}~${max} 个字符`
            errorBox.classList.remove('hidden')
            return
          }
        }
        try {
          const result = await api<{ avgScore: string | number }>('/survey/submit', {
            method: 'POST',
            body: { answers }
          })
          toast(`评价已提交，本次评分 ${result.avgScore} 分`, 'success')
          await load()
        } catch (err) {
          errorBox.textContent = errorText(err)
          errorBox.classList.remove('hidden')
        }
      })
    } catch (err) {
      body.innerHTML = `<div class="card card-pad"><div class="empty">${esc(errorText(err))}</div></div>`
    }
  }

  void load()
}
