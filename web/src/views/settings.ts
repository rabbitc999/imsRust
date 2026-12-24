/** 图像设置（/#/settings）：站点名、侧边栏 Logo 与登录页品牌图；支持填链接或上传图片并预览，保存后同步全局品牌与外框。 */
import { api, upload } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { applyBrand } from '../store/brand'
import { refreshShellBrand } from '../ui/shell'
import { esc, on, qs } from '../ui/dom'
import type { BrandCacheRefreshResult, SettingsData } from '../types/models'

const STYLE = `<style>
.st-layout { max-width: 820px; }
.st-panel { padding: 20px; }
.st-panel-head { margin-bottom: 16px; }
.st-panel-head h2 { font-size: 20px; }
.st-form { display: grid; gap: 18px; max-width: 600px; }
.st-editor { display: flex; gap: 14px; align-items: flex-start; }
.st-editor-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 8px; }
.st-preview { width: 160px; height: 100px; border-radius: 10px; border: 1px solid var(--border); object-fit: cover; background: var(--panel); display: grid; place-items: center; color: var(--muted); font-size: 13px; flex: 0 0 auto; }
.st-preview.small { width: 64px; height: 64px; }
.st-preview.placeholder { border-style: dashed; }
.st-actions { display: flex; flex-wrap: wrap; gap: 6px; }
.st-actions-row { margin-top: 4px; display: flex; flex-wrap: wrap; gap: 8px; }
.st-hidden { display: none; }
</style>`

/** 图片字段标识：logo 为侧边栏图标，login 为登录页品牌图。 */
type ImageTarget = 'logo' | 'login'

/**
 * 渲染设置页：上传图片先存 /files 并预览，须再点保存才写入 /settings；
 * 「刷新页面」触发品牌缓存刷新；销毁时解绑监听并释放所有预览 object URL。
 */
