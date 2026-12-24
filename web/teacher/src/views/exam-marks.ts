/** 教师端答卷评阅与评分页（#/exam-marks）：主观题评分、不出卷直给满分/零分、远程答辩判定与最终评分标注；直评分和最终标注仅针对启用 useForFinalScore 的试卷，最终标注按届别比例折算且计入分以 100 为上限。 */
import { api } from '../api/http'
import { esc, errorText, qs, toast } from '../ui/dom'

// ---- 数据接口类型 ----
/** 可供筛选的试卷及其是否启用最终评分标注。 */
interface PaperOption {
  id: string
  title: string
  useForFinalScore: boolean
}

/** 学生主观题作答与已评分数。 */
interface SubjectiveAnswer {
  id: string
  questionId: string
  textAnswer: string
  score: string | number
  correct: boolean
}

/** 一份已提交答卷及其客观分、总分与主观题列表。 */
interface AttemptRow {
  id: string
  paperId: string
  paperTitle: string
  studentId: string
  studentName: string
  objectiveScore: string | number
  totalScore: string | number
  submittedAt: string
  subjectiveAnswers: SubjectiveAnswer[]
}

/** 教师不出卷直接给出的满分或零分记录。 */
interface DirectScore {
  id: string
  paperId: string
  studentId: string
  studentName: string
  scoreMode: string
  score: string | number
  remark: string
}

/** 远程答辩待判定答卷与得分信息。 */
interface ReviewRow {
  attemptId: string
  paperId: string
  paperTitle: string
  studentId: string
  studentName: string
  rawScore: string | number
  fullScore: string | number
  examScore: string | number
  defenseResult: string
  defenseRemark: string
  submittedAt: string
}

/** 最终评分标注行，包含占比、补考折算与封顶标记。 */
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
  rawWeightedScore: string | number
  capped: boolean
  breakdown: Array<{ paperTitle: string; scoreRatio: string | number; retakeRatio: string | number; contribution: string | number }>
}

/** 可选择的学生基本信息。 */
interface StudentOption {
  id: string
  name: string
  studentNo: string
  cohort: number
}

const RESULT_LABEL: Record<string, string> = { PENDING: '待判定', PASSED: '通过', FAILED: '未通过' }

