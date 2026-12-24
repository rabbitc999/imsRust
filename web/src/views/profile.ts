/** 个人设置（/#/profile）：账号信息、头像上传/清除、主题切换与修改密码；改密成功后其他设备登录失效。 */
import { api, upload } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { auth, changePassword, loadMe } from '../store/auth'
import { toggleTheme } from '../ui/shell'
import { esc, on, qs } from '../ui/dom'
import type { DataScope } from '../types/models'

const STYLE = `<style>
.pf-layout { display: grid; gap: 14px; max-width: 780px; }
.pf-info { display: flex; flex-wrap: wrap; gap: 18px; align-items: center; padding: 20px; }
.pf-avatar-wrap { display: flex; flex-direction: column; gap: 8px; align-items: center; }
.pf-avatar { width: 58px; height: 58px; border-radius: 18px; background: linear-gradient(135deg, #6366f1, #22d3ee); color: #fff; display: grid; place-items: center; font-size: 22px; font-weight: 700; overflow: hidden; }
.pf-avatar img { width: 100%; height: 100%; object-fit: cover; }
.pf-avatar-actions { display: flex; gap: 6px; }
.pf-info h2 { font-size: 20px; }
.pf-chips { margin-top: 8px; }
.pf-panel { padding: 18px 20px; }
.pf-perm-list { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 10px; }
.pf-pwd { max-width: 340px; margin-top: 12px; }
.pf-hidden { display: none; }
.pf-theme { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
</style>`

const scopeLabels: Record<DataScope, string> = { ALL: '全部数据', DEPT: '本部门', SELF: '仅本人' }

/** 将权限等级映射为中文角色名，4 及以上统一视为超级管理员。 */
function levelText(level: number): string {
  if (level >= 4) return '超级管理员'
  if (level === 3) return '管理员'
  if (level === 2) return '部门主管'
  if (level === 1) return '普通员工'
  return '受限账号'
}

