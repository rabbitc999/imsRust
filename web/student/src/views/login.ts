/** 学生端登录页（#/login）：包含账号密码登录、首次设密与学生注册三个面板；账号未设密时密码留空即可凭 setupToken 直接进入设密页，只需填写两次新密码，注册需邮箱验证码，成功后写入令牌并跳转 redirect 指定的站内路径。 */
import { api, asRecord, pick, str } from '../api/http'
import { navigate } from '../router'
import { signIn } from '../store/auth'
import { errorText, qs, toast } from '../ui/dom'
import { templates } from '../ui/templates'

/** 登录页统一文案，由模板变量注入，页面结构不含硬编码 HTML。 */
const LABELS = {
  title: '毕业论文全过程管理',
  subtitle: '学生端',
  accountLabel: '学号',
  accountPlaceholder: '请输入学号',
  passwordLabel: '登录密码',
  passwordPlaceholder: '请输入登录密码，未设密可留空',
  submitLabel: '登录',
  registerLabel: '学生注册',
  newPasswordLabel: '新密码',
  newPasswordPlaceholder: '请输入新密码',
  confirmPasswordLabel: '确认新密码',
  confirmPasswordPlaceholder: '请再次输入新密码',
  nameLabel: '姓名',
  namePlaceholder: '请输入姓名',
  genderLabel: '性别',
  cohortLabel: '届别',
  defaultCohort: '2027',
  emailLabel: '邮箱',
  emailPlaceholder: '请输入邮箱',
  codeLabel: '邮箱验证码',
  codePlaceholder: '请输入验证码',
  sendCodeLabel: '获取验证码',
  passwordPlaceholderReg: '请设置登录密码',
  confirmPasswordPlaceholderReg: '请再次输入密码',
  submitRegLabel: '注册并进入',
  backLoginLabel: '返回登录'
}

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
/** 渲染登录页并在登录、首次设密、注册三个面板间切换；只有取得正式 token 后才写入登录态。 */
export default function render(root: HTMLElement): void {
  // 页面容器：三个面板共用同一挂载点。
  root.innerHTML = templates.render('student_login', {
    title: LABELS.title,
    subtitle: LABELS.subtitle
  })
  const panel = qs<HTMLElement>(root, '[data-panel]')

  // ---- 账号密码登录 ----
  /** 渲染登录表单；提交时禁用按钮防重复，按 needPasswordSetup 或 setupToken 且无 token 判断是否转入首次设密，否则校验返回凭证后登录。 */
  function showLogin(notice: string): void {
    panel.innerHTML = templates.render('student_login_form', {
      accountLabel: LABELS.accountLabel,
      accountPlaceholder: LABELS.accountPlaceholder,
      passwordLabel: LABELS.passwordLabel,
      passwordPlaceholder: LABELS.passwordPlaceholder,
      submitLabel: LABELS.submitLabel,
      registerLabel: LABELS.registerLabel,
      notice,
      errorClass: notice ? '' : 'hidden'
    })
    const form = qs<HTMLFormElement>(panel, '[data-login-form]')
    // 提交账号密码：仅凭正式 token 登录，setupToken 仅用于首次设密。
    qs<HTMLButtonElement>(form, '[data-show-register]').addEventListener('click', () => showRegister(''))
    const errorBox = qs<HTMLElement>(form, '[data-form-error]')
    const submit = qs<HTMLButtonElement>(form, 'button[type="submit"]')
    qs<HTMLInputElement>(form, '[name="account"]').focus()
    form.addEventListener('submit', async (event) => {
      event.preventDefault()
      const data = new FormData(form)
      const account = String(data.get('account') || '').trim()
      const password = String(data.get('password') || '')
      errorBox.classList.add('hidden')
      submit.disabled = true
      submit.textContent = '登录中…'
      try {
        const payload = await api<unknown>('/student/auth/login', {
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
  /** 渲染首次设密表单，凭一次性 setupToken 设置新密码；前端校验两次密码一致，后端校验密码规则，成功后凭正式 token 进入工作台。 */
  function showSetup(setupToken: string, notice: string): void {
    panel.innerHTML = templates.render('student_setup_form', {
      notice,
      newPasswordLabel: LABELS.newPasswordLabel,
      newPasswordPlaceholder: LABELS.newPasswordPlaceholder,
      confirmPasswordLabel: LABELS.confirmPasswordLabel,
      confirmPasswordPlaceholder: LABELS.confirmPasswordPlaceholder,
      submitLabel: '设置密码并进入'
    })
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
        const payload = await api<unknown>('/student/auth/first-password', {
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

  // ---- 学生注册 ----
  /** 渲染注册表单并收集学号、姓名、性别、届别、邮箱、验证码与密码；前端校验两次密码一致，邮箱验证码用途为 REGISTER，成功后凭返回 token 进入工作台。 */
  function showRegister(notice: string): void {
    panel.innerHTML = templates.render('student_register_form', {
      ...LABELS,
      passwordPlaceholder: LABELS.passwordPlaceholderReg,
      confirmPasswordPlaceholder: LABELS.confirmPasswordPlaceholderReg,
      submitLabel: LABELS.submitRegLabel,
      notice,
      errorClass: notice ? '' : 'hidden'
    })
    const form = qs<HTMLFormElement>(panel, '[data-register-form]')
    const errorBox = qs<HTMLElement>(form, '[data-register-error]')
    const submit = qs<HTMLButtonElement>(form, 'button[type="submit"]')
    const sendButton = qs<HTMLButtonElement>(form, '[data-send-code]')
    qs<HTMLButtonElement>(form, '[data-back-login]').addEventListener('click', () => showLogin(''))

    // ---- 发送注册验证码 ----
    sendButton.addEventListener('click', async () => {
      const email = String(new FormData(form).get('email') || '').trim()
      if (!email) {
        errorBox.textContent = '请先填写邮箱'
        errorBox.classList.remove('hidden')
        return
      }
      errorBox.classList.add('hidden')
      sendButton.disabled = true
      sendButton.textContent = '发送中…'
      try {
        await api<unknown>('/student/auth/email/code', {
          method: 'POST',
          body: { email, purpose: 'REGISTER' }
        })
        toast('验证码已发送，请查收邮箱', 'success')
      } catch (error) {
        errorBox.textContent = errorText(error)
        errorBox.classList.remove('hidden')
      } finally {
        sendButton.disabled = false
        sendButton.textContent = '获取验证码'
      }
    })

    // ---- 提交注册 ----
    form.addEventListener('submit', async (event) => {
      event.preventDefault()
      const data = new FormData(form)
      const password = String(data.get('password') || '')
      const confirmPassword = String(data.get('confirmPassword') || '')
      if (password !== confirmPassword) {
        errorBox.textContent = '两次输入的密码不一致'
        errorBox.classList.remove('hidden')
        return
      }
      errorBox.classList.add('hidden')
      submit.disabled = true
      submit.textContent = '注册中…'
      try {
        const payload = await api<unknown>('/student/auth/register', {
          method: 'POST',
          body: {
            account: String(data.get('account') || '').trim(),
            name: String(data.get('name') || '').trim(),
            gender: String(data.get('gender') || '男'),
            cohort: Number(data.get('cohort') || 2027),
            email: String(data.get('email') || '').trim(),
            code: String(data.get('code') || '').trim(),
            password
          }
        })
        const record = asRecord(payload)
        const nested = asRecord(record.data)
        const token = str(pick(record, 'token', 'accessToken') ?? pick(nested, 'token', 'accessToken'))
        if (!token) throw new Error('注册完成，请返回登录')
        signIn(token)
        toast('注册成功', 'success')
        navigate('/dashboard')
      } catch (error) {
        errorBox.textContent = errorText(error)
        errorBox.classList.remove('hidden')
      } finally {
        submit.disabled = false
        submit.textContent = '注册并进入'
      }
    })
  }

  // ---- 初始展示 ----
  showLogin('')
}
