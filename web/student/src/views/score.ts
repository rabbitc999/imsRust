/** 学生端成绩与等级页（#/score）：读取成绩详情并展示总评、论文/答辩分、评定时间与评语；三项分数均为空时显示「成绩待评定」空态。 */
import { api, asRecord, pick, str, toList } from '../api/http'
import { normalizeScore } from '../models'
import { errorText, esc } from '../ui/dom'

/** 渲染成绩页容器并异步加载成绩，兼容数组、包装对象与平铺字段三种响应形状。 */
export default function render(root: HTMLElement): void {
  root.innerHTML = `<div class="page-title"><h1>成绩与等级</h1><a class="btn sm" href="#/progress">查看过程材料</a></div>
    <div class="card card-pad" data-content><div class="empty">加载中…</div></div>`

  // 异步加载：仅当存在总评或任一单项分数时渲染成绩详情。
  void (async () => {
    const holder = qsContent(root)
    try {
      const payload = await api<unknown>('/student/score')
      const record = asRecord(payload)
      const raw = toList<unknown>(payload)[0] ?? record.score ?? record.dissertationScore ?? payload
      const score = normalizeScore(raw)
      const source = asRecord(raw)
      const total = str(pick(source, 'totalScore', 'total_score', 'comprehensiveScore', 'comprehensive_score', 'overallScore')) || score.totalScore
      const grade = score.grade || str(pick(source, 'grade', 'level'))
      const hasScore = Boolean(total || score.thesisScore || score.defenseScore)
      if (!hasScore) {
        holder.innerHTML = '<div class="empty">成绩待评定，请留意指导教师与学院通知</div>'
        return
      }
      holder.innerHTML = `<div class="score-preview">
          <span class="muted">总评成绩</span>
          <span class="big">${esc(total || '—')}</span>
          <span class="badge ok">${esc(grade || '待评定')}</span>
        </div>
        <div class="kv-grid" style="margin-bottom:16px">
          <div><div class="muted small">论文成绩</div><div>${esc(score.thesisScore || '—')}</div></div>
          <div><div class="muted small">答辩成绩</div><div>${esc(score.defenseScore || '—')}</div></div>
          <div><div class="muted small">评定时间</div><div>${esc(score.assessedAt || '—')}</div></div>
          <div><div class="muted small">评定状态</div><div>${esc(score.status || '已评定')}</div></div>
        </div>
        <div class="field" style="margin-bottom:0"><label>评语</label>
          <p>${esc(score.comment || '暂无评语')}</p></div>`
    } catch (error) {
      holder.innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
    }
  })()
}

/** 获取必需的成绩容器，缺失时抛出明确错误便于定位模板问题。 */
function qsContent(root: HTMLElement): HTMLElement {
  const found = root.querySelector<HTMLElement>('[data-content]')
  if (!found) throw new Error('页面缺少成绩容器')
  return found
}
