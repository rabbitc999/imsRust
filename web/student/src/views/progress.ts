/** 学生端过程材料页（#/progress）：按 14 个节点展示提交与审核状态，仅对 canSubmit 为真的节点开放提交表单（附件名称必填）；提交成功后重新拉取过程记录刷新两侧。 */
import { api, downloadFile, toList } from '../api/http'
import { normalizePaper, normalizeProgress, type ProgressItem } from '../models'
import { canSubmit, stageName, STAGES, statusLabel } from '../stages'
import { errorText, esc, qs, toast } from '../ui/dom'

/** 渲染提交表单与全部节点列表；先加载论文与过程记录，再按节点状态决定可提交选项。 */
export default function render(root: HTMLElement): void {
  // 页面骨架与论文/过程缓存状态。
  root.innerHTML = `<div class="page-title"><h1>过程材料</h1><span class="muted small" data-summary></span></div>
    <div class="split">
      <div class="card panel">
        <div class="panel-head"><h3>提交材料</h3></div>
        <div data-submit-area><div class="empty">加载中…</div></div>
      </div>
      <div class="card panel">
        <div class="panel-head"><h3>全部节点</h3><span class="muted small">共 14 个阶段</span></div>
        <div class="stage-list" data-stages><div class="empty">加载中…</div></div>
      </div>
    </div>`

  let paperId = ''
  let paperTitle = ''
  let progress: ProgressItem[] = []

  // ---- 全部节点状态绘制 ----
  /** 按 STAGES 顺序展示每个节点的状态、附件名、提交说明与审核意见，并更新已完成节点计数。 */
  function drawStages(): void {
    const byStage = new Map<string, ProgressItem>()
    for (const item of progress) if (item.stageCode) byStage.set(item.stageCode, item)
    qs<HTMLElement>(root, '[data-stages]').innerHTML = STAGES.map((stage, index) => {
      const item = byStage.get(stage.code)
      const status = statusLabel(item?.status || '')
      const cls = status.label === '已完成' ? 'done' : (status.label === '待提交' || status.label === '待重新提交' || status.label === '待审核') ? 'pending' : ''
      const detail = item
        ? [item.attachmentName ? `材料：${item.attachmentName}` : '', item.comment, item.reviewComment ? `审核意见：${item.reviewComment}` : '', item.submittedAt]
          .filter(Boolean).join(' · ')
        : ''
      return `<div class="stage-item ${cls}">
        <span class="stage-index">${index + 1}</span>
        <div class="stage-meta grow"><span class="title">${esc(stage.name)}</span>
          <span class="sub">${esc(detail || '尚未提交')}</span></div>
        ${item?.attachmentName && item.id ? `<button class="btn sm" type="button" data-download="${esc(item.id)}">下载</button>` : ''}
        <span class="badge ${esc(status.tone)}">${esc(status.label)}</span>
      </div>`
    }).join('')
    qs<HTMLElement>(root, '[data-stages]').querySelectorAll<HTMLButtonElement>('[data-download]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const id = encodeURIComponent(btn.dataset.download || '')
        void downloadFile(`/student/progress/${id}/download`, '材料信息.txt')
          .catch((error) => toast(errorText(error), 'error'))
      })
    })
    const done = STAGES.filter((stage) => statusLabel(byStage.get(stage.code)?.status || '').label === '已完成').length
    qs<HTMLElement>(root, '[data-summary]').textContent = `已完成 ${done} / ${STAGES.length} 个节点`
  }

  // ---- 提交表单绘制与提交 ----
  /** 仅列出 canSubmit 为真的节点（待提交、待重新提交或首次空状态）；缺少论文信息或无可选节点时显示空态，提交期间禁用按钮防重复。 */
  function drawSubmit(): void {
    const holder = qs<HTMLElement>(root, '[data-submit-area]')
    const options = STAGES.filter((stage) => canSubmit(progress.find((item) => item.stageCode === stage.code)?.status || ''))
    if (!paperId) {
      holder.innerHTML = '<div class="empty">暂无论文信息，无法提交材料</div>'
      return
    }
    if (!options.length) {
      holder.innerHTML = `<div class="empty">当前没有需要提交的材料</div>
        <p class="muted small">${esc(paperTitle)}</p>`
      return
    }
    holder.innerHTML = `<p class="muted small" style="margin-bottom:12px">${esc(paperTitle)}</p>
      <form data-submit-form>
        <div class="field"><label for="submit-stage">提交节点</label>
          <select id="submit-stage" class="select" name="stageCode">
            ${options.map((stage) => `<option value="${esc(stage.code)}">${esc(stage.name)}</option>`).join('')}
          </select>
        </div>
        <div class="field"><label for="submit-file">附件名称</label>
          <input id="submit-file" class="input" name="attachmentName" required maxlength="120" placeholder="例如：开题报告.pdf" />
        </div>
        <div class="field"><label for="submit-comment">提交说明</label>
          <textarea id="submit-comment" class="textarea" name="comment" placeholder="简要说明材料内容"></textarea>
        </div>
        <button class="btn primary" type="submit">提交材料</button>
      </form>`
    const form = qs<HTMLFormElement>(holder, '[data-submit-form]')
    // 提交所选节点的过程材料，成功后刷新过程记录。
    form.addEventListener('submit', async (event) => {
      event.preventDefault()
      const data = new FormData(form)
      const stageCode = String(data.get('stageCode') || '')
      const attachmentName = String(data.get('attachmentName') || '').trim()
      const comment = String(data.get('comment') || '').trim()
      const submit = qs<HTMLButtonElement>(form, 'button[type="submit"]')
      submit.disabled = true
      try {
        await api<unknown>('/student/progress', {
          method: 'POST',
          body: { paperId, stageCode, attachmentName, comment }
        })
        toast(`${stageName(stageCode)}材料已提交`, 'success')
        await reloadProgress()
      } catch (error) {
        toast(errorText(error), 'error')
      } finally {
        submit.disabled = false
      }
    })
  }

  // ---- 重新加载过程记录 ----
  /** 重新拉取 /student/progress 并重绘节点列表与提交表单，保证提交后可选节点同步更新。 */
  async function reloadProgress(): Promise<void> {
    const payload = await api<unknown>('/student/progress')
    progress = toList<unknown>(payload).map((raw) => normalizeProgress(raw, paperId))
    drawStages()
    drawSubmit()
  }

  // ---- 初始加载论文与过程记录 ----
  void (async () => {
    try {
      const [paperPayload, progressPayload] = await Promise.all([
        api<unknown>('/student/paper'),
        api<unknown>('/student/progress')
      ])
      const list = toList<unknown>(paperPayload)
      const first = list[0] ?? paperPayload
      const paper = normalizePaper(first)
      paperId = paper.id
      paperTitle = paper.title
      progress = toList<unknown>(progressPayload).map((raw) => normalizeProgress(raw, paperId))
      drawStages()
      drawSubmit()
    } catch (error) {
      qs<HTMLElement>(root, '[data-stages]').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
      qs<HTMLElement>(root, '[data-submit-area]').innerHTML = ''
    }
  })()
}
