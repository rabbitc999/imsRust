/** 教师端智能助手页（#/ai）：与后端 AI 对话，维护 conversationId 以延续多轮上下文；发送期间禁用按钮防止并发请求，失败消息以 error 角色内联展示。 */
import { api, asRecord, pick, str } from '../api/http'
import { errorText, esc, qs } from '../ui/dom'

/** 对话记录角色：用户提问、助手回复或错误提示。 */
interface ChatMessage {
  role: 'user' | 'assistant' | 'error'
  content: string
}

/** 渲染对话页面并维护本地消息历史与会话标识；页面加载时异步检查 AI 服务可用性。 */
export default function render(root: HTMLElement): void {
  // 页面骨架：消息区、输入框与服务状态标记。
  root.innerHTML = `<div class="page-title"><h1>智能助手</h1><span class="badge grey" data-status>检查服务中</span></div>
    <div class="card ai-chat">
      <div class="messages" data-messages></div>
      <div class="composer">
        <div class="row">
          <textarea class="textarea grow" data-input rows="2" placeholder="输入问题，例如如何查看所带学生的审核进度"></textarea>
          <button class="btn primary" type="button" data-send>发送</button>
        </div>
        <div class="hint">回车发送，Shift + 回车换行</div>
      </div>
    </div>`

  const messagesBox = qs<HTMLElement>(root, '[data-messages]')
  const input = qs<HTMLTextAreaElement>(root, '[data-input]')
  const send = qs<HTMLButtonElement>(root, '[data-send]')
  const statusBadge = qs<HTMLElement>(root, '[data-status]')
  const history: ChatMessage[] = []
  let conversationId = ''

  // ---- 消息列表渲染 ----
  /** 按历史顺序重绘气泡并滚动到底部；空历史时展示引导文案。 */
  function draw(): void {
    messagesBox.innerHTML = history.length
      ? history.map((item) => `<div class="msg ${esc(item.role)}"><div class="bubble">${esc(item.content)}</div></div>`).join('')
      : '<div class="empty">可以询问论文指导、审核流程或成绩相关的问题</div>'
    messagesBox.scrollTop = messagesBox.scrollHeight
  }

  // ---- 发送消息与回复处理 ----
  /** 空白消息或发送中直接忽略；先插入用户消息与占位回复，成功后替换回复并更新 conversationId，异常转为错误气泡。 */
  async function sendMessage(): Promise<void> {
    const message = input.value.trim()
    if (!message || send.disabled) return
    history.push({ role: 'user', content: message })
    input.value = ''
    history.push({ role: 'assistant', content: '正在回复…' })
    draw()
    send.disabled = true
    try {
      const payload = await api<unknown>('/teacher/ai/chat', {
        method: 'POST',
        body: conversationId ? { message, conversationId } : { message }
      })
      const record = asRecord(payload)
      const nested = asRecord(record.data)
      const reply = str(pick(record, 'reply', 'answer', 'content', 'message') ?? pick(nested, 'reply', 'answer', 'content', 'message'), '已收到你的问题')
      const nextId = str(pick(record, 'conversationId', 'conversation_id') ?? pick(nested, 'conversationId', 'conversation_id'))
      if (nextId) conversationId = nextId
      history[history.length - 1] = { role: 'assistant', content: reply }
    } catch (error) {
      history[history.length - 1] = { role: 'error', content: errorText(error) }
    } finally {
      send.disabled = false
      draw()
      input.focus()
    }
  }

  // ---- 发送按钮与回车快捷键 ----
  send.addEventListener('click', () => { void sendMessage() })
  // Enter 发送、Shift + Enter 换行。
  input.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault()
      void sendMessage()
    }
  })

  draw()
  // ---- 服务状态检查 ----
  void (async () => {
    try {
      const payload = await api<unknown>('/teacher/ai/status')
      const record = asRecord(payload)
      const nested = asRecord(record.data)
      const available = pick(record, 'available', 'enabled') ?? pick(nested, 'available', 'enabled')
      statusBadge.className = available === false ? 'badge danger' : 'badge ok'
      statusBadge.textContent = available === false ? '暂不可用' : '服务正常'
    } catch {
      statusBadge.className = 'badge warn'
      statusBadge.textContent = '状态未知'
    }
  })()
}
