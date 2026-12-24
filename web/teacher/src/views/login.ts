/** 教师端登录页（#/login）：账号密码登录；账号未设密时密码留空即可凭 setupToken 直接进入设密页，只需填写两次新密码，成功后写入凭证并跳转 redirect 指定页面。 */
import { api, asRecord, pick, str } from '../api/http'
import { navigate } from '../router'
import { signIn } from '../store/auth'
import { errorText, esc, qs, toast } from '../ui/dom'

/** 从 hash 查询串取登录后的跳转目标；仅允许以单个 / 开头的站内路径，防止开放重定向，缺省为 /dashboard。 */
function redirectTarget(): string {
  const raw = window.location.hash.split('?')[1] || ''
  const target = new URLSearchParams(raw).get('redirect') || '/dashboard'
  return target.startsWith('/') && !target.startsWith('//') ? target : '/dashboard'
}

/** 提取接口返回的 message 或 msg 文案，缺失时回退到兜底提示。 */
function payloadMessage(payload: Record<string, unknown>, fallback: string): string {
  return str(pick(payload, 'message', 'msg'), fallback)
}

// ---- 登录页容器与面板切换 ----
/** 渲染登录页并在「账号密码登录」与「首次设密」两个面板间切换；只有取得正式 token 后才写入登录态。 */
export default function render(root: HTMLElement): void {
  root.innerHTML = `<div class="login-page">
    <div class="card login-card">
      <h1>毕业论文全过程管理</h1>
      <p class="sub">教师端</p>
      <div data-panel></div>
    </div>
  </div>`
  const panel = qs<HTMLElement>(root, '[data-panel]')

// ---- 账号密码登录 ----
  /** 渲染登录表单；提交时禁用按钮防重复，按 needPasswordSetup 或 setupToken 且无 token 判断是否转入首次设密，否则校验返回凭证后登录。 */
  function showLogin(notice: string): void {
    panel.innerHTML = `<form data-login-form>
      <div class="field"><label for="t-account">教师账号</label>
        <input id="t-account" class="input" name="account" autocomplete="username" required maxlength="64" placeholder="请输入教师账号" />
      </div>
      <div class="field"><label for="t-password">登录密码</label>
        <input id="t-password" class="input" name="password" type="password" autocomplete="current-password" placeholder="请输入登录密码，未设密可留空" />
      </div>
      <div class="error-box ${notice ? '' : 'hidden'}" data-form-error>${esc(notice)}</div>
      <button class="btn primary" type="submit" style="width:100%">登录</button>
    </form>`
    const form = qs<HTMLFormElement>(panel, '[data-login-form]')
    const errorBox = qs<HTMLElement>(form, '[data-form-error]')
    const submit = qs<HTMLButtonElement>(form, 'button[type="submit"]')
    qs<HTMLInputElement>(form, '[name="account"]').focus()
    // 提交账号密码：优先识别首次设密标记，避免把 setupToken 当作正式登录凭证。
    form.addEventListener('submit', async (event) => {
      event.preventDefault()
      const data = new FormData(form)
      const account = String(data.get('account') || '').trim()
      const password = String(data.get('password') || '')
      errorBox.classList.add('hidden')
      submit.disabled = true
      submit.textContent = '登录中…'
      try {
        const payload = await api<unknown>('/teacher/auth/login', {
          method: 'POST',
          body: { account, password }
        })
        const record = asRecord(payload)
        const nested = asRecord(record.data)
        const setupToken = str(pick(record, 'setupToken', 'setup_token') ?? pick(nested, 'setupToken', 'setup_token'))
        const needSetup = record.needPasswordSetup === true
          || nested.needPasswordSetup === true
          || record.need_password_setup === true
          || (Boolean(setupToken) && (record.token === undefined || record.token === null))
        if (needSetup && setupToken) {
          showSetup(setupToken, payloadMessage(record, '该账号尚未设置密码，请先设置登录密码'))
          return
        }
        const token = str(pick(record, 'token', 'accessToken') ?? pick(nested, 'token', 'accessToken'))
        if (!token) throw new Error('登录未返回有效凭证，请重试')
        signIn(token)
        navigate(redirectTarget())
      } catch (error) {
        errorBox.textContent = errorText(error)
        errorBox.classList.remove('hidden')
      } finally {
        submit.disabled = false
        submit.textContent = '登录'
      }
    })
  }

// ---- 首次设密 ----
  /** 渲染首次设密表单，凭一次性 setupToken 设置新密码；前端校验两次密码一致，后端校验密码规则，成功后凭返回的正式 token 进入工作台。 */
  function showSetup(setupToken: string, notice: string): void {
    panel.innerHTML = `<div class="error-box" data-form-error>${esc(notice)}</div>
      <form data-setup-form>
        <div class="field"><label for="t-new-password">新密码</label>
          <input id="t-new-password" class="input" name="newPassword" type="password" autocomplete="new-password" required placeholder="请输入新密码" />
        </div>
        <div class="field"><label for="t-confirm-password">确认新密码</label>
          <input id="t-confirm-password" class="input" name="confirmPassword" type="password" autocomplete="new-password" required placeholder="请再次输入新密码" />
        </div>
        <div class="error-box hidden" data-setup-error></div>
        <button class="btn primary" type="submit" style="width:100%">设置密码并进入</button>
      </form>`
    const form = qs<HTMLFormElement>(panel, '[data-setup-form]')
    const errorBox = qs<HTMLElement>(form, '[data-setup-error]')
    const submit = qs<HTMLButtonElement>(form, 'button[type="submit"]')
    qs<HTMLInputElement>(form, '[name="newPassword"]').focus()

    // ---- 提交首次设密 ----
    form.addEventListener('submit', async (event) => {
      event.preventDefault()
      const data = new FormData(form)
      const newPassword = String(data.get('newPassword') || '')
      const confirmPassword = String(data.get('confirmPassword') || '')
      if (newPassword !== confirmPassword) {
        errorBox.textContent = '两次输入的密码不一致'
        errorBox.classList.remove('hidden')
        return
      }
      errorBox.classList.add('hidden')
      submit.disabled = true
      submit.textContent = '提交中…'
      try {
        const payload = await api<unknown>('/teacher/auth/first-password', {
          method: 'POST',
          body: { setupToken, newPassword }
        })
        const record = asRecord(payload)
        const nested = asRecord(record.data)
        const token = str(pick(record, 'token', 'accessToken') ?? pick(nested, 'token', 'accessToken'))
        if (!token) throw new Error('设置成功，请重新登录')
        signIn(token)
        toast('密码设置成功', 'success')
        navigate('/dashboard')
      } catch (error) {
        errorBox.textContent = errorText(error)
        errorBox.classList.remove('hidden')
      } finally {
        submit.disabled = false
        submit.textContent = '设置密码并进入'
      }
    })
  }

// ---- 初始渲染 ----
  showLogin('')
}
