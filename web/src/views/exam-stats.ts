/** 考试成绩与标注（/#/exam-stats）：按试卷筛选作答统计、逐题正确率与可用于最终评分标注的成绩。 */
import { api } from '../api/http'
import { esc, errorText, qs } from '../ui/dom'

// ---- 响应数据结构 ----
interface PaperOption {
  /** 试卷下拉选项。 */
  id: string
  title: string
}

/** 单份答卷明细。 */
interface AttemptRow {
  id: string
  paperId: string
  studentName: string
  objectiveScore: string | number
  totalScore: string | number
  submittedAt: string
}

/** 逐题作答与正确率统计。 */
interface QuestionStat {
  id: string
  title: string
  kind: string
  score: string | number
  answerCount: number
  correctCount: number
  correctRate: string | number
  avgScore: string | number
}

/** 可计入最终评分的成绩行，含占比与补考折算。 */
interface MarkRow {
  paperId: string
  paperTitle: string
  studentId: string
  studentName: string
  rawScore: string | number
  fullScore: string | number
  examScore: string | number
  scoreRatio: string | number
  retakeRatio: string | number
  retakeOfPaperId: string
  contribution: string | number
  submittedAt: string
}

/** 渲染统计页：切换试卷筛选或点击刷新时并行拉取统计与最终评分清单，异常在答卷区显示。 */
export default function render(root: HTMLElement): () => void {
  let papers: PaperOption[] = []
  let filterId = ''

  // ---- 页面骨架与数据容器 ----
  root.innerHTML = `<div class="page-title"><h1>考试成绩与标注</h1>
    <div class="row" style="gap:8px">
      <select class="select" data-filter><option value="">全部试卷</option></select>
      <button class="btn ghost sm" type="button" data-refresh>刷新</button>
    </div>
  </div>
  <div class="row" style="gap:12px;margin-bottom:14px">
    <div class="card card-pad" style="flex:1"><div class="muted small">作答份数</div><div class="kpi" data-count>0</div></div>
    <div class="card card-pad" style="flex:1"><div class="muted small">平均分</div><div class="kpi" data-avg>-</div></div>
    <div class="card card-pad" style="flex:1"><div class="muted small">及格人数</div><div class="kpi" data-pass>0</div></div>
  </div>
  <div class="split">
    <section class="card panel"><div class="panel-head"><h3>答卷明细</h3></div><div data-attempts><div class="empty">加载中…</div></div></section>
    <section class="card panel"><div class="panel-head"><h3>逐题正确率</h3></div><div data-questions><div class="empty">加载中…</div></div></section>
  </div>
  <section class="card panel" style="margin-top:14px"><div class="panel-head"><h3>可用于最终评分标注的成绩</h3><span class="muted small" data-mark-count></span></div><div data-marks></div></section>`

  const filter = qs<HTMLSelectElement>(root, '[data-filter]')
  const attemptsBox = qs<HTMLElement>(root, '[data-attempts]')
  const questionsBox = qs<HTMLElement>(root, '[data-questions]')
  const marksBox = qs<HTMLElement>(root, '[data-marks]')

  /** 根据当前试卷筛选生成查询串；未选择试卷时返回空串。 */
  function query(): string {
    return filterId ? '?paperId=' + encodeURIComponent(filterId) : ''
  }

  /** 并行拉取 /admin/exam/stats 与 /admin/exam/final-marks 并渲染各区块；首次加载时填充试卷下拉。 */
  async function load(): Promise<void> {
    try {
      const [stats, marks] = await Promise.all([
        api<{ attemptCount: number; avgScore: string | number; passCount: number; attempts: AttemptRow[]; questions: QuestionStat[] }>('/admin/exam/stats' + query()),
        api<{ papers: PaperOption[]; marks: MarkRow[] }>('/admin/exam/final-marks' + query())
      ])
      qs<HTMLElement>(root, '[data-count]').textContent = String(stats.attemptCount)
      qs<HTMLElement>(root, '[data-avg]').textContent = String(stats.avgScore ?? '-')
      qs<HTMLElement>(root, '[data-pass]').textContent = String(stats.passCount)
      attemptsBox.innerHTML = stats.attempts.length ? `<table class="table"><thead><tr><th>学生</th><th>客观分</th><th>总分</th><th>提交时间</th></tr></thead><tbody>
        ${stats.attempts.map((a) => `<tr><td>${esc(a.studentName)}</td><td>${esc(String(a.objectiveScore ?? '-'))}</td><td>${esc(String(a.totalScore ?? '-'))}</td><td>${esc(a.submittedAt)}</td></tr>`).join('')}
      </tbody></table>` : '<div class="empty">暂无答卷</div>'
      questionsBox.innerHTML = stats.questions.length ? `<table class="table"><thead><tr><th>题目</th><th>分值</th><th>作答</th><th>正确率</th></tr></thead><tbody>
        ${stats.questions.map((q) => `<tr><td>${esc(q.title)}</td><td>${esc(String(q.score))}</td><td>${esc(String(q.answerCount))}</td><td>${esc(String(q.correctRate))}%</td></tr>`).join('')}
      </tbody></table>` : '<div class="empty">暂无试题统计</div>'
      qs<HTMLElement>(root, '[data-mark-count]').textContent = `共 ${marks.marks.length} 条`
      marksBox.innerHTML = marks.marks.length ? `<table class="table"><thead><tr><th>试卷</th><th>学生</th><th>原始分</th><th>满分</th><th>占比</th><th>补考折算</th><th>计入分</th><th>提交时间</th></tr></thead><tbody>
        ${marks.marks.map((m) => `<tr><td>${esc(m.paperTitle)}${m.retakeOfPaperId ? '（补考）' : ''}</td><td>${esc(m.studentName)}</td><td>${esc(String(m.rawScore))}</td><td>${esc(String(m.fullScore))}</td><td>${esc(String(m.scoreRatio ?? 100))}%</td><td>${esc(String(m.retakeRatio ?? 1))}</td><td>${esc(String(m.contribution ?? m.examScore))}</td><td>${esc(m.submittedAt)}</td></tr>`).join('')}
      </tbody></table>` : '<div class="empty">暂无启用最终评分标注的试卷成绩</div>'
      if (!papers.length && marks.papers.length) {
        papers = marks.papers
        filter.innerHTML = '<option value="">全部试卷</option>' + papers.map((p) => `<option value="${esc(p.id)}" ${p.id === filterId ? 'selected' : ''}>${esc(p.title)}</option>`).join('')
      }
    } catch (err) {
      attemptsBox.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  // 切换试卷筛选时更新 filterId 并重新加载统计。
  // ---- 筛选与刷新事件 ----
  filter.addEventListener('change', () => {
    filterId = filter.value
    void load()
  })
  // 点击刷新按当前筛选条件重新加载；页面无持续监听，返回空清理函数。
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  void load()
  return () => {}
}
