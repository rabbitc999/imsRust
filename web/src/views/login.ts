/**
 * 登录页（/#/login）：账号密码登录并异步补充登录页品牌图。
 * 成功后按 redirect 参数跳转（非 / 开头回退 /dashboard）；失败内联展示并 toast。
 */
import { errorText, esc, qs } from '../ui/dom'
import { api } from '../api/http'
import { toastError } from '../api/toast'
import { login } from '../store/auth'
import { brand } from '../store/brand'
import { t } from '../store/i18n'
import type { BrandData } from '../types/models'

/** 渲染登录表单与品牌图；提交期间禁用按钮防重入，站点名与文案来自 i18n 与品牌状态。 */
export default function render(root: HTMLElement): void {
  const redirect = new URLSearchParams(window.location.search).get('redirect')
    || new URLSearchParams(window.location.hash.split('?')[1] || '').get('redirect')
    || '/dashboard'
  root.innerHTML = `<div class="login-page">
    <div class="card login-card">
      <h1>${esc(brand.siteName || t('project.name'))}</h1>
      <p class="sub">${esc(t('project.login_title', { name: brand.siteName || t('project.name') }))}</p>
      <div data-login-image>${brand.loginImageUrl ? `<img class="login-image" src="${esc(brand.loginImageUrl)}" alt="" />` : ''}</div>
      <form data-login-form>
        <div class="field"><label>${esc(t('auth.username'))}</label>
          <input class="input" name="username" autocomplete="username" required maxlength="64" placeholder="${esc(t('auth.username_placeholder'))}" />
        </div>
        <div class="field"><label>${esc(t('auth.password'))}</label>
          <input class="input" name="password" type="password" autocomplete="current-password" required placeholder="${esc(t('auth.password_placeholder'))}" />
        </div>
        <div class="error-box hidden" data-login-error></div>
        <button class="btn primary" type="submit" style="width:100%">${esc(t('auth.login_button'))}</button>
      </form>
    </div>
  </div>`

  // 登录页品牌图异步补充；公开接口失败时保持已加载的默认图。
  void api<BrandData>('/brand').then((data) => {
    const holder = root.querySelector<HTMLElement>('[data-login-image]')
    if (!holder) return
    if (data.loginImageUrl) holder.innerHTML = `<img class="login-image" src="${esc(data.loginImageUrl)}" alt="" />`
    else holder.innerHTML = ''
  }).catch(() => {})

  const form = qs<HTMLFormElement>(root, '[data-login-form]')
  const errorBox = qs<HTMLElement>(root, '[data-login-error]')
  const submit = qs<HTMLButtonElement>(form, 'button[type="submit"]')

  // 提交时阻止默认跳转并禁用按钮；成功后按 redirect 跳转，失败内联展示错误并 toast。
  form.addEventListener('submit', async (event) => {
    event.preventDefault()
    const data = new FormData(form)
    const username = String(data.get('username') || '').trim()
    const password = String(data.get('password') || '')
    errorBox.classList.add('hidden')
    submit.disabled = true
    submit.textContent = '登录中…'
    try {
      await login(username, password)
      window.location.hash = '#' + (decodeURIComponent(redirect).startsWith('/') ? decodeURIComponent(redirect) : '/dashboard')
    } catch (error) {
      errorBox.textContent = errorText(error)
      errorBox.classList.remove('hidden')
      toastError(error)
    } finally {
      submit.disabled = false
      submit.textContent = t('auth.login_button')
    }
  })
}
