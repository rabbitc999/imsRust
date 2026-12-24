/** 学生端论文文件页（#/files）：上传、下载与删除本人毕业论文，指导教师可查看已上传的文件。 */
import { api, downloadFile, toList, uploadFile } from '../api/http'
import { errorText, esc, qs, toast } from '../ui/dom'

/** 学生上传的毕业论文文件记录。 */
interface FileItem {
  id: string
  fileName: string
  fileSize: number
  createdAt: string
}

/** 格式化字节大小，保留一位小数。 */
function sizeText(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '—'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

/** 渲染上传区与已上传文件列表；所有操作只针对当前登录学生本人。 */
export default function render(root: HTMLElement): void {
  root.innerHTML = `<div class="page-title"><h1>毕业论文文件</h1></div>
  <section class="card panel card-pad" style="margin-bottom:14px">
    <div class="panel-head"><h3>上传毕业论文</h3></div>
    <div class="row" style="gap:8px">
      <input class="hidden" type="file" data-file accept=".pdf,.doc,.docx,.zip,.rar,.7z" />
      <button class="btn sm" type="button" data-pick>选择文件</button>
      <span class="muted small grow" data-file-name>尚未选择文件</span>
      <button class="btn primary sm" type="button" data-upload>上传</button>
    </div>
  </section>
  <section class="card panel">
    <div class="panel-head"><h3>已上传文件</h3><span class="muted small" data-count></span></div>
    <div data-list><div class="empty">加载中…</div></div>
  </section>`

  /** 拉取本人上传的毕业论文并渲染表格与操作按钮。 */
  async function load(): Promise<void> {
    try {
      const payload = await api<unknown>('/student/files?category=THESIS')
      const items: FileItem[] = toList<unknown>(payload).map((raw) => {
        const r = raw as Record<string, unknown>
        return {
          id: String(r.id || ''),
          fileName: String(r.fileName || ''),
          fileSize: Number(r.fileSize || 0),
          createdAt: String(r.createdAt || '')
        }
      })
      qs<HTMLElement>(root, '[data-count]').textContent = `共 ${items.length} 个文件`
      qs<HTMLElement>(root, '[data-list]').innerHTML = items.length
        ? '<div class="table-wrap"><table class="data"><thead><tr><th>文件名</th><th>大小</th><th>上传时间</th><th>操作</th></tr></thead><tbody>'
          + items.map((item) => `<tr>
              <td>${esc(item.fileName)}</td>
              <td>${esc(sizeText(item.fileSize))}</td>
              <td>${esc(item.createdAt)}</td>
              <td>
                <button class="btn sm" type="button" data-download="${esc(item.id)}" data-name="${esc(item.fileName)}">下载</button>
                <button class="btn ghost sm" type="button" data-delete="${esc(item.id)}">删除</button>
              </td>
            </tr>`).join('')
          + '</tbody></table></div>'
        : '<div class="empty">尚未上传毕业论文</div>'
      qs<HTMLElement>(root, '[data-list]').querySelectorAll<HTMLButtonElement>('[data-download]').forEach((btn) => {
        btn.addEventListener('click', () => {
          void downloadFile(`/student/files/${encodeURIComponent(btn.dataset.download || '')}/download`, btn.dataset.name || '文件')
            .catch((error) => toast(errorText(error), 'error'))
        })
      })
      qs<HTMLElement>(root, '[data-list]').querySelectorAll<HTMLButtonElement>('[data-delete]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          try {
            await api(`/student/files/${encodeURIComponent(btn.dataset.delete || '')}`, { method: 'DELETE' })
            toast('文件已删除', 'success')
            await load()
          } catch (error) {
            toast(errorText(error), 'error')
          }
        })
      })
    } catch (error) {
      qs<HTMLElement>(root, '[data-list]').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
    }
  }

  const input = qs<HTMLInputElement>(root, '[data-file]')
  const fileName = qs<HTMLElement>(root, '[data-file-name]')
  // 由按钮触发隐藏的文件输入框，避免出现浏览器原生的选择文件控件。
  qs<HTMLButtonElement>(root, '[data-pick]').addEventListener('click', () => input.click())
  input.addEventListener('change', () => {
    const file = input.files?.[0]
    if (!file) {
      fileName.textContent = '尚未选择文件'
      return
    }
    if (!/\.(pdf|doc|docx|zip|rar|7z)$/i.test(file.name)) {
      input.value = ''
      fileName.textContent = '尚未选择文件'
      toast('毕业论文仅支持 PDF、DOC、DOCX 文档或 ZIP、RAR、7Z 压缩包', 'error')
      return
    }
    if (file.size > 10 * 1024 * 1024) {
      input.value = ''
      fileName.textContent = '尚未选择文件'
      toast('文件不能超过 10MB', 'error')
      return
    }
    fileName.textContent = `${file.name}（${sizeText(file.size)}）`
  })
  qs<HTMLButtonElement>(root, '[data-upload]').addEventListener('click', async () => {
    const file = input.files?.[0]
    if (!file) {
      toast('请选择要上传的文件', 'error')
      return
    }
    const button = qs<HTMLButtonElement>(root, '[data-upload]')
    button.disabled = true
    try {
      await uploadFile('/student/files', file, 'THESIS')
      toast('毕业论文已上传', 'success')
      input.value = ''
      fileName.textContent = '尚未选择文件'
      await load()
    } catch (error) {
      toast(errorText(error), 'error')
    } finally {
      button.disabled = false
    }
  })

  void load()
}
