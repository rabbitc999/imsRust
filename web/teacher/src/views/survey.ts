/** 教师端学生评价页（#/survey）：只读展示本人问卷平均分、评价份数、逐题选项/文本统计及最近学生评价记录，支持手动刷新。 */
import { api } from '../api/http'
import { errorText, esc, qs } from '../ui/dom'

// ---- 问卷统计响应结构 ----
/** 单个选项的得分、选择人次与占比。 */
interface OptionStat {
  id: string
  label: string
  score: string | number
  count: number
  rate: string | number
}

/** 单道题的作答次数、均分、选项分布与文字回答。 */
interface QuestionStat {
  id: string
  title: string
  kind: string
  answerCount: number
  avgScore: string | number
  optionStats: OptionStat[]
  textAnswers: string[]
}

/** 一条学生评价提交摘要。 */
interface RecentSubmission {
  id: string
  studentName: string
  avgScore: string | number
  submittedAt: string
}

/** /survey/summary 的响应结构。 */
interface SummaryResponse {
  avgScore: string | number
  submissionCount: number
  questions: QuestionStat[]
  recent: RecentSubmission[]
}

const KIND_LABEL: Record<string, string> = { SINGLE: '单选', MULTI: '多选', TEXT: '主观题' }

// ---- 问卷统计页面 ----
/** 渲染统计卡片、逐题统计与学生评价记录；题目为空或接口失败时展示空态或错误信息。 */
export default function render(root: HTMLElement): void {
  root.innerHTML = `<div class="page-title"><h1>我的学生评价</h1><span class="muted small" data-count></span></div>
    <div class="card card-pad" style="margin-bottom:14px;display:flex;gap:28px;align-items:center">
      <div><div class="muted small">我的问卷平均分</div><div style="font-size:30px;font-weight:600" data-avg>—</div></div>
      <div><div class="muted small">收到评价份数</div><div style="font-size:24px;font-weight:600" data-submissions>—</div></div>
      <span class="grow"></span>
      <button class="btn ghost sm" type="button" data-refresh>刷新</button>
    </div>
    <div class="split">
      <section class="card panel">
        <div class="panel-head"><h3>逐题统计</h3></div>
        <div data-questions><div class="empty">加载中…</div></div>
      </section>
      <section class="card panel">
        <div class="panel-head"><h3>学生评价记录</h3></div>
        <div data-recent><div class="empty">加载中…</div></div>
      </section>
    </div>`

  const avg = qs<HTMLElement>(root, '[data-avg]')
  const submissions = qs<HTMLElement>(root, '[data-submissions]')
  const questions = qs<HTMLElement>(root, '[data-questions]')
  const recent = qs<HTMLElement>(root, '[data-recent]')

  /** 拉取汇总数据并刷新统计卡片、逐题分布与评价明细；失败时只在题目区展示错误提示，不阻塞刷新按钮。 */
  async function load(): Promise<void> {
    try {
      const data = await api<SummaryResponse>('/survey/summary')
      avg.textContent = String(data.avgScore ?? '0')
      submissions.textContent = String(data.submissionCount ?? 0)
      questions.innerHTML = data.questions.length
        ? data.questions.map((q) => `<div class="card card-pad" style="margin-bottom:10px">
            <div class="row between"><strong>${esc(q.title)}</strong><span class="badge">${esc(KIND_LABEL[q.kind] || q.kind)}</span></div>
            <div class="muted small" style="margin:6px 0">作答 ${esc(String(q.answerCount))} 次${q.kind === 'TEXT' ? '' : ` · 本题平均 ${esc(String(q.avgScore))} 分`}</div>
            ${q.optionStats.map((opt) => `<div class="muted small">${esc(opt.label)}（${esc(String(opt.score))} 分）：${esc(String(opt.count))} 人次，占比 ${esc(String(opt.rate))}%</div>`).join('')}
            ${q.textAnswers.length ? `<div style="margin-top:8px"><div class="muted small">学生意见</div>${q.textAnswers.map((text) => `<div class="muted small">· ${esc(text)}</div>`).join('')}</div>` : ''}
          </div>`).join('')
        : '<div class="empty">管理员尚未配置问卷题目</div>'
      recent.innerHTML = data.recent.length
        ? data.recent.map((r) => `<div class="stage-item">
            <div class="stage-meta grow"><span class="title">${esc(r.studentName || '学生')}</span>
              <span class="sub">${esc(r.submittedAt)}</span></div>
            <span class="badge">${esc(String(r.avgScore))} 分</span>
          </div>`).join('')
        : '<div class="empty">暂无学生评价</div>'
    } catch (err) {
      questions.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

// 手动刷新按钮：重新请求汇总数据。
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  void load()
}