/** 渲染个人页：更换头像、清除头像、切换主题与修改密码（新密码至少 6 位且两次一致）；销毁时解绑监听并释放预览 URL。 */
export default function render(root: HTMLElement, _params: Record<string, string>, _query: URLSearchParams): () => void {
  let disposed = false
  let uploading = false
  let saving = false
  let avatarPreview = ''
  const cleanups: Array<() => void> = []

  // ---- 状态与页面骨架 ----
  root.innerHTML = `${STYLE}
    <div class="page-title"><h1>个人设置</h1></div>
    <div class="pf-layout">
      <div class="card pf-info" data-info></div>
      <div class="card pf-panel">
        <h3>外观</h3>
        <p class="muted small">可随时切换浅色与深色界面，选择会保留在本设备上。</p>
        <div class="pf-theme">
          <span>当前外观 <b data-theme-label></b></span>
          <button class="btn" type="button" data-theme-switch>切换深色</button>
        </div>
      </div>
      <div class="card pf-panel" data-perms></div>
      <div class="card pf-panel">
        <h3>修改密码</h3>
        <p class="muted small">修改成功后其他设备上的登录会失效，需要重新登录。</p>
        <form class="pf-pwd" data-pwd-form>
          <div class="field"><label>当前密码</label><input class="input" type="password" autocomplete="current-password" name="oldPassword" /></div>
          <div class="field"><label>新密码</label><input class="input" type="password" autocomplete="new-password" name="newPassword" /></div>
          <div class="field"><label>确认新密码</label><input class="input" type="password" autocomplete="new-password" name="confirm" /></div>
          <button class="btn primary" type="submit" data-pwd-submit>修改密码</button>
        </form>
      </div>
    </div>`

  const info = qs<HTMLElement>(root, '[data-info]')
  const perms = qs<HTMLElement>(root, '[data-perms]')
  const themeLabel = qs<HTMLElement>(root, '[data-theme-label]')
  const themeSwitch = qs<HTMLButtonElement>(root, '[data-theme-switch]')
  const pwdForm = qs<HTMLFormElement>(root, '[data-pwd-form]')
  const pwdSubmit = qs<HTMLButtonElement>(root, '[data-pwd-submit]')

  // ---- 展示与主题同步 ----
  /** 根据 data-theme 同步当前外观文案与切换按钮文字。 */
  function syncTheme(): void {
    const dark = document.documentElement.dataset.theme === 'dark'
    themeLabel.textContent = dark ? '深色' : '浅色'
    themeSwitch.textContent = dark ? '切换浅色' : '切换深色'
  }

  /** 释放待上传头像的 object URL，避免切换或离开页面后内存泄漏。 */
  function revokeAvatarPreview(): void {
    if (avatarPreview) {
      URL.revokeObjectURL(avatarPreview)
      avatarPreview = ''
    }
  }

  /** 渲染账号信息与头像操作区；上传中禁用按钮，优先显示本地预览图。 */
  function renderInfo(): void {
    const user = auth.user
    if (!user) {
      info.innerHTML = '<p class="muted">未获取到账号信息，请重新登录。</p>'
      return
    }
    const avatarUrl = avatarPreview || user.avatar
    const avatar = avatarUrl
      ? `<img src="${esc(avatarUrl)}" alt="头像" />`
      : esc((user.name || '?').slice(0, 1))
    info.innerHTML = `<div class="pf-avatar-wrap">
      <div class="pf-avatar">${avatar}</div>
      <div class="pf-avatar-actions">
        <button class="btn ghost sm" type="button" data-pick-avatar ${uploading ? 'disabled' : ''}>${uploading ? '处理中…' : '更换头像'}</button>
        ${user.avatar && !uploading ? '<button class="btn ghost sm" type="button" data-clear-avatar>清除</button>' : ''}
      </div>
      <input class="pf-hidden" type="file" accept="image/*" data-avatar-file />
    </div>
    <div>
      <h2>${esc(user.name)}</h2>
      <p class="muted small">${esc(user.username)}</p>
      <div class="row wrap chips">
        <span class="badge">${esc(levelText(user.level))}</span>
        <span class="badge grey">数据范围 · ${esc(scopeLabels[user.dataScope] || user.dataScope)}</span>
        ${user.isAdmin ? '<span class="badge grey">管理员</span>' : ''}
      </div>
    </div>`
  }

  /** 展示服务端下发的权限点列表及管理员说明，不在此处修改权限。 */
  function renderPerms(): void {
    const user = auth.user
    const list = (user?.permissions || []).map((code) => `<span class="badge grey mono">${esc(code)}</span>`).join('')
    perms.innerHTML = `<h3>权限点</h3>
      <p class="muted small">权限点控制功能入口；模型级权限由角色等级决定，数据范围决定能看到哪些行。</p>
      <div class="pf-perm-list">${list || '<span class="muted small">没有额外权限点</span>'}</div>
      ${user?.isAdmin ? '<p class="muted small">管理员默认可以进入所有管理入口。</p>' : ''}`
  }

  // ---- 头像上传与清除 ----
  /** 上传新头像到 /profile/avatar，成功后重新 loadMe 刷新用户快照与外框头像；失败恢复预览。 */
  async function uploadAvatar(file: File): Promise<void> {
    uploading = true
    renderInfo()
    try {
      await upload('/profile/avatar', file)
      if (disposed) return
      revokeAvatarPreview()
      await loadMe()
      if (disposed) return
      renderInfo()
      renderPerms()
      toastSuccess('头像已更新')
    } catch (error) {
      if (!disposed) {
        revokeAvatarPreview()
        renderInfo()
        toastError(error)
      }
    } finally {
      uploading = false
      if (!disposed) renderInfo()
    }
  }

  /** 删除头像并重新 loadMe 更新用户快照；失败仅提示错误。 */
  async function clearAvatar(): Promise<void> {
    uploading = true
    renderInfo()
    try {
      await api('/profile/avatar', { method: 'DELETE' })
      if (disposed) return
      await loadMe()
      if (disposed) return
      renderInfo()
      renderPerms()
      toastSuccess('头像已清除')
    } catch (error) {
      if (!disposed) toastError(error)
    } finally {
      uploading = false
      if (!disposed) renderInfo()
    }
  }

  // ---- 修改密码 ----
  /** 校验新密码长度与两次输入一致性后调用 changePassword；成功后清空表单，旧令牌随之失效。 */
  async function submitPassword(): Promise<void> {
    if (saving) return
    const data = new FormData(pwdForm)
    const oldPassword = String(data.get('oldPassword') || '')
    const newPassword = String(data.get('newPassword') || '')
    const confirm = String(data.get('confirm') || '')
    if (newPassword.length < 6) {
      toastError(new Error('新密码至少 6 位'))
      return
    }
    if (newPassword !== confirm) {
      toastError(new Error('两次输入的新密码不一致'))
      return
    }
    saving = true
    pwdSubmit.disabled = true
    pwdSubmit.textContent = '保存中…'
    try {
      await changePassword(oldPassword, newPassword)
      if (disposed) return
      pwdForm.reset()
      toastSuccess('密码已修改，其他设备上的登录已失效')
    } catch (error) {
      toastError(error)
    } finally {
      saving = false
      pwdSubmit.disabled = false
      pwdSubmit.textContent = '修改密码'
    }
  }

  // ---- 事件绑定 ----
  // 点击委托处理主题切换、唤起的头像文件选择与清除头像。
  cleanups.push(on(root, 'click', (event) => {
    const target = event.target
    if (!(target instanceof Element)) return
    if (target.closest('[data-theme-switch]')) {
      toggleTheme()
      syncTheme()
      return
    }
    if (target.closest('[data-pick-avatar]')) {
      qs<HTMLInputElement>(info, '[data-avatar-file]').click()
      return
    }
    if (target.closest('[data-clear-avatar]')) void clearAvatar()
  }))

  // 选中头像文件后创建本地预览并立即上传；清空 input.value 允许重复选同一文件。
  cleanups.push(on(root, 'input', (event) => {
    const target = event.target
    if (!(target instanceof HTMLInputElement) || !target.dataset.avatarFile) return
    const file = target.files?.[0] || null
    target.value = ''
    if (!file) return
    revokeAvatarPreview()
    avatarPreview = URL.createObjectURL(file)
    void uploadAvatar(file)
  }))

  // 修改密码表单提交时阻止默认跳转并调用 submitPassword。
  cleanups.push(on(pwdForm, 'submit', (event) => {
    event.preventDefault()
    void submitPassword()
  }))

  syncTheme()
  renderInfo()
  renderPerms()

  return () => {
    disposed = true
    cleanups.forEach((dispose) => dispose())
    revokeAvatarPreview()
  }
}
