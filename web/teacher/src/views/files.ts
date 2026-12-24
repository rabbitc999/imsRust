/** 教师端文件管理页（#/files）：上传个人简历并查看所带学生上传的毕业论文，按分类隔离展示。 */
import { api, downloadFile, toList, uploadFile } from '../api/http'
import { errorText, esc, qs, toast } from '../ui/dom'

/** 分类文件记录。 */
interface FileItem {
  id: string
  category: string
  ownerName: string
  paperId: string
  fileName: string
  fileSize: number
  createdAt: string
  url: string
}

/** 格式化字节大小，保留一位小数。 */
function sizeText(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '—'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

/** 渲染分类切换、简历上传与文件列表；所有下载与删除均按服务端归属校验。 */
export default function render(root: HTMLElement): void {
  let category = 'TEACHER_RESUME'
  root.innerHTML = `<div class="page-title"><h1>文件管理</h1>
    <div class="row" style="gap:8px">
      <button class="btn sm active" type="button" data-cat="TEACHER_RESUME">教师简历</button>
      <button class="btn sm" type="button" data-cat="THESIS">学生毕业论文</button>
    </div>
  </div>
  <section class="card panel card-pad" data-resume>
    <div class="panel-head"><h3>上传个人简历</h3></div>
    <div class="row" style="gap:8px">
      <input class="hidden" type="file" data-file accept=".pdf,.doc,.docx" />
      <button class="btn sm" type="button" data-pick>选择文件</button>
      <span class="muted small grow" data-file-name>尚未选择文件</span>
      <button class="btn primary sm" type="button" data-upload>上传</button>
    </div>
  </section>
  <section class="card panel" style="margin-top:14px">
    <div class="panel-head"><h3 data-list-title>教师简历</h3><span class="muted small" data-count></span></div>
    <div data-list><div class="empty">加载中…</div></div>
  </section>`

  /** 按当前分类拉取文件列表并渲染表格与操作按钮。 */
  async function load(): Promise<void> {
    const isResume = category === 'TEACHER_RESUME'
    qs<HTMLElement>(root, '[data-resume]').classList.toggle('hidden', !isResume)
    qs<HTMLElement>(root, '[data-list-title]').textContent = isResume ? '教师简历' : '学生毕业论文'
    root.querySelectorAll<HTMLButtonElement>('[data-cat]').forEach((btn) => {
      btn.classList.toggle('active', btn.dataset.cat === category)
    })
    try {
      const payload = await api<unknown>('/teacher/files?category=' + encodeURIComponent(category))
      const items: FileItem[] = toList<unknown>(payload).map((raw) => {
        const r = raw as Record<string, unknown>
        return {
          id: String(r.id || ''),
          category: String(r.category || ''),
          ownerName: String(r.ownerName || ''),
          paperId: String(r.paperId || ''),
          fileName: String(r.fileName || ''),
          fileSize: Number(r.fileSize || 0),
          createdAt: String(r.createdAt || ''),
          url: String(r.url || '')
        }
      })
      qs<HTMLElement>(root, '[data-count]').textContent = `共 ${items.length} 个文件`
      qs<HTMLElement>(root, '[data-list]').innerHTML = items.length
        ? '<div class="table-wrap"><table class="data"><thead><tr>'
          + (isResume ? '<th>文件名</th><th>大小</th><th>上传时间</th><th>操作</th>'
            : '<th>学生</th><th>文件名</th><th>大小</th><th>上传时间</th><th>操作</th>')
          + '</tr></thead><tbody>'
          + items.map((item) => `<tr>
              ${isResume ? '' : `<td>${esc(item.ownerName)}</td>`}
              <td>${esc(item.fileName)}</td>
              <td>${esc(sizeText(item.fileSize))}</td>
              <td>${esc(item.createdAt)}</td>
              <td><button class="btn sm" type="button" data-download="${esc(item.id)}" data-name="${esc(item.fileName)}">下载</button>
                ${isResume ? `<button class="btn ghost sm" type="button" data-delete="${esc(item.id)}">删除</button>` : ''}</td>
            </tr>`).join('')
          + '</tbody></table></div>'
        : `<div class="empty">${isResume ? '尚未上传简历' : '暂无学生上传毕业论文'}</div>`
      qs<HTMLElement>(root, '[data-list]').querySelectorAll<HTMLButtonElement>('[data-download]').forEach((btn) => {
        btn.addEventListener('click', () => {
          void downloadFile(`/teacher/files/${encodeURIComponent(btn.dataset.download || '')}/download`, btn.dataset.name || '文件')
            .catch((error) => toast(errorText(error), 'error'))
        })
      })
      qs<HTMLElement>(root, '[data-list]').querySelectorAll<HTMLButtonElement>('[data-delete]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          try {
            await api(`/teacher/files/${encodeURIComponent(btn.dataset.delete || '')}`, { method: 'DELETE' })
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

  // ---- 分类切换与简历上传 ----
  root.querySelectorAll<HTMLButtonElement>('[data-cat]').forEach((btn) => {
    btn.addEventListener('click', () => {
      category = btn.dataset.cat || 'TEACHER_RESUME'
      void load()
    })
  })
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
    if (!/\.(pdf|doc|docx)$/i.test(file.name)) {
      input.value = ''
      fileName.textContent = '尚未选择文件'
      toast('教师简历仅支持 PDF、DOC、DOCX 文档', 'error')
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
      await uploadFile('/teacher/files', file, 'TEACHER_RESUME')
      toast('简历已上传', 'success')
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