export default function render(root: HTMLElement, _params: Record<string, string>, _query: URLSearchParams): () => void {
  let disposed = false
  let saving = false
  let refreshing = false
  let uploading = false
  const files: Record<ImageTarget, File | null> = { logo: null, login: null }
  const previews: Record<ImageTarget, string> = { logo: '', login: '' }
  const cleanups: Array<() => void> = []
  const form: SettingsData = { siteName: '', logoUrl: '', loginImageUrl: '' }

  // ---- 状态与页面骨架 ----
  root.innerHTML = `${STYLE}
    <div class="page-title"><h1>图像设置</h1></div>
    <div class="card st-panel st-layout">
      <div class="st-panel-head">
        <h2>系统图像设置</h2>
        <p class="muted small">站点名显示在侧边栏与登录页；Logo 与品牌图支持图片链接，或直接上传本地图片。</p>
      </div>
      <div data-settings-body><p class="empty">加载中…</p></div>
    </div>`

  const body = qs<HTMLElement>(root, '[data-settings-body]')

  // ---- 表单与预览渲染 ----
  /** 生成单个图片字段的预览 HTML，优先使用本地待上传预览，否则用已保存链接。 */
  function previewHtml(which: ImageTarget): string {
    const url = previews[which] || (which === 'logo' ? form.logoUrl : form.loginImageUrl)
    const cls = which === 'logo' ? 'st-preview small' : 'st-preview'
    return url
      ? `<img src="${esc(url)}" class="${cls}" alt="${which === 'logo' ? 'Logo 预览' : '品牌图预览'}" />`
      : `<div class="${cls} placeholder">无</div>`
  }

  /** 渲染完整设置表单并绑定委托事件；保存或刷新期间按钮禁用。 */
  function renderForm(): void {
    body.innerHTML = `<form class="st-form" data-settings-form>
      <div class="field">
        <label>站点名</label>
        <input class="input" name="siteName" maxlength="60" value="${esc(form.siteName)}" placeholder="例如：信息管理系统" />
      </div>
      <div class="field">
        <label>侧边栏 Logo</label>
        <div class="st-editor">
          <div data-preview="logo">${previewHtml('logo')}</div>
          <div class="st-editor-body">
            <input class="input" name="logoUrl" value="${esc(form.logoUrl)}" placeholder="图片链接，或点击上传" />
            <div class="st-actions">
              <button class="btn ghost sm" type="button" data-pick="logo">上传 Logo</button>
              <button class="btn ghost sm" type="button" data-clear="logo" ${form.logoUrl ? '' : 'hidden'}>清除</button>
            </div>
            <input class="st-hidden" type="file" accept="image/*" data-file="logo" />
          </div>
        </div>
      </div>
      <div class="field">
        <label>登录页品牌图</label>
        <div class="st-editor">
          <div data-preview="login">${previewHtml('login')}</div>
          <div class="st-editor-body">
            <input class="input" name="loginImageUrl" value="${esc(form.loginImageUrl)}" placeholder="图片链接，或点击上传" />
            <div class="st-actions">
              <button class="btn ghost sm" type="button" data-pick="login">上传品牌图</button>
              <button class="btn ghost sm" type="button" data-clear="login" ${form.loginImageUrl ? '' : 'hidden'}>清除</button>
            </div>
            <input class="st-hidden" type="file" accept="image/*" data-file="login" />
          </div>
        </div>
      </div>
      <div class="st-actions-row">
        <button class="btn primary" type="submit" data-save ${saving || refreshing ? 'disabled' : ''}>${saving ? '保存中…' : '保存设置'}</button>
        <button class="btn" type="button" data-refresh ${saving || refreshing ? 'disabled' : ''}>${refreshing ? '刷新中…' : '刷新页面'}</button>
      </div>
    </form>`
    cleanups.push(on(body, 'click', onBodyClick))
    cleanups.push(on(body, 'change', onBodyChange))
    cleanups.push(on(body, 'input', onBodyInput))
    cleanups.push(on(body, 'submit', (event) => {
      event.preventDefault()
      void save()
    }))
  }

  /** 只重绘指定图片字段的预览与「清除」按钮，不重建整个表单。 */
  function refreshPreview(which: ImageTarget): void {
    const slot = body.querySelector<HTMLElement>(`[data-preview="${which}"]`)
    if (slot) slot.innerHTML = previewHtml(which)
    const clearBtn = body.querySelector<HTMLButtonElement>(`[data-clear="${which}"]`)
    if (clearBtn) clearBtn.hidden = !(which === 'logo' ? form.logoUrl : form.loginImageUrl)
  }

  /** 释放指定字段的本地 object URL，切换链接或离开页面前调用。 */
  function revokePreview(which: ImageTarget): void {
    if (previews[which]) {
      URL.revokeObjectURL(previews[which])
      previews[which] = ''
    }
  }

  // ---- 事件委托：点击、输入与文件选择 ----
  /** 处理上传按钮、清除图片与刷新品牌缓存点击；清除时同步置空表单值与预览。 */
  function onBodyClick(event: MouseEvent): void {
    const target = event.target
    if (!(target instanceof Element)) return
    const pick = target.closest<HTMLElement>('[data-pick]')
    if (pick?.dataset.pick) {
      const input = body.querySelector<HTMLInputElement>(`[data-file="${pick.dataset.pick}"]`)
      input?.click()
      return
    }
    const clear = target.closest<HTMLElement>('[data-clear]')
    if (clear?.dataset.clear) {
      const which = clear.dataset.clear as ImageTarget
      revokePreview(which)
      files[which] = null
      if (which === 'logo') form.logoUrl = ''
      else form.loginImageUrl = ''
      const input = body.querySelector<HTMLInputElement>(`[name="${which === 'logo' ? 'logoUrl' : 'loginImageUrl'}"]`)
      if (input) input.value = ''
      refreshPreview(which)
      return
    }
    if (target.closest('[data-refresh]')) void refreshBrandCache()
  }

  /** 同步站点名与图片链接输入；修改图片链接时释放本地预览并即时刷新预览。 */
  function onBodyInput(event: Event): void {
    const target = event.target
    if (!(target instanceof HTMLInputElement)) return
    if (target.name === 'siteName') form.siteName = target.value
    else if (target.name === 'logoUrl') {
      form.logoUrl = target.value
      revokePreview('logo')
      refreshPreview('logo')
    } else if (target.name === 'loginImageUrl') {
      form.loginImageUrl = target.value
      revokePreview('login')
      refreshPreview('login')
    }
  }

  /** 选择本地图片后记录文件、生成预览并异步上传，清空 value 允许重复选同一文件。 */
  function onBodyChange(event: Event): void {
    const target = event.target
    if (!(target instanceof HTMLInputElement) || !target.dataset.file) return
    const which = target.dataset.file as ImageTarget
    const file = target.files?.[0] || null
    target.value = ''
    if (!file) return
    files[which] = file
    revokePreview(which)
    previews[which] = URL.createObjectURL(file)
    refreshPreview(which)
    void uploadImage(which, file)
  }

  // ---- 图片上传与设置保存 ----
  /** 上传图片到 /files；仅当文件未被后续选择替换时才回填 URL，失败回滚预览并 toastError。 */
  async function uploadImage(which: ImageTarget, file: File): Promise<void> {
    uploading = true
    try {
      const result = await upload('/files', file)
      if (disposed) return
      if (files[which] !== file) return
      revokePreview(which)
      if (which === 'logo') form.logoUrl = result.url
      else form.loginImageUrl = result.url
      const input = body.querySelector<HTMLInputElement>(`[name="${which === 'logo' ? 'logoUrl' : 'loginImageUrl'}"]`)
      if (input) input.value = result.url
      refreshPreview(which)
      toastSuccess('已上传，记得点击保存')
    } catch (error) {
      if (!disposed) {
        revokePreview(which)
        files[which] = null
        refreshPreview(which)
        toastError(error)
      }
    } finally {
      uploading = false
    }
  }

  /** 校验站点名非空后 PUT /settings，成功后同步全局品牌与侧边栏；上传或刷新中禁止保存。 */
  async function save(): Promise<void> {
    if (saving || refreshing || uploading) return
    const name = form.siteName.trim()
    if (!name) {
      toastError(new Error('站点名不能为空'))
      return
    }
    saving = true
    const saveButton = body.querySelector<HTMLButtonElement>('[data-save]')
    const refreshButton = body.querySelector<HTMLButtonElement>('[data-refresh]')
    if (saveButton) { saveButton.disabled = true; saveButton.textContent = '保存中…' }
    if (refreshButton) refreshButton.disabled = true
    try {
      const data = await api<SettingsData>('/settings', {
        method: 'PUT',
        body: { siteName: name, logoUrl: form.logoUrl.trim(), loginImageUrl: form.loginImageUrl.trim() }
      })
      if (disposed) return
      form.siteName = data?.siteName || name
      form.logoUrl = data?.logoUrl || ''
      form.loginImageUrl = data?.loginImageUrl || ''
      applyBrand(data)
      refreshShellBrand()
      toastSuccess('设置已保存')
    } catch (error) {
      toastError(error)
    } finally {
      saving = false
      if (saveButton) { saveButton.disabled = false; saveButton.textContent = '保存设置' }
      if (refreshButton) refreshButton.disabled = false
    }
  }

  // ---- 品牌缓存刷新与初始化 ----
  /** POST /settings/brand-cache/refresh 同步其他节点的品牌设置；unavailable 时提示稍后重试。 */
  async function refreshBrandCache(): Promise<void> {
    if (saving || refreshing) return
    refreshing = true
    const saveButton = body.querySelector<HTMLButtonElement>('[data-save]')
    const refreshButton = body.querySelector<HTMLButtonElement>('[data-refresh]')
    if (saveButton) saveButton.disabled = true
    if (refreshButton) { refreshButton.disabled = true; refreshButton.textContent = '刷新中…' }
    try {
      const result = await api<BrandCacheRefreshResult>('/settings/brand-cache/refresh', { method: 'POST' })
      if (disposed) return
      applyBrand(result.brand)
      refreshShellBrand()
      if (result.status === 'unavailable') toastError(new Error('暂时无法同步，请刷新页面重试'))
      else toastSuccess('设置已更新')
    } catch (error) {
      toastError(error)
    } finally {
      refreshing = false
      if (saveButton) saveButton.disabled = false
      if (refreshButton) { refreshButton.disabled = false; refreshButton.textContent = '刷新页面' }
    }
  }

  // 初始化拉取 /settings；失败时提示错误，成功则渲染表单。
  void (async () => {
    try {
      const data = await api<SettingsData>('/settings')
      if (disposed) return
      form.siteName = data?.siteName || ''
      form.logoUrl = data?.logoUrl || ''
      form.loginImageUrl = data?.loginImageUrl || ''
    } catch (error) {
      if (!disposed) toastError(error)
    } finally {
      if (!disposed) {
        if (form.siteName || form.logoUrl || form.loginImageUrl) renderForm()
        else body.innerHTML = `<div class="error-box">暂时无法读取站点设置，请刷新页面重试</div>`
      }
    }
  })()

  return () => {
    disposed = true
    cleanups.forEach((dispose) => dispose())
    revokePreview('logo')
    revokePreview('login')
  }
}