// ---- 视图实现 ----
/** 渲染答卷评阅、直评分、答辩判定与最终标注四个分区；所有写操作成功后重新加载分区，避免展示旧分数。 */
export default function render(root: HTMLElement): () => void {
  // 按试卷筛选的当前状态。
  let papers: PaperOption[] = []
  let students: StudentOption[] = []
  let filterId = ''

  // 页面骨架与分区容器。
  root.innerHTML = `<div class="page-title"><h1>答卷评阅与评分</h1>
    <div class="row" style="gap:8px">
      <select class="select" data-filter><option value="">全部试卷</option></select>
      <button class="btn ghost sm" type="button" data-refresh>刷新</button>
    </div>
  </div>
  <section class="card panel" style="margin-bottom:14px"><div class="panel-head"><h3>答卷与主观题评分</h3></div><div data-attempts><div class="empty">加载中…</div></div></section>
  <div class="split">
    <section class="card panel">
      <div class="panel-head"><h3>不出卷直给满分或零分</h3></div>
      <div class="row" style="gap:8px;margin-bottom:10px">
        <select class="select grow" data-direct-paper><option value="">选择启用最终标注的试卷</option></select>
      </div>
      <div class="field" style="margin-bottom:10px">
        <label for="direct-student">选择所带学生</label>
        <select id="direct-student" class="select em-direct-student" data-direct-student><option value="">选择所带学生</option></select>
      </div>
      <div class="row" style="gap:8px;margin-bottom:10px">
        <select class="select em-direct-mode" data-direct-mode><option value="FULL">满分</option><option value="ZERO">零分</option></select>
        <button class="btn primary sm" type="button" data-direct-save>保存</button>
      </div>
      <div data-directs></div>
    </section>
    <section class="card panel">
      <div class="panel-head"><h3>远程答辩判定</h3></div>
      <div data-reviews><div class="empty">加载中…</div></div>
    </section>
  </div>
  <section class="card panel" style="margin-top:14px">
    <div class="panel-head"><h3>最终评分标注</h3><span class="muted small">把考试得分记入毕业论文成绩，并按所在届别比例计算总评</span></div>
    <div class="row" style="gap:8px;margin-bottom:10px">
      <select class="select grow" data-mark-paper><option value="">选择启用最终标注的试卷</option></select>
      <button class="btn primary sm" type="button" data-mark-save>标注所带学生</button>
    </div>
    <div data-marks></div>
  </section>`

  const filter = qs<HTMLSelectElement>(root, '[data-filter]')
  const directPaper = qs<HTMLSelectElement>(root, '[data-direct-paper]')
  const directStudent = qs<HTMLSelectElement>(root, '[data-direct-student]')
  const directMode = qs<HTMLSelectElement>(root, '[data-direct-mode]')
  const markPaper = qs<HTMLSelectElement>(root, '[data-mark-paper]')

  // ---- 查询参数与下拉选项 ----
  /** 按当前试卷筛选生成 ?paperId= 查询串，未筛选时返回空串。 */
  function query(): string {
    return filterId ? '?paperId=' + encodeURIComponent(filterId) : ''
  }

  /** 填充试卷筛选、启用最终标注的试卷以及所带学生下拉选项。 */
  function drawOptions(): void {
    const paperOpts = '<option value="">全部试卷</option>' + papers.map((p) => `<option value="${esc(p.id)}" ${p.id === filterId ? 'selected' : ''}>${esc(p.title)}</option>`).join('')
    filter.innerHTML = paperOpts
    const marked = papers.filter((p) => p.useForFinalScore)
    const markedOpts = '<option value="">选择启用最终标注的试卷</option>' + marked.map((p) => `<option value="${esc(p.id)}">${esc(p.title)}</option>`).join('')
    directPaper.innerHTML = markedOpts
    markPaper.innerHTML = markedOpts
    directStudent.innerHTML = '<option value="">选择所带学生</option>' + students.map((s) => `<option value="${esc(s.id)}">${esc(s.name)}（${esc(s.studentNo)}）</option>`).join('')
  }

  // ---- 基础数据加载与分区刷新 ----
  /** 并行加载试卷与学生后重绘所有下拉选项并刷新四个数据分区。 */
  async function load(): Promise<void> {
    try {
      const [paperData, studentData] = await Promise.all([
        api<{ papers: PaperOption[] }>('/teacher/exam/papers'),
        api<{ students: StudentOption[] }>('/teacher/exam/students')
      ])
      papers = paperData.papers || []
      students = studentData.students || []
      drawOptions()
      await loadSections()
    } catch (err) {
      qs<HTMLElement>(root, '[data-attempts]').innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 并行拉取答卷、直评分、答辩判定与最终标注并分别渲染绑定操作按钮，是页面各写操作后的统一刷新入口。 */
  async function loadSections(): Promise<void> {
    const [attempts, directs, reviews, marks] = await Promise.all([
      api<{ attempts: AttemptRow[] }>('/teacher/exam/attempts' + query()),
      api<{ directScores: DirectScore[] }>('/teacher/exam/direct-scores' + (filterId ? '?paperId=' + encodeURIComponent(filterId) : '')),
      api<{ reviews: ReviewRow[] }>('/teacher/exam/defense/reviews' + query()),
      api<{ marks: MarkRow[] }>('/teacher/exam/final-marks' + query())
    ])
    const attemptsBox = qs<HTMLElement>(root, '[data-attempts]')
    // ---- 答卷与主观题评分 ----
    attemptsBox.innerHTML = attempts.attempts.length ? attempts.attempts.map((a) => `<div class="card card-pad" style="margin-bottom:10px">
      <div class="row" style="justify-content:space-between;align-items:center">
        <strong>${esc(a.studentName)}</strong>
        <span class="badge">${esc(a.paperTitle)} · ${esc(String(a.totalScore ?? '-'))} 分</span>
      </div>
      <div class="muted small" style="margin-top:4px">提交时间 ${esc(a.submittedAt)} · 客观分 ${esc(String(a.objectiveScore ?? '-'))}</div>
      ${a.subjectiveAnswers.map((ans) => `<div class="row" style="margin-top:8px;gap:8px;align-items:center">
        <span class="grow">${esc(ans.textAnswer)}</span>
        <input class="input" style="width:90px" type="number" min="0" max="100" step="0.1" value="${esc(String(ans.score ?? ''))}" data-grade-score="${esc(ans.id)}" />
        <button class="btn primary sm" type="button" data-grade="${esc(ans.id)}">评分</button>
      </div>`).join('')}
    </div>`).join('') : '<div class="empty">暂无答卷</div>'
    // ---- 主观题评分提交 ----
    attemptsBox.querySelectorAll<HTMLButtonElement>('[data-grade]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.dataset.grade || ''
        const input = attemptsBox.querySelector<HTMLInputElement>(`[data-grade-score="${id}"]`)
        try {
          await api('/teacher/exam/grade', { method: 'POST', body: { id, score: Number(input?.value || 0) } })
          toast('主观题评分已保存', 'success')
          await loadSections()
        } catch (err) {
          toast(errorText(err), 'error')
        }
      })
    })

    // ---- 直评分记录与撤销 ----
    qs<HTMLElement>(root, '[data-directs]').innerHTML = directs.directScores.length ? `<table class="data"><thead><tr><th>学生</th><th>试卷</th><th>方式</th><th>分数</th><th>说明</th><th>操作</th></tr></thead><tbody>
      ${directs.directScores.map((d) => `<tr><td>${esc(d.studentName)}</td><td>${esc(papers.find((p) => p.id === d.paperId)?.title || '')}</td>
      <td>${d.scoreMode === 'FULL' ? '满分' : '零分'}</td><td>${esc(String(d.score))}</td><td>${esc(d.remark)}</td>
      <td><button class="btn ghost sm" type="button" data-del-direct="${esc(d.paperId)}|${esc(d.studentId)}">撤销</button></td></tr>`).join('')}
    </tbody></table>` : '<div class="empty">暂无直评分记录</div>'
    qs<HTMLElement>(root, '[data-directs]').querySelectorAll<HTMLButtonElement>('[data-del-direct]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const parts = (btn.dataset.delDirect || '').split('|')
        try {
          await api('/teacher/exam/direct-scores/' + encodeURIComponent(parts[0] || '') + '/' + encodeURIComponent(parts[1] || ''), { method: 'DELETE' })
          toast('已撤销直评分', 'success')
          await loadSections()
        } catch (err) {
          toast(errorText(err), 'error')
        }
      })
    })

    // ---- 远程答辩判定列表 ----
    qs<HTMLElement>(root, '[data-reviews]').innerHTML = reviews.reviews.length ? reviews.reviews.map((r) => `<div class="card card-pad" style="margin-bottom:8px">
      <div class="row" style="justify-content:space-between;align-items:center"><strong>${esc(r.studentName)}</strong><span class="badge">${esc(RESULT_LABEL[r.defenseResult] || r.defenseResult)}</span></div>
      <div class="muted small" style="margin-top:4px">${esc(r.paperTitle)} · 得分 ${esc(String(r.examScore))} / ${esc(String(r.fullScore))} · ${esc(r.defenseRemark)}</div>
      <div class="row" style="gap:8px;margin-top:8px">
        <button class="btn primary sm" type="button" data-review-pass="${esc(r.attemptId)}">判定通过并写入答辩分</button>
        <button class="btn ghost sm" type="button" data-review-fail="${esc(r.attemptId)}">判定未通过</button>
      </div>
    </div>`).join('') : '<div class="empty">暂无待判定的远程答辩答卷</div>'
    qs<HTMLElement>(root, '[data-reviews]').querySelectorAll<HTMLButtonElement>('[data-review-pass]').forEach((btn) => {
      btn.addEventListener('click', () => void review(btn.dataset.reviewPass || '', true))
    })
    qs<HTMLElement>(root, '[data-reviews]').querySelectorAll<HTMLButtonElement>('[data-review-fail]').forEach((btn) => {
      btn.addEventListener('click', () => void review(btn.dataset.reviewFail || '', false))
    })

    // ---- 最终评分标注预览 ----
    qs<HTMLElement>(root, '[data-marks]').innerHTML = marks.marks.length ? `<table class="data"><thead><tr><th>学生</th><th>试卷</th><th>原始分</th><th>满分</th><th>占比</th><th>补考折算</th><th>计入分</th></tr></thead><tbody>
      ${marks.marks.map((m) => `<tr><td>${esc(m.studentName)}</td><td>${esc(m.paperTitle)}${m.retakeOfPaperId ? '（补考）' : ''}</td><td>${esc(String(m.rawScore))}</td><td>${esc(String(m.fullScore))}</td><td>${esc(String(m.scoreRatio ?? 100))}%</td><td>${esc(String(m.retakeRatio ?? 1))}</td><td>${esc(String(m.contribution ?? m.examScore))}</td></tr>`).join('')}
    </tbody></table>` : '<div class="empty">暂无可标注成绩</div>'
  }

  // ---- 远程答辩判定提交 ----
  /** 提交答辩判定；通过时同时 applyDefenseScore 写入答辩分，未通过仅记录结论，成功后刷新分区。 */
  async function review(attemptId: string, passed: boolean): Promise<void> {
    try {
      await api('/teacher/exam/defense/review', {
        method: 'POST',
        body: { attemptId, passed, applyDefenseScore: passed, remark: passed ? '依据试卷得分通过答辩' : '依据试卷得分未通过答辩' }
      })
      toast('答辩判定已保存', 'success')
      await loadSections()
    } catch (err) {
      toast(errorText(err), 'error')
    }
  }

  // ---- 筛选、刷新与批量标注事件 ----
  // 按试卷筛选后仅刷新四个数据分区，不重建下拉选项。
  filter.addEventListener('change', () => {
    filterId = filter.value
    void loadSections()
  })
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  // 保存直评分：必须同时选定启用最终标注的试卷与学生。
  qs<HTMLButtonElement>(root, '[data-direct-save]').addEventListener('click', async () => {
    const paperId = directPaper.value
    const studentId = directStudent.value
    if (!paperId || !studentId) {
      toast('请选择试卷与学生', 'error')
      return
    }
    try {
      await api('/teacher/exam/direct-scores', {
        method: 'POST',
        body: { paperId, studentId, mode: directMode.value, remark: '教师不出卷评价' }
      })
      toast('直评分已保存', 'success')
      await loadSections()
    } catch (err) {
      toast(errorText(err), 'error')
    }
  })
  // 批量标注所带学生；若部分学生加权分超过 100，提示已按上限计入。
  qs<HTMLButtonElement>(root, '[data-mark-save]').addEventListener('click', async () => {
    if (!markPaper.value) {
      toast('请选择试卷', 'error')
      return
    }
    try {
      const result = await api<{ count: number; marks: MarkRow[] }>('/teacher/exam/final-marks/annotate', {
        method: 'POST',
        body: { paperId: markPaper.value }
      })
      const capped = (result.marks || []).some((m) => m.capped)
      toast(`已标注 ${result.count ?? 0} 名学生${capped ? '；部分学生加权分超过 100，已按上限 100 计入' : ''}`, 'success')
      await loadSections()
    } catch (err) {
      toast(errorText(err), 'error')
    }
  })

  void load()
  return () => {}
}
