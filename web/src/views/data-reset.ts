/**
 * 清空系统数据（/#/data-reset）：不可撤销，保留当前超级管理员并恢复内置角色权限。
 * 流程为验证密码获取限时令牌 → 倒计时内输入固定确认语 → 执行清空并退出登录。
 * 400 视为令牌失效需重新验证，其他错误留在弹层重试；销毁页面时清理监听、倒计时和令牌。
 */
import { ApiError, api } from '../api/http'
import { toastSuccess } from '../api/toast'
import { logout } from '../store/auth'
import { errorText, esc, on, openModal, qs } from '../ui/dom'
import type { DataResetExecuteResult, DataResetVerifyResult } from '../types/models'

const STYLE = `<style>
.dr-card { max-width: 720px; padding: 22px; }
.dr-warning { margin: 14px 0 20px; padding: 14px; border: 1px solid var(--danger); border-radius: 8px; background: var(--danger-weak); }
.dr-warning strong, .dr-error { color: var(--danger); }
.dr-warning p { margin: 5px 0 0; }
.dr-form { max-width: 360px; }
.dr-modal { max-width: 460px; }
.dr-modal-actions { justify-content: flex-end; }
</style>`

const PHRASE = '清空所有数据'

/** 渲染清空数据页并绑定密码验证与二次确认流程；返回清理函数以解绑监听、停倒计时并作废令牌。 */
export default function render(root: HTMLElement, _params: Record<string, string>, _query: URLSearchParams): () => void {
  let disposed = false
  let busy = false
  let token = ''
  let seconds = 0
  let closeModal: (() => void) | null = null
  let countdown: number | null = null
  const cleanups: Array<() => void> = []

  root.innerHTML = `${STYLE}
    <div class="page-title"><h1>清空系统数据</h1></div>
    <section class="card dr-card">
      <h2>危险操作</h2>
      <div class="dr-warning">
        <strong>此操作不可撤销</strong>
        <p>将删除业务记录、其他用户、附件、审计历史、智能助手模型及密钥和系统设置。</p>
        <p>保留当前超级管理员的账号、姓名和密码，并恢复内置角色和权限。清空后需重新登录。</p>
      </div>
      <form class="dr-form" data-verify-form>
        <div class="field">
          <label for="reset-password">再次输入当前账号的密码</label>
          <input id="reset-password" class="input" type="password" autocomplete="off" maxlength="1024" required disabled data-password />
        </div>
        <div class="error-box hidden" data-error></div>
        <button class="btn primary" type="submit" data-verify disabled>验证密码</button>
      </form>
    </section>`

  // ---- 页面状态与控件 ----
  const password = qs<HTMLInputElement>(root, '[data-password]')
  const errorBox = qs<HTMLElement>(root, '[data-error]')
  const verifyBtn = qs<HTMLButtonElement>(root, '[data-verify]')
  const form = qs<HTMLFormElement>(root, '[data-verify-form]')

  // ---- 表单状态与确认弹层辅助 ----
  /** 在页面表单上显示错误并展开错误框。 */
  function showPageError(message: string): void {
    errorBox.textContent = message
    errorBox.classList.remove('hidden')
  }

  /** 清空并隐藏页面表单错误。 */
  function clearPageError(): void {
    errorBox.textContent = ''
    errorBox.classList.add('hidden')
  }

  /** 按 busy 与密码输入同步按钮禁用态及文案。 */
  function sync(): void {
    password.disabled = busy
    verifyBtn.disabled = busy || !password.value.trim()
    verifyBtn.textContent = busy ? '验证中…' : '验证密码'
  }

  /** 清除确认倒计时定时器，避免弹层关闭后继续递减。 */
  function stopCountdown(): void {
    if (countdown !== null) {
      window.clearInterval(countdown)
      countdown = null
    }
  }

  /** 关闭确认弹层、停止倒计时并作废令牌。 */
  function closeConfirm(): void {
    stopCountdown()
    closeModal?.()
    closeModal = null
    token = ''
    seconds = 0
  }

  // ---- 密码验证与二次确认弹层 ----
  /** 提交当前密码换取限时清空令牌并打开二次确认弹层；无论成败都清空密码输入框。 */
  async function verify(): Promise<void> {
    if (busy || !password.value) return
    busy = true
    clearPageError()
    sync()
    const currentPassword = password.value
    try {
      const result = await api<DataResetVerifyResult>('/system/data-reset/verify', {
        method: 'POST',
        body: { password: currentPassword }
      })
      if (disposed) return
      token = result.token
      seconds = result.expiresInSeconds
      openConfirm()
    } catch (error) {
      if (!disposed) showPageError(errorText(error))
    } finally {
      password.value = ''
      busy = false
      if (!disposed) sync()
    }
  }

  /** 打开二次确认弹层：仅在用户输入完全匹配固定确认语时启用清空按钮，倒计时归零自动关闭。 */
  function openConfirm(): void {
    closeModal?.()
    stopCountdown()
    closeModal = openModal(
      '二次确认',
      `<p>密码已验证。请在 <b data-countdown>${esc(seconds)}</b> 秒内输入「${esc(PHRASE)}」，然后点击确认清空。</p>
       <form data-confirm-form>
         <div class="field"><label for="reset-confirmation">确认文字</label><input id="reset-confirmation" class="input" autocomplete="off" required disabled data-confirmation /></div>
         <div class="error-box hidden" data-confirm-error></div>
       </form>`,
      `<button class="btn" type="button" data-cancel>取消</button>
       <button class="btn danger" type="button" data-execute disabled>确认清空</button>`,
      (modal, close) => {
        const confirmation = qs<HTMLInputElement>(modal, '[data-confirmation]')
        const confirmError = qs<HTMLElement>(modal, '[data-confirm-error]')
        const cancelBtn = qs<HTMLButtonElement>(modal, '[data-cancel]')
        const executeBtn = qs<HTMLButtonElement>(modal, '[data-execute]')
        const countdownEl = qs<HTMLElement>(modal, '[data-countdown]')
        const finish = (): void => { close(); closeModal = null; stopCountdown(); token = '' }

        // 确认语输入变化时按精确匹配启用/禁用清空按钮。
        cleanups.push(on(confirmation, 'input', () => {
          executeBtn.disabled = busy || confirmation.value !== PHRASE
        }))
        // 取消按钮在请求进行中不可用，点击后关闭弹层并作废令牌。
        cleanups.push(on(cancelBtn, 'click', () => {
          if (!busy) finish()
        }))
        // 表单回车提交与按钮点击共用 execute，避免重复触发。
        cleanups.push(on(modal, 'submit', (event) => {
          event.preventDefault()
          void execute(finish, confirmation, confirmError, executeBtn)
        }))
        cleanups.push(on(executeBtn, 'click', () => {
          void execute(finish, confirmation, confirmError, executeBtn)
        }))

        // 每秒递减倒计时，归零时关闭弹层并提示重新验证密码。
        countdown = window.setInterval(() => {
          seconds = Math.max(0, seconds - 1)
          countdownEl.textContent = String(seconds)
          if (seconds === 0) {
            stopCountdown()
            finish()
            showPageError('确认时间已过，请重新验证密码')
          }
        }, 1000)
      }
    )
  }

  // ---- 执行清空 ----
  /** 提交令牌与确认语执行清空；400 视为令牌过期并回到密码验证，其他错误允许在弹层内重试。 */
  async function execute(
    finish: () => void,
    confirmation: HTMLInputElement,
    confirmError: HTMLElement,
    executeBtn: HTMLButtonElement
  ): Promise<void> {
    if (busy || !token || confirmation.value !== PHRASE) return
    busy = true
    confirmError.textContent = ''
    confirmError.classList.add('hidden')
    confirmation.disabled = true
    executeBtn.disabled = true
    executeBtn.textContent = '正在清空…'
    try {
      const result = await api<DataResetExecuteResult>('/system/data-reset/execute', {
        method: 'POST',
        body: { token, confirmation: confirmation.value }
      })
      if (disposed) return
      finish()
      await logout()
      window.location.hash = '#/login'
      toastSuccess(`已清空 ${result.deleted} 条记录，请重新登录`)
    } catch (error) {
      if (disposed) return
      if (error instanceof ApiError && error.status === 400) {
        finish()
        showPageError(error.message)
      } else {
        confirmError.textContent = errorText(error)
        confirmError.classList.remove('hidden')
        confirmation.disabled = false
        executeBtn.disabled = confirmation.value !== PHRASE
        executeBtn.textContent = '确认清空'
      }
    } finally {
      busy = false
      sync()
    }
  }

  // ---- 事件绑定与清理 ----
  cleanups.push(on(password, 'input', sync))
  // 密码表单提交时阻止默认跳转并触发验证。
  cleanups.push(on(form, 'submit', (event) => {
    event.preventDefault()
    void verify()
  }))
  sync()

  return () => {
    disposed = true
    cleanups.forEach((dispose) => dispose())
    closeConfirm()
  }
}
