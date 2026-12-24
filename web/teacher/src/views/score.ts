/** 教师端成绩录入页（#/score）：为所带学生录入论文与答辩成绩（各 0~100），总评按论文 40% + 答辩 60% 实时换算等级并提交保存。 */
import { api, asRecord, pick, str, toList } from '../api/http'
import { normalizePaper, type PaperItem } from '../models'
import { errorText, esc, qs, toast } from '../ui/dom'

/** 按总评分数换算五档等级，90 分及以上为优秀，60 分以下为不及格。 */
function gradeOf(score: number): string {
  if (score >= 90) return '优秀'
  if (score >= 80) return '良好'
  if (score >= 70) return '中等'
  if (score >= 60) return '及格'
  return '不及格'
}

/** 渲染学生列表与成绩表单；表单仅在两项成绩均为 0~100 的有限数值时才允许提交。 */
export default function render(root: HTMLElement): void {
  // 页面骨架：左侧学生列表与右侧成绩表单。
  root.innerHTML = `<div class="page-title"><h1>成绩录入</h1><span class="muted small">总评按论文成绩 40% 与答辩成绩 60% 计算</span></div>
    <div class="split">
      <div class="card panel">
        <div class="panel-head"><h3>所带学生</h3></div>
        <input class="input" data-search placeholder="搜索学生姓名或学号" style="margin-bottom:10px" />
        <div class="pick-list" data-papers><div class="empty">加载中…</div></div>
      </div>
      <div class="card panel" data-form-area><div class="empty">请选择一位学生</div></div>
    </div>`

  let papers: PaperItem[] = []
  let rawById = new Map<string, Record<string, unknown>>()
  let selectedId = ''
  const search = qs<HTMLInputElement>(root, '[data-search]')

  // ---- 学生列表绘制 ----
  /** 按姓名、学号或题目过滤学生并标记当前选中项。 */
  function drawPapers(): void {
    const keyword = search.value.trim().toLowerCase()
    const list = keyword
      ? papers.filter((item) => (item.studentName + item.studentNo + item.title).toLowerCase().includes(keyword))
      : papers
    qs<HTMLElement>(root, '[data-papers]').innerHTML = list.length
      ? list.map((item) => `<button class="pick-item ${item.id === selectedId ? 'on' : ''}" type="button" data-pick="${esc(item.id)}">
          <span class="name">${esc(item.studentName)} <span class="muted small">${esc(item.studentNo)}</span></span>
          <span class="desc">${esc(item.title)}</span>
        </button>`).join('')
      : '<div class="empty">暂无学生</div>'
  }

  // ---- 成绩表单与总评实时计算 ----
  /** 从原始论文记录回填已有成绩与评语，输入变化时实时计算总评与等级；提交前再次校验两项成绩均在 0~100 区间，保存期间禁用提交按钮。 */
  function drawForm(): void {
    const holder = qs<HTMLElement>(root, '[data-form-area]')
    const paper = papers.find((item) => item.id === selectedId)
    if (!paper) {
      holder.innerHTML = '<div class="empty">请选择一位学生录入成绩</div>'
      return
    }
    const raw = rawById.get(paper.id) || {}
    const record = asRecord(raw.score ?? raw.dissertationScore ?? raw)
    const thesis = pick(record, 'thesisScore', 'thesis_score')
    const defense = pick(record, 'defenseScore', 'defense_score')
    const existingComment = str(pick(record, 'comment', 'remark'))
    holder.innerHTML = `<div class="panel-head"><div><h3>${esc(paper.studentName)} · ${esc(paper.studentNo)}</h3>
        <div class="muted small">${esc(paper.title)}</div></div></div>
      <form data-score-form>
        <div class="form-grid">
          <div class="field"><label for="thesis-score">论文成绩</label>
            <input id="thesis-score" class="input" name="thesisScore" type="number" step="0.1" min="0" max="100" required value="${esc(thesis ?? '')}" placeholder="0 至 100" />
          </div>
          <div class="field"><label for="defense-score">答辩成绩</label>
            <input id="defense-score" class="input" name="defenseScore" type="number" step="0.1" min="0" max="100" required value="${esc(defense ?? '')}" placeholder="0 至 100" />
          </div>
          <div class="field full"><label for="score-comment">评语</label>
            <textarea id="score-comment" class="textarea" name="comment" placeholder="填写论文与答辩评价">${esc(existingComment)}</textarea>
          </div>
        </div>
        <div class="score-preview">
          <span class="muted">自动计算总评</span>
          <span class="big" data-total>0.0</span>
          <span class="badge ok" data-grade>待计算</span>
        </div>
        <div class="row"><button class="btn primary" type="submit">保存成绩</button>
          <span class="muted small">录入后自动换算等级</span></div>
      </form>`
    const form = qs<HTMLFormElement>(holder, '[data-score-form]')
    // ---- 总评实时计算 ----
    const update = (): void => {
      const data = new FormData(form)
      const t = Number(data.get('thesisScore'))
      const d = Number(data.get('defenseScore'))
      const valid = Number.isFinite(t) && Number.isFinite(d) && String(data.get('thesisScore')) !== '' && String(data.get('defenseScore')) !== ''
      const total = valid ? t * 0.4 + d * 0.6 : 0
      qs<HTMLElement>(form, '[data-total]').textContent = valid ? total.toFixed(1) : '—'
      const grade = qs<HTMLElement>(form, '[data-grade]')
      grade.textContent = valid ? gradeOf(total) : '待计算'
    }
    update()
    form.addEventListener('input', update)
    // ---- 提交成绩 ----
    form.addEventListener('submit', async (event) => {
      event.preventDefault()
      const data = new FormData(form)
      const thesisScore = Number(data.get('thesisScore'))
      const defenseScore = Number(data.get('defenseScore'))
      if (!Number.isFinite(thesisScore) || !Number.isFinite(defenseScore)
        || thesisScore < 0 || thesisScore > 100 || defenseScore < 0 || defenseScore > 100) {
        toast('成绩需在 0 至 100 之间', 'error')
        return
      }
      const submit = qs<HTMLButtonElement>(form, 'button[type="submit"]')
      submit.disabled = true
      try {
        await api<unknown>('/teacher/score', {
          method: 'POST',
          body: {
            paperId: paper.id,
            thesisScore,
            defenseScore,
            comment: String(data.get('comment') || '').trim()
          }
        })
        toast('成绩已保存', 'success')
      } catch (error) {
        toast(errorText(error), 'error')
      } finally {
        submit.disabled = false
      }
    })
  }

  // ---- 学生选择与搜索事件 ----
  qs<HTMLElement>(root, '[data-papers]').addEventListener('click', (event) => {
    const button = (event.target as HTMLElement).closest<HTMLButtonElement>('[data-pick]')
    if (button) {
      selectedId = button.dataset.pick || ''
      drawPapers()
      drawForm()
    }
  })
  search.addEventListener('input', drawPapers)

  // ---- 初始加载论文与原始成绩 ----
  void (async () => {
    try {
      const payload = await api<unknown>('/teacher/papers')
      const list = toList<unknown>(payload)
      papers = list.map(normalizePaper)
      rawById = new Map(list.map((item) => [normalizePaper(item).id, asRecord(item)]))
      selectedId = papers[0]?.id || ''
      drawPapers()
      drawForm()
    } catch (error) {
      qs<HTMLElement>(root, '[data-papers]').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
    }
  })()
}
