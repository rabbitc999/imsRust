/** 指导教师问卷统计（/#/survey-stats）：总体指标、教师平均分排行、逐题选项分布与最近答卷；支持刷新。 */
import { api } from '../api/http'
import { esc, errorText, qs } from '../ui/dom'

// ---- 统计响应结构 ----
/** 教师平均分与评价人数。 */
interface TeacherStat {
  teacherId: string
  teacherName: string
  avgScore: string | number
  submissionCount: number
}

/** 单个选项的作答人次与占比。 */
interface OptionStat {
  id: string
  label: string
  score: string | number
  count: number
  rate: string | number
}

/** 单题统计，客观题含选项分布，主观题含文本意见。 */
interface QuestionStat {
  id: string
  title: string
  kind: string
  answerCount: number
  avgScore: string | number
  optionStats: OptionStat[]
  textAnswers: string[]
}

/** 最近一份学生答卷摘要。 */
interface RecentSubmission {
  id: string
  studentName: string
  avgScore: string | number
  submittedAt: string
}

/** /admin/survey/stats 的完整响应。 */
interface StatsResponse {
  overallAvgScore: string | number
  submissionCount: number
  questionCount: number
  teachers: TeacherStat[]
  questions: QuestionStat[]
  recent: RecentSubmission[]
}

const KIND_LABEL: Record<string, string> = { SINGLE: '单选', MULTI: '多选', TEXT: '主观题' }

const STYLE = `<style>
.sv-table { width: 100%; border-collapse: collapse; font-size: 13px; }
.sv-table th, .sv-table td { padding: 8px 10px; border-bottom: 1px solid var(--border); text-align: left; }
.sv-table th { color: var(--muted); font-weight: 500; }
</style>`

/** 渲染统计页并绑定刷新按钮；无持续监听，返回空清理函数。 */
export default function render(root: HTMLElement): () => void {
  root.innerHTML = `${STYLE}<div class="page-title"><h1>指导教师问卷统计</h1><button class="btn ghost sm" type="button" data-refresh>刷新</button></div>
    <div data-summary class="row wrap" style="margin-bottom:14px"></div>
    <div class="split">
      <section class="card panel">
        <div class="panel-head"><h3>教师平均分排行</h3></div>
        <div data-teachers><div class="empty">加载中…</div></div>
      </section>
      <section class="card panel">
        <div class="panel-head"><h3>逐题统计</h3></div>
        <div data-questions><div class="empty">加载中…</div></div>
      </section>
    </div>
    <section class="card panel" style="margin-top:14px">
      <div class="panel-head"><h3>最近答卷</h3></div>
      <div data-recent><div class="empty">加载中…</div></div>
    </section>`

  const summary = qs<HTMLElement>(root, '[data-summary]')
  const teachers = qs<HTMLElement>(root, '[data-teachers]')
  const questions = qs<HTMLElement>(root, '[data-questions]')
  const recent = qs<HTMLElement>(root, '[data-recent]')

  /** 拉取 /admin/survey/stats 并渲染汇总卡、教师排行、逐题统计与最近答卷；失败在教师排行区提示。 */
  async function load(): Promise<void> {
    try {
      const data = await api<StatsResponse>('/admin/survey/stats')
      summary.innerHTML = `
        <div class="card card-pad" style="min-width:150px"><div class="muted small">总体平均分</div><div style="font-size:24px;font-weight:600">${esc(String(data.overallAvgScore ?? '0'))}</div></div>
        <div class="card card-pad" style="min-width:150px"><div class="muted small">答卷数量</div><div style="font-size:24px;font-weight:600">${esc(String(data.submissionCount ?? 0))}</div></div>
        <div class="card card-pad" style="min-width:150px"><div class="muted small">问卷题目</div><div style="font-size:24px;font-weight:600">${esc(String(data.questionCount ?? 0))}</div></div>`
      teachers.innerHTML = data.teachers.length
        ? `<table class="sv-table"><thead><tr><th>教师</th><th>平均分</th><th>评价人数</th></tr></thead><tbody>
            ${data.teachers.map((t) => `<tr><td>${esc(t.teacherName || t.teacherId)}</td><td>${esc(String(t.avgScore))}</td><td>${esc(String(t.submissionCount))}</td></tr>`).join('')}
          </tbody></table>`
        : '<div class="empty">暂无评价数据</div>'
      questions.innerHTML = data.questions.length
        ? data.questions.map((q) => `<div class="card card-pad" style="margin-bottom:10px">
            <div class="row between"><strong>${esc(q.title)}</strong><span class="badge">${esc(KIND_LABEL[q.kind] || q.kind)}</span></div>
            <div class="muted small" style="margin:6px 0">作答 ${esc(String(q.answerCount))} 次${q.kind === 'TEXT' ? '' : ` · 本题平均 ${esc(String(q.avgScore))} 分`}</div>
            ${q.optionStats.map((opt) => `<div class="muted small">${esc(opt.label)}（${esc(String(opt.score))} 分）：${esc(String(opt.count))} 人次，占比 ${esc(String(opt.rate))}%</div>`).join('')}
            ${q.textAnswers.length ? `<div class="field" style="margin-top:8px"><label>学生意见</label>${q.textAnswers.map((text) => `<div class="muted small">· ${esc(text)}</div>`).join('')}</div>` : ''}
          </div>`).join('')
        : '<div class="empty">管理员尚未配置题目</div>'
      recent.innerHTML = data.recent.length
        ? `<table class="sv-table"><thead><tr><th>学生</th><th>平均分</th><th>提交时间</th></tr></thead><tbody>
            ${data.recent.map((r) => `<tr><td>${esc(r.studentName || r.id)}</td><td>${esc(String(r.avgScore))}</td><td>${esc(r.submittedAt)}</td></tr>`).join('')}
          </tbody></table>`
        : '<div class="empty">暂无答卷</div>'
    } catch (err) {
      teachers.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  // 点击刷新重新拉取统计。
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  void load()
  return () => {}
}

