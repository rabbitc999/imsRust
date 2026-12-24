/** 教师端过程审核页（#/review，支持 ?id= 指定学生）：左侧搜索所带学生，右侧查看 14 个节点材料并提交通过、驳回或回退意见；驳回与回退必须填写审核意见。 */
import { api, downloadFile, toList } from '../api/http'
import { normalizePaper, normalizeProgress, type PaperItem, type ProgressItem } from '../models'
import { needsReview, stageName, STAGES, statusLabel } from '../stages'
import { errorText, esc, qs, toast } from '../ui/dom'

type Decision = 'APPROVE' | 'REJECT' | 'RETURN'

/** 渲染左右分栏的审核界面并维护所选学生与过程数据；所有审核动作都针对当前选中学生的待审核节点。 */
export default function render(root: HTMLElement, params: Record<string, string>): void {
  // 页面骨架：学生选择列表与审核详情面板。
  root.innerHTML = `<div class="page-title"><h1>过程审核</h1><span class="muted small" data-summary></span></div>
    <div class="split">
      <div class="card panel">
        <div class="panel-head"><h3>所带学生</h3></div>
        <input class="input" data-search placeholder="搜索学生姓名或学号" style="margin-bottom:10px" />
        <div class="pick-list" data-papers><div class="empty">加载中…</div></div>
      </div>
      <div class="card panel" data-detail><div class="empty">请选择一位学生</div></div>
    </div>`

  let papers: PaperItem[] = []
  let selectedId = params.id || ''
  let progress: ProgressItem[] = []
  const search = qs<HTMLInputElement>(root, '[data-search]')

  // ---- 学生列表绘制 ----
  /** 按姓名、学号或题目过滤学生并高亮当前选中项。 */
  function drawPapers(): void {
    const keyword = search.value.trim().toLowerCase()
    const list = keyword
      ? papers.filter((item) => (item.studentName + item.studentNo + item.title).toLowerCase().includes(keyword))
      : papers
    qs<HTMLElement>(root, '[data-papers]').innerHTML = list.length
      ? list.map((item) => `<button class="pick-item ${item.id === selectedId ? 'on' : ''}" type="button" data-pick="${esc(item.id)}">
          <span class="name">${esc(item.studentName)} <span class="muted small">${esc(item.studentNo)}</span></span>
          <span class="desc">${esc(item.title)}</span>
          <span class="small muted">${esc(item.stageName || stageName(item.stageCode))}</span>
        </button>`).join('')
      : '<div class="empty">暂无学生</div>'
  }

  // ---- 过程材料与审核操作绘制 ----
  /** 按节点展示材料、提交说明与审核意见；已过届别的学生只展示归档内容，不显示审核操作。 */
  function drawDetail(): void {
    const holder = qs<HTMLElement>(root, '[data-detail]')
    const paper = papers.find((item) => item.id === selectedId)
    if (!paper) {
      holder.innerHTML = '<div class="empty">请选择一位学生查看过程材料</div>'
      return
    }
    const byStage = new Map<string, ProgressItem>()
    for (const item of progress) if (item.stageCode) byStage.set(item.stageCode, item)
    const pending = progress.filter((item) => needsReview(item.status))
    const locked = paper.reviewLocked
    holder.innerHTML = `<div class="panel-head">
        <div><h3>${esc(paper.studentName)} · ${esc(paper.studentNo)}</h3>
          <div class="muted small">${esc(paper.title)}</div></div>
        <span class="badge ${locked ? 'grey' : pending.length ? 'warn' : 'grey'}">${locked ? '已归档' : pending.length ? `待审核 ${pending.length} 项` : '暂无待审核'}</span>
      </div>
      <div class="stage-list" style="margin-bottom:16px">${STAGES.map((stage, index) => {
        const item = byStage.get(stage.code)
        const status = statusLabel(item?.status || (paper.stageCode === stage.code ? 'PENDING' : ''))
        const cls = status.label === '已完成' ? 'done' : (status.label === '待审核' || status.label === '待修改') ? 'pending' : ''
        const detail = item
          ? [item.attachmentName ? `材料：${item.attachmentName}` : '', item.comment, item.reviewComment ? `审核意见：${item.reviewComment}` : ''].filter(Boolean).join(' · ')
          : ''
        return `<div class="stage-item ${cls}">
          <span class="stage-index">${index + 1}</span>
          <div class="stage-meta grow"><span class="title">${esc(stage.name)}</span>
            <span class="sub">${esc(detail || '尚未提交')}</span></div>
          ${item?.attachmentName && item.id ? `<button class="btn sm" type="button" data-download="${esc(item.id)}">下载</button>` : ''}
          <span class="badge ${esc(status.tone)}">${esc(status.label)}</span>
        </div>`
      }).join('')}</div>
      ${locked
        ? `<div class="muted small" style="padding:10px 0">${esc(paper.reviewLockReason || '该届已过')}，不能审核过程材料</div>`
        : `<div class="field"><label for="review-comment">审核意见</label>
        <textarea id="review-comment" class="textarea" data-comment placeholder="填写审核意见，例如材料需补充的部分"></textarea>
      </div>
      <div class="row wrap" data-actions>
        <button class="btn primary" type="button" data-decision="APPROVE">通过</button>
        <button class="btn danger" type="button" data-decision="REJECT">驳回</button>
        <button class="btn" type="button" data-decision="RETURN">回退</button>
      </div>
      ${pending.length ? '' : '<div class="empty">暂无待审核材料</div>'}`}`
    holder.querySelectorAll<HTMLButtonElement>('[data-download]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const id = encodeURIComponent(btn.dataset.download || '')
        void downloadFile(`/teacher/progress/${id}/download`, '材料信息.pdf')
          .catch((error) => toast(errorText(error), 'error'))
      })
    })
  }

  // ---- 加载所选学生的过程数据 ----
  /** 切换选中学生并拉取其过程记录，请求失败时清空过程列表并提示错误，避免显示上一名学生的材料。 */
  async function loadDetail(id: string): Promise<void> {
    selectedId = id
    drawPapers()
    if (!id) {
      progress = []
      drawDetail()
      return
    }
    try {
      const payload = await api<unknown>(`/teacher/papers/${encodeURIComponent(id)}/progress`)
      progress = toList<unknown>(payload).map((raw) => normalizeProgress(raw, id))
      drawDetail()
    } catch (error) {
      toast(errorText(error), 'error')
      progress = []
      drawDetail()
    }
  }

  // ---- 提交审核结论 ----
  /** 提交通过/驳回/回退决定：驳回与回退需要非空审核意见；提交中禁用三个按钮防止重复审核，成功后重新加载过程数据。 */
  async function submitDecision(decision: Decision): Promise<void> {
    if (!selectedId) return
    const comment = qs<HTMLTextAreaElement>(root, '[data-comment]').value.trim()
    if (decision !== 'APPROVE' && !comment) {
      toast('驳回或回退时请填写审核意见', 'error')
      return
    }
    const buttons = qs<HTMLElement>(root, '[data-actions]').querySelectorAll<HTMLButtonElement>('button')
    buttons.forEach((button) => { button.disabled = true })
    try {
      await api<unknown>(`/teacher/progress/${encodeURIComponent(selectedId)}/review`, {
        method: 'POST',
        body: { decision, comment }
      })
      toast('审核结果已提交', 'success')
      await loadDetail(selectedId)
    } catch (error) {
      toast(errorText(error), 'error')
    } finally {
      buttons.forEach((button) => { button.disabled = false })
    }
  }

  // ---- 列表选择、搜索与审核按钮事件 ----
  qs<HTMLElement>(root, '[data-papers]').addEventListener('click', (event) => {
    const button = (event.target as HTMLElement).closest<HTMLButtonElement>('[data-pick]')
    if (button) void loadDetail(button.dataset.pick || '')
  })
  search.addEventListener('input', drawPapers)
  qs<HTMLElement>(root, '[data-detail]').addEventListener('click', (event) => {
    const button = (event.target as HTMLElement).closest<HTMLButtonElement>('[data-decision]')
    if (button) {
      const decision = button.dataset.decision
      if (decision === 'APPROVE' || decision === 'REJECT' || decision === 'RETURN') void submitDecision(decision)
    }
  })

  // ---- 初始加载学生列表 ----
  void (async () => {
    try {
      const payload = await api<unknown>('/teacher/papers')
      papers = toList<unknown>(payload).map(normalizePaper)
      qs<HTMLElement>(root, '[data-summary]').textContent = `共 ${papers.length} 位学生`
      if (!selectedId) selectedId = papers[0]?.id || ''
      drawPapers()
      if (selectedId) await loadDetail(selectedId)
      else drawDetail()
    } catch (error) {
      qs<HTMLElement>(root, '[data-papers]').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
    }
  })()
}
