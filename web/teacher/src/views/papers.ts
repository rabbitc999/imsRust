/** 教师端论文指导页（#/papers，支持 ?id= 直达详情）：按届别、院系、阶段和关键词筛选论文，点击查看详情弹层并按 14 个节点展示过程材料，可跳转过程审核。 */
import { api, downloadFile, toList } from '../api/http'
import { filterPapers, normalizePaper, normalizeProgress, type PaperItem, type ProgressItem } from '../models'
import { stageName, STAGES, statusLabel } from '../stages'
import { errorText, esc, openModal, qs, toast } from '../ui/dom'

/** 渲染筛选工具栏与论文表格；列表数据在加载完成后触发筛选选项和表格绘制，带 id 参数时自动打开详情弹层。 */
export default function render(root: HTMLElement, params: Record<string, string>): void {
  // 页面骨架与筛选/搜索状态。
  root.innerHTML = `<div class="page-title"><h1>论文指导</h1><span class="muted small" data-count></span></div>
    <div class="card">
      <div class="toolbar">
        <div class="row wrap">
          <select class="select tiny" data-filter="cohort"><option value="">全部届别</option></select>
          <select class="select tiny" data-filter="departmentId"><option value="">全部院系</option></select>
          <select class="select tiny" data-filter="stageCode"><option value="">全部阶段</option></select>
          <button class="btn sm" type="button" data-reset>重置筛选</button>
        </div>
        <span class="grow"></span>
        <input class="input small search" data-search placeholder="搜索学生或题目" />
      </div>
      <div class="table-wrap" data-table><div class="empty">加载中…</div></div>
    </div>`

  let papers: PaperItem[] = []
  const filters = { cohort: '', departmentId: '', stageCode: '' }
  const keywordInput = qs<HTMLInputElement>(root, '[data-search]')

  // ---- 从已加载论文生成筛选项 ----
  /** 根据当前论文集合去重生成届别、院系与阶段下拉选项，避免列出无数据的筛选项。 */
  function fillOptions(): void {
    const cohort = qs<HTMLSelectElement>(root, '[data-filter="cohort"]')
    const dept = qs<HTMLSelectElement>(root, '[data-filter="departmentId"]')
    const stage = qs<HTMLSelectElement>(root, '[data-filter="stageCode"]')
    const cohorts = [...new Set(papers.map((item) => item.cohort).filter(Boolean))].sort()
    const depts = new Map<string, string>()
    for (const item of papers) if (item.departmentId) depts.set(item.departmentId, item.departmentName)
    const stages = [...new Set(papers.map((item) => item.stageCode).filter(Boolean))]
    cohort.innerHTML = '<option value="">全部届别</option>'
      + cohorts.map((value) => `<option value="${esc(value)}">${esc(value)}届</option>`).join('')
    dept.innerHTML = '<option value="">全部院系</option>'
      + Array.from(depts.entries()).map(([id, name]) => `<option value="${esc(id)}">${esc(name)}</option>`).join('')
    stage.innerHTML = '<option value="">全部阶段</option>'
      + stages.map((code) => `<option value="${esc(code)}">${esc(stageName(code))}</option>`).join('')
  }

  // ---- 按筛选条件与关键词重绘列表 ----
  /** 先按三项下拉条件精确过滤，再对学生姓名、学号与题目做大小写不敏感的模糊匹配。 */
  function draw(): void {
    const keyword = keywordInput.value.trim().toLowerCase()
    let visible = filterPapers(papers, filters)
    if (keyword) {
      visible = visible.filter((item) => (item.studentName + item.studentNo + item.title).toLowerCase().includes(keyword))
    }
    qs<HTMLElement>(root, '[data-count]').textContent = `共 ${visible.length} 篇`
    qs<HTMLElement>(root, '[data-table]').innerHTML = visible.length
      ? `<table class="data"><thead><tr><th>学生</th><th>学号</th><th>论文题目</th><th>届别</th><th>院系</th><th>当前阶段</th><th>操作</th></tr></thead>
        <tbody>${visible.map((paper) => `<tr>
          <td>${esc(paper.studentName)}</td><td>${esc(paper.studentNo)}</td>
          <td class="wrap">${esc(paper.title)}</td>
          <td>${esc(paper.cohort)}</td><td>${esc(paper.departmentName)}</td>
          <td><span class="badge grey">${esc(paper.stageName || stageName(paper.stageCode))}</span></td>
          <td class="actions"><button class="btn sm" type="button" data-detail="${esc(paper.id)}">查看详情</button></td>
        </tr>`).join('')}</tbody></table>`
      : '<div class="empty">没有符合条件的论文</div>'
  }

  // ---- 筛选、搜索与详情事件绑定 ----
  for (const key of ['cohort', 'departmentId', 'stageCode'] as const) {
    qs<HTMLSelectElement>(root, `[data-filter="${key}"]`).addEventListener('change', (event) => {
      filters[key] = (event.target as HTMLSelectElement).value
      draw()
    })
  }
  // 重置筛选条件与搜索词。
  qs<HTMLButtonElement>(root, '[data-reset]').addEventListener('click', () => {
    filters.cohort = ''
    filters.departmentId = ''
    filters.stageCode = ''
    keywordInput.value = ''
    for (const key of ['cohort', 'departmentId', 'stageCode'] as const) {
      qs<HTMLSelectElement>(root, `[data-filter="${key}"]`).value = ''
    }
    draw()
  })
  keywordInput.addEventListener('input', draw)
  // 表格事件委托：点击查看详情按钮时打开对应论文弹层。
  qs<HTMLElement>(root, '[data-table]').addEventListener('click', (event) => {
    const target = event.target as HTMLElement
    const button = target.closest<HTMLButtonElement>('[data-detail]')
    if (button) void openDetail(button.dataset.detail || '')
  })

  // ---- 论文详情与 14 个过程节点弹层 ----
  /** 拉取指定论文的过程记录并按 STAGES 顺序展示材料与审核意见；当前节点无记录时按待审核标注，加载失败仅弹出错误提示。 */
  async function openDetail(paperId: string): Promise<void> {
    if (!paperId) return
    const paper = papers.find((item) => item.id === paperId)
    try {
      const payload = await api<unknown>(`/teacher/papers/${encodeURIComponent(paperId)}/progress`)
      const items = toList<unknown>(payload).map((raw) => normalizeProgress(raw, paperId))
      const byStage = new Map<string, ProgressItem>()
      for (const item of items) if (item.stageCode) byStage.set(item.stageCode, item)
      const body = `<div class="kv-grid" style="margin-bottom:14px">
          <div><div class="muted small">学生</div><div>${esc(paper?.studentName || '—')} ${esc(paper?.studentNo || '')}</div></div>
          <div><div class="muted small">届别与院系</div><div>${esc(paper?.cohort || '—')} · ${esc(paper?.departmentName || '—')}</div></div>
          <div class="muted small full">论文题目</div><div class="full" style="grid-column:1/-1">${esc(paper?.title || '—')}</div>
        </div>
        <div class="stage-list">${STAGES.map((stage, index) => {
          const item = byStage.get(stage.code)
          const status = statusLabel(item?.status || (paper?.stageCode === stage.code ? 'PENDING' : ''))
          const active = paper?.stageCode === stage.code ? 'active' : ''
          const cls = status.label === '已完成' ? 'done' : (status.label === '待审核' || status.label === '待修改') ? 'pending' : ''
          const detail = item
            ? [item.attachmentName ? `材料：${item.attachmentName}` : '', item.comment, item.reviewComment ? `审核意见：${item.reviewComment}` : '', item.submittedAt]
              .filter(Boolean).join(' · ')
            : ''
          return `<div class="stage-item ${cls} ${active}">
            <span class="stage-index">${index + 1}</span>
            <div class="stage-meta grow"><span class="title">${esc(stage.name)}</span>
              <span class="sub">${esc(detail || '尚未提交')}</span></div>
            ${item?.attachmentName && item.id ? `<button class="btn sm" type="button" data-download="${esc(item.id)}">下载</button>` : ''}
            <span class="badge ${esc(status.tone)}">${esc(status.label)}</span>
          </div>`
        }).join('')}</div>`
      openModal('论文详情与过程节点', body,
        `${paper?.reviewLocked ? '' : `<a class="btn" href="#/review?id=${esc(encodeURIComponent(paperId))}" data-goto>过程审核</a>`}
         <button class="btn" type="button" data-close-foot>关闭</button>`,
        (mask, close) => {
          qs<HTMLButtonElement>(mask, '[data-close-foot]').addEventListener('click', close)
          const goto = mask.querySelector<HTMLAnchorElement>('[data-goto]')
          if (goto) goto.addEventListener('click', close)
          mask.querySelectorAll<HTMLButtonElement>('[data-download]').forEach((btn) => {
            btn.addEventListener('click', () => {
              const id = encodeURIComponent(btn.dataset.download || '')
              void downloadFile(`/teacher/progress/${id}/download`, '材料信息.pdf')
                .catch((error) => toast(errorText(error), 'error'))
            })
          })
        }
      )
    } catch (error) {
      toast(errorText(error), 'error')
    }
  }

  // ---- 初始加载论文列表 ----
  void (async () => {
    try {
      const payload = await api<unknown>('/teacher/papers')
      papers = toList<unknown>(payload).map(normalizePaper)
      fillOptions()
      draw()
      if (params.id) void openDetail(params.id)
    } catch (error) {
      qs<HTMLElement>(root, '[data-table]').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
    }
  })()
}
