/** 学生端工作台（#/dashboard）：汇总本人论文的 14 节点完成度、待提交/待审核数量与总评成绩，并展示首个待办事项及跳转链接；单个接口失败时按空数据处理，不阻塞整体渲染。 */
import { api, asRecord, pick, str, toList } from '../api/http'
import { normalizePaper, normalizeProgress, normalizeScore } from '../models'
import { currentMe } from '../store/auth'
import { canSubmit, stageName, STAGES, statusLabel } from '../stages'
import { esc, qs } from '../ui/dom'

/** 以列表形式安全读取接口；请求失败返回空数组，避免一个接口异常拖垮工作台。 */
async function loadList(path: string): Promise<unknown[]> {
  try {
    return toList<unknown>(await api<unknown>(path))
  } catch {
    return []
  }
}

/** 读取单个对象接口；请求失败返回 null，由调用方按空值兜底。 */
async function loadOne(path: string): Promise<unknown> {
  try {
    return await api<unknown>(path)
  } catch {
    return null
  }
}

/** 渲染工作台骨架并并行加载论文、过程与成绩，按节点状态计算待办后填充统计卡、论文进度与待办区。 */
export default function render(root: HTMLElement): void {
  const me = currentMe()
  // 页面骨架：问候语、统计卡、本人论文与待办提示。
  root.innerHTML = `<div class="hello">
      <div><h2>你好，${esc(me?.name || '同学')}</h2>
        <p class="muted small">查看本人论文进度、待办事项与成绩</p></div>
      <div class="row"><a class="btn primary" href="#/progress">提交材料</a><a class="btn" href="#/ai">智能助手</a></div>
    </div>
    <div class="stat-grid" data-stats></div>
    <div class="dash-grid">
      <div class="card panel">
        <div class="panel-head"><h3>本人论文</h3><a class="btn sm" href="#/progress">查看全部节点</a></div>
        <div data-paper></div>
      </div>
      <div class="card panel">
        <div class="panel-head"><h3>待办提示</h3></div>
        <div data-todo></div>
        <div class="panel-foot" data-todo-link></div>
      </div>
    </div>`

  // ---- 并行加载论文、过程与成绩 ----
  void (async () => {
    const [paperPayload, progressPayload, scorePayload] = await Promise.all([
      loadOne('/student/paper'),
      loadList('/student/progress'),
      loadOne('/student/score')
    ])
    const paperList = Array.isArray(paperPayload) ? paperPayload : [paperPayload]
    const paper = normalizePaper(toList<unknown>(paperList)[0] ?? paperPayload)
    const progress = progressPayload.map((raw) => normalizeProgress(raw, paper.id))
    const byStage = new Map<string, (typeof progress)[number]>()
    for (const item of progress) if (item.stageCode) byStage.set(item.stageCode, item)
    const score = normalizeScore(scorePayload)
    const scoreRecord = asRecord(scorePayload)
    const scoreNested = asRecord(scoreRecord.score ?? scoreRecord.dissertationScore ?? scoreRecord)
    const total = str(pick(scoreNested, 'totalScore', 'total_score', 'comprehensiveScore', 'comprehensive_score', 'overallScore')
      ?? pick(scoreRecord, 'totalScore', 'total_score'))

  // ---- 按 14 个节点统计完成度与首个待办 ----
    let doneCount = 0
    let submitCount = 0
    let reviewCount = 0
    let firstTodo: { title: string; message: string; tone: string } | null = null
    for (const stage of STAGES) {
      const status = statusLabel(byStage.get(stage.code)?.status || (paper.stageCode === stage.code ? 'PENDING_REVIEW' : '')).label
      if (status === '已完成') doneCount += 1
      if (canSubmit(byStage.get(stage.code)?.status || '')) {
        submitCount += 1
        if (!firstTodo) firstTodo = {
          title: stage.name,
          message: byStage.get(stage.code)?.reviewComment || '请提交该阶段的过程材料',
          tone: 'warn'
        }
      }
      if (status === '待审核') {
        reviewCount += 1
        if (!firstTodo) firstTodo = {
          title: stage.name,
          message: '材料已提交，等待指导教师审核',
          tone: 'ok'
        }
      }
    }

  // ---- 渲染统计卡与论文完成度 ----
    qs<HTMLElement>(root, '[data-stats]').innerHTML = [
      { label: '已完成节点', value: `${doneCount} / ${STAGES.length}` },
      { label: '待提交', value: String(submitCount) },
      { label: '待审核', value: String(reviewCount) },
      { label: '总评成绩', value: total || '待评定' }
    ].map((card) => `<div class="card stat-card">
      <div class="label">${esc(card.label)}</div><div class="value">${esc(card.value)}</div></div>`).join('')

    const currentName = paper.stageName || stageName(paper.stageCode)
    const percent = Math.round(doneCount / STAGES.length * 100)
    qs<HTMLElement>(root, '[data-paper]').innerHTML = `<div class="kv-grid" style="margin-bottom:14px">
        <div><div class="muted small">论文题目</div><div><strong>${esc(paper.title)}</strong></div></div>
        <div><div class="muted small">指导教师</div><div>${esc(paper.teacherName)}</div></div>
        <div><div class="muted small">届别与院系</div><div>${esc(paper.cohort || '—')} · ${esc(paper.departmentName)}</div></div>
        <div><div class="muted small">当前阶段</div><div><span class="badge">${esc(currentName)}</span></div></div>
      </div>
      <div class="bar-line"><span class="bar-label">完成度</span>
        <div class="bar-track"><div class="bar-fill" style="width:${percent}%"></div></div>
        <span class="bar-value">${percent}%</span></div>`

  // ---- 渲染待办区与成绩等级入口 ----
    const todo = qs<HTMLElement>(root, '[data-todo]')
    if (firstTodo) {
      todo.innerHTML = `<div class="stage-item active">
          <div class="stage-meta grow"><span class="title">${esc(firstTodo.title)}</span>
            <span class="sub">${esc(firstTodo.message)}</span></div>
          <span class="badge ${esc(firstTodo.tone)}">${firstTodo.tone === 'warn' ? '待处理' : '审核中'}</span>
        </div>`
      qs<HTMLElement>(root, '[data-todo-link]').innerHTML = '<a href="#/progress">前往过程材料 →</a>'
    } else {
      todo.innerHTML = `<div class="empty" style="padding:22px 0">当前没有待办事项</div>`
      qs<HTMLElement>(root, '[data-todo-link]').innerHTML = score.grade
        ? `成绩等级：${esc(score.grade)} · <a href="#/score">查看成绩单</a>`
        : '<a href="#/progress">查看过程材料 →</a>'
    }
  })()
}
