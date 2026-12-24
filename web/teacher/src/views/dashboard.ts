/** 教师端工作台（#/dashboard）：按当前教师届别统计所带学生、待指导处理数、归档数与阶段分布，并提供快捷入口与所带学生前 12 条概览。 */
import { api, toList } from '../api/http'
import { filterPapers, normalizePaper } from '../models'
import { currentMe } from '../store/auth'
import { stageName, STAGES } from '../stages'
import { errorText, esc, qs } from '../ui/dom'

// 处于这些提交节点的论文需要教师介入审核或指导。
const REVIEW_STAGES = new Set(['PROPOSAL_SUBMIT', 'MIDTERM_SUBMIT', 'DRAFT_SUBMIT', 'REVISION_SUBMIT', 'FINAL_SUBMIT'])

/** 渲染工作台骨架并异步加载论文列表；统计卡与表格行均可跳转到论文指导或过程审核页。 */
export default function render(root: HTMLElement): void {
  const me = currentMe()
  // 页面骨架：问候语、统计卡、阶段分布与快捷入口。
  root.innerHTML = `<div class="hello">
      <div><h2>你好，${esc(me?.name || '教师')}</h2>
        <p class="muted small">查看所带学生的论文进度与待处理事项</p></div>
      <div class="row"><a class="btn primary" href="#/review">前往审核</a><a class="btn" href="#/ai">智能助手</a></div>
    </div>
    <div class="stat-grid" data-stats></div>
    <div class="dash-grid">
      <div class="card panel">
        <div class="panel-head"><h3>阶段分布</h3><span class="muted small">按论文当前节点统计</span></div>
        <div class="bars" data-bars></div>
      </div>
      <div class="card panel">
        <div class="panel-head"><h3>快捷入口</h3></div>
        <div class="quick" style="padding:0 0 0 2px">
          <div class="quick-item"><span>论文指导列表</span><a href="#/papers">查看</a></div>
          <div class="quick-item"><span>过程审核与批注</span><a href="#/review">处理</a></div>
          <div class="quick-item"><span>论文与答辩成绩</span><a href="#/score">录入</a></div>
          <div class="quick-item"><span>智能助手</span><a href="#/ai">对话</a></div>
        </div>
      </div>
    </div>
    <div class="card panel" style="margin-top:16px">
      <div class="panel-head"><h3>所带学生</h3><span class="muted small" data-subtitle></span></div>
      <div class="table-wrap" data-table></div>
    </div>`

  // ---- 加载论文并按届别汇总 ----
  void (async () => {
    const stats = qs<HTMLElement>(root, '[data-stats]')
    const bars = qs<HTMLElement>(root, '[data-bars]')
    const table = qs<HTMLElement>(root, '[data-table]')
    try {
      const payload = await api<unknown>('/teacher/papers')
      const papers = toList<unknown>(payload).map(normalizePaper)
      const activeCohort = me?.cohort || ''
      const current = activeCohort ? filterPapers(papers, { cohort: activeCohort, departmentId: '', stageCode: '' }) : papers
      const archived = current.filter((item) => item.stageCode === 'ARCHIVE' || item.status.includes('归档')).length
      const waiting = current.filter((item) => REVIEW_STAGES.has(item.stageCode)).length
  // ---- 渲染统计卡与阶段分布条 ----
      stats.innerHTML = [
        { label: '所带学生', value: String(current.length), link: '#/papers' },
        { label: '待指导处理', value: String(waiting), link: '#/review' },
        { label: '已归档', value: String(archived), link: '#/papers' },
        { label: '覆盖阶段', value: String(new Set(current.map((item) => item.stageCode)).size), link: '#/papers' }
      ].map((card) => `<a class="card stat-card" href="${esc(card.link)}">
        <div class="label">${esc(card.label)}</div><div class="value">${esc(card.value)}</div></a>`).join('')

      const counts = new Map<string, number>()
      for (const paper of current) {
        const code = paper.stageCode || '未开始'
        counts.set(code, (counts.get(code) || 0) + 1)
      }
      const max = Math.max(1, ...counts.values())
      bars.innerHTML = STAGES.filter((stage) => (counts.get(stage.code) || 0) > 0).map((stage) => {
        const count = counts.get(stage.code) || 0
        const width = Math.round(count / max * 100)
        return `<div class="bar-line"><span class="bar-label">${esc(stage.name)}</span>
          <div class="bar-track"><div class="bar-fill" style="width:${width}%"></div></div>
          <span class="bar-value">${esc(count)}</span></div>`
      }).join('') || '<div class="empty">暂无论文数据</div>'

  // ---- 渲染所带学生表格（最多 12 条） ----
      qs<HTMLElement>(root, '[data-subtitle]').textContent = current.length ? `共 ${current.length} 篇` : ''
      table.innerHTML = current.length
        ? `<table class="data"><thead><tr><th>学生</th><th>学号</th><th>论文题目</th><th>当前阶段</th><th>操作</th></tr></thead>
          <tbody>${current.slice(0, 12).map((paper) => `<tr>
            <td>${esc(paper.studentName)}</td><td>${esc(paper.studentNo)}</td>
            <td class="wrap">${esc(paper.title)}</td>
            <td><span class="badge grey">${esc(paper.stageName || stageName(paper.stageCode))}</span></td>
            <td><a class="btn sm" href="#/papers?id=${esc(encodeURIComponent(paper.id))}">详情</a></td>
          </tr>`).join('')}</tbody></table>`
        : '<div class="empty">暂无所带学生论文</div>'
  // ---- 接口失败兜底展示 ----
    } catch (error) {
      stats.innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
      bars.innerHTML = '<div class="empty">暂无阶段数据</div>'
      table.innerHTML = ''
    }
  })()
}
