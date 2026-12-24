/** 学生端智能助手页（#/ai）：加载服务状态与历史对话，维护 conversationId 延续多轮上下文；请求期间禁用发送按钮防止重复提问，异常以内联错误气泡呈现。 */
import { api, asRecord, pick, str, toList } from '../api/http'
import { errorText, esc, qs } from '../ui/dom'

/** 对话消息角色：学生提问、助手回复或错误提示。 */
interface ChatMessage {
  role: 'user' | 'assistant' | 'error'
  content: string
}

/** 渲染对话界面并异步恢复历史记录；输入为空或正在回复时忽略发送。 */
export default function render(root: HTMLElement): void {
  // 页面骨架与服务状态标记。
  root.innerHTML = `<div class="page-title"><h1>智能助手</h1><span class="badge grey" data-status>检查服务中</span></div>
    <div class="card ai-chat">
      <div class="messages" data-messages></div>
      <div class="composer">
        <div class="row">
          <textarea class="textarea grow" data-input rows="2" placeholder="输入问题，例如开题报告需要准备哪些材料"></textarea>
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
  /** 按历史顺序重绘全部消息并滚动到底部；无记录时展示引导文案。 */
  function draw(): void {
    messagesBox.innerHTML = history.length
      ? history.map((item) => `<div class="msg ${esc(item.role)}"><div class="bubble">${esc(item.content)}</div></div>`).join('')
      : '<div class="empty">可以询问论文流程、材料提交或成绩相关的问题</div>'
    messagesBox.scrollTop = messagesBox.scrollHeight
  }

  // ---- 发送消息与回复处理 ----
  /** 先占位「正在回复…」，成功后用服务端 reply 替换并保存 conversationId，失败转为 error 消息；finally 中恢复发送按钮与焦点。 */
  async function sendMessage(): Promise<void> {
    const message = input.value.trim()
    if (!message || send.disabled) return
    history.push({ role: 'user', content: message })
    input.value = ''
    history.push({ role: 'assistant', content: '正在回复…' })
    draw()
    send.disabled = true
    try {
      const payload = await api<unknown>('/student/ai/chat', {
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

  // ---- 发送按钮与快捷键 ----
  send.addEventListener('click', () => { void sendMessage() })
  // Enter 发送、Shift + Enter 换行。
  input.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault()
      void sendMessage()
    }
  })

  draw()
  // ---- 服务状态与历史恢复 ----
  void (async () => {
    try {
      const [statusPayload, historyPayload] = await Promise.all([
        api<unknown>('/student/ai/status'),
        api<unknown>('/student/ai/history').catch(() => null)
      ])
      const record = asRecord(statusPayload)
      const nested = asRecord(record.data)
      const available = pick(record, 'available', 'enabled') ?? pick(nested, 'available', 'enabled')
      statusBadge.className = available === false ? 'badge danger' : 'badge ok'
      statusBadge.textContent = available === false ? '暂不可用' : '服务正常'
      // 历史接口失败时静默跳过，仅影响历史展示而不影响状态标记。
      if (historyPayload) {
        const rootRecord = asRecord(historyPayload)
        const list = toList<unknown>(historyPayload)[0]
          ? toList<unknown>(historyPayload)
          : toList<unknown>(rootRecord.messages ?? rootRecord.items ?? rootRecord.data)
        for (const raw of list) {
          const item = asRecord(raw)
          const role = str(pick(item, 'role', 'sender')).toLowerCase()
          const content = str(pick(item, 'content', 'text', 'message'))
          if (!content) continue
          if (role === 'user' || role === 'student') history.push({ role: 'user', content })
          else if (role === 'assistant' || role === 'ai' || role === 'bot') history.push({ role: 'assistant', content })
        }
        if (history.length) draw()
      }
    } catch {
      statusBadge.className = 'badge warn'
      statusBadge.textContent = '状态未知'
    }
  })()
}
