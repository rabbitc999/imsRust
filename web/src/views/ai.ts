/**
 * 智能助手对话页（/#/ai）：会话归档、NDJSON 流式回复、附件上传、工具权限与历史记录。
 * 支持模型与工具档位选择、停止本轮、会话切换/重命名/删除，以及查看可用工具、外部服务与操作手册。
 * 离开页面时取消进行中的轮次、关闭弹层并释放本地预览 URL。
 */
import { api, streamChat, upload } from '../api/http'
import { toast, toastError, toastSuccess } from '../api/toast'
import { auth, can } from '../store/auth'
import { confirmDialog, downloadBlob, esc, newId, on, openModal, qs, qsa } from '../ui/dom'
import type { ApiErrorFields } from '../types/api'
import type {
  AiConversation, AiStatus, AuditRecord, ChatAttachment, ChatErrorDescription,
  ChatEvent, ChatMessage, StreamChatRequest, ToolLevel
} from '../types/ai'

// 工具权限档位，由低到高，限制编辑弹层与对话页可选的权限上限。
const TOOL_LEVELS: ToolLevel[] = [
  { id: 'READ_ONLY', label: '仅读取' },
  { id: 'ADD', label: '可添加' },
  { id: 'ADD_EDIT', label: '可添加编辑' },
  { id: 'FULL', label: '所有权限' }
]

// 模型服务异常（source='model'）按 HTTP 状态对应的业务提示。
const MODEL_ERRORS: Record<number, string> = {
  0: '服务器暂时连不上模型服务，请检查服务地址和服务器网络。',
  400: '模型服务无法处理这条消息，请检查所选模型是否支持当前附件和工具。',
  401: '模型服务的身份验证失败，请联系管理员检查服务端模型密钥。',
  402: '模型服务账户可能余额不足，请联系管理员检查计费状态。',
  403: '模型服务拒绝了请求，请联系管理员检查该密钥是否有权使用所选模型。',
  404: '模型服务找不到所选模型或接口，请尝试切换模型，或联系管理员检查模型标识和服务地址。',
  408: '等待模型回复超时。可以稍后重试，或缩短消息再发送。',
  413: '发送给模型的内容过大，请减少附件或缩短消息。',
  422: '模型服务无法处理当前内容，请检查图片格式和所选模型的能力。',
  429: '模型服务暂时限制了请求频率，或用量已达上限。请稍后重试，或联系管理员检查额度。'
}

// 系统自身异常按 HTTP 状态对应的业务提示。
const APP_ERRORS: Record<number, string> = {
  0: '浏览器暂时连不上系统服务，请检查网络和系统服务是否在线。',
  401: '登录已失效，请重新登录后再发送。',
  403: '当前账号没有执行此操作的权限，请检查所选模型或联系管理员。',
  404: '找不到所请求的接口或附件，请刷新页面或重新选择附件。',
  413: '附件超过上传大小限制，请选择更小的文件。',
  429: '系统收到的请求过多，请稍后再试。'
}

/** 按 source 与 HTTP 状态把异常转成业务文案，保留原始诊断；兼容旧版 message 中内嵌 HTTP 状态码的格式。 */
function describeChatError(error: unknown): ChatErrorDescription {
  const err = (error ?? {}) as ApiErrorFields & { message?: string }
  const raw = err.message || '未知错误'
  const legacy = raw.match(/HTTP(?:\s+status)?\s*(\d{1,3})\b/i)
  const status = err.status ?? (legacy ? Number(legacy[1]) : undefined)
  const model = err.source === 'model' || Boolean(legacy && err.status == null)
  const detail = err.detail || raw
  const code = Number.isInteger(status) && (status as number) >= 0 ? 'HTTP ' + status : ''
  const known = status !== undefined ? (model ? MODEL_ERRORS[status] : APP_ERRORS[status]) : undefined
  const server = status !== undefined && status >= 500
  const friendly = known || (model
    ? (server ? '模型服务暂时无法响应，请稍后重试。' : '模型回复失败，请查看错误详情。')
    : (server ? '系统暂时无法完成请求，请稍后重试。' : raw))
  return { text: friendly, detail: [code, detail].filter(Boolean).join(' · ') }
}

/** 仅允许 http(s)、站内绝对路径、锚点与相对路径，阻止 javascript: 等危险协议进入 Markdown 链接。 */
function safeLinkUrl(url: string): boolean {
  return /^https?:\/\/[^\s]*$/i.test(url)
    || /^\/[^/\\]*$/.test(url)
    || /^#[a-zA-Z0-9_-]+$/.test(url)
    || /^[a-zA-Z0-9_./-]+$/.test(url)
}

/** 先 esc 再做有限 Markdown 转换（代码块、行内代码、粗斜体、安全链接、标题与列表）；代码块暂存占位避免被行内规则破坏。 */
function renderMarkdown(text: string): string {
  const escaped = esc(text)
  const blocks: string[] = []
  const stash = (html: string): string => `\u0000M${blocks.push(html) - 1}\u0000`

  // ---- 暂存代码块与行内代码 ----
  let source = escaped.replace(/```[^\n]*\n?([\s\S]*?)```/g, (_full, code: string) =>
    stash(`<pre><code>${String(code).replace(/\n$/, '')}</code></pre>`))
  source = source.replace(/`([^`\n]+)`/g, (_full, code: string) => stash(`<code>${code}</code>`))

  // ---- 行内格式与块级刷新 ----
  const inline = (value: string): string => {
    let out = value.replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>')
    out = out.replace(/(^|[^*])\*([^*\n]+)\*/g, '$1<em>$2</em>')
    out = out.replace(/\[([^\]\n]+)\]\(([^)\s]+)\)/g, (_full, label: string, url: string) =>
      safeLinkUrl(url) ? `<a href="${url}" target="_blank" rel="noopener noreferrer">${label}</a>` : label)
    return out.replace(/\n/g, '<br />')
  }

  const lines = source.split('\n')
  const output: string[] = []
  let paragraph: string[] = []
  let listType: 'ul' | 'ol' | '' = ''
  let listItems: string[] = []
  const isBlock = (value: string): boolean => /^\u0000M\d+\u0000$/.test(value.trim())

  const flushParagraph = (): void => {
    if (!paragraph.length) return
    output.push(`<p>${inline(paragraph.join('\n'))}</p>`)
    paragraph = []
  }
  const flushList = (): void => {
    if (!listType || !listItems.length) return
    output.push(`<${listType}>${listItems.join('')}</${listType}>`)
    listType = ''
    listItems = []
  }

  // ---- 逐行解析标题、列表与段落 ----
  for (const line of lines) {
    const trimmed = line.trim()
    if (!trimmed) {
      flushParagraph()
      flushList()
      continue
    }
    if (isBlock(line)) {
      flushParagraph()
      flushList()
      output.push(trimmed)
      continue
    }
    const heading = /^(#{1,4})\s+(.*)$/.exec(line)
    if (heading) {
      flushParagraph()
      flushList()
      output.push(`<h4>${inline(heading[2])}</h4>`)
      continue
    }
    const bullet = /^\s*[-*+]\s+(.*)$/.exec(line)
    const numbered = /^\s*\d+[.)]\s+(.*)$/.exec(line)
    if (bullet || numbered) {
      flushParagraph()
      const nextType: 'ul' | 'ol' = bullet ? 'ul' : 'ol'
      if (listType && listType !== nextType) flushList()
      listType = nextType
      listItems.push(`<li>${inline((bullet || numbered)![1])}</li>`)
      continue
    }
    flushList()
    paragraph.push(line)
  }
  flushParagraph()
  flushList()

  return output.join('').replace(/\u0000M(\d+)\u0000/g, (_full, index: string) => blocks[Number(index)] ?? '')
}

/** /ai/history 归档响应，包含上下文消息、摘要、覆盖数与工具记录。 */
interface HistoryArchive {
  version?: number
  messages?: ChatMessage[]
  summary?: string
  covered?: number
  audit?: AuditRecord[]
}

/** 对话页全部可变状态；sending/managing 控制并发，runId 用于取消当前轮次。 */
interface ChatState {
  status: AiStatus | null
  statusError: string
  messages: ChatMessage[]
  conversations: AiConversation[]
  conversationId: string
  editingTitle: boolean
  conversationTitle: string
  input: string
  allowTools: boolean
  toolAccess: string
  sending: boolean
  managing: boolean
  deepThinking: boolean
  allowFileWrites: boolean
  selectedModel: string
  attachments: ChatAttachment[]
  runId: string
  stopping: boolean
  started: boolean
  tab: 'chat' | 'tools' | 'external' | 'manual'
}

// 页面局部样式，仅作用于本页消息、附件与侧栏展示。
const STYLE = `<style>
.aiv-note { margin: 8px 0 0; padding: 8px 10px; border-radius: 8px; background: var(--primary-weak); color: var(--text); font-size: 13px; }
.aiv-note.error { background: var(--danger-weak); color: var(--danger); }
.aiv-warning { border-left: 3px solid var(--warn); padding-left: 10px; }
.aiv-warning summary, .aiv-thinking summary, .aiv-audit summary { cursor: pointer; }
.aiv-warning pre, .aiv-audit pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 9rem; overflow: auto; margin: 6px 0 0; font-size: 12px; }
.aiv-attach { display: inline-flex; align-items: center; gap: 6px; padding: 4px 8px; border: 1px solid var(--border); border-radius: 8px; background: var(--panel); color: var(--text); font-size: 12.5px; max-width: 100%; cursor: pointer; }
.aiv-attach img { width: 34px; height: 34px; object-fit: cover; border-radius: 5px; }
.aiv-attach span { max-width: 160px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.aiv-pending { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 8px; }
.aiv-pending .aiv-attach button { border: 0; background: none; color: var(--danger); cursor: pointer; font-size: 16px; line-height: 1; }
.aiv-audit { margin-top: 6px; display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.aiv-side-head { display: flex; align-items: center; justify-content: space-between; gap: 6px; padding: 12px 12px 6px; }
.aiv-side-foot { display: flex; flex-direction: column; gap: 6px; padding: 10px; border-top: 1px solid var(--border); }
.aiv-conv-link { display: block; width: 100%; text-align: left; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.aiv-conv-actions { display: flex; gap: 4px; padding: 2px 4px 6px; }
.aiv-conv-edit { display: flex; gap: 4px; padding: 4px; }
.aiv-tools-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(190px, 1fr)); gap: 8px; margin-top: 12px; }
.aiv-tool-card { padding: 8px 10px; border: 1px solid var(--border); border-radius: 8px; background: var(--panel-2); }
.aiv-list-line { padding: 6px 0; border-bottom: 1px solid var(--border); }
.aiv-archive { max-height: 46vh; overflow: auto; padding: 6px 10px; border: 1px solid var(--border); border-radius: 8px; }
</style>`

/**
 * 渲染 /#/ai 对话页：加载状态与历史会话，发送消息后逐事件渲染回复与工具审计。
 * 文件与图片附件每轮最多 4 个、单个不超过 10MB；工具权限受所选模型上限与账号权限双重约束。
 * 销毁时通过 disposed 忽略迟到事件，并取消进行中的轮次。
 */
export default function render(
  root: HTMLElement,
  _params: Record<string, string>,
  _query: URLSearchParams
): () => void {
  const cleanups: Array<() => void> = []
  const previews = new Set<string>()
  let disposed = false
  let closeModal: (() => void) | null = null

  const state: ChatState = {
    status: null,
    statusError: '',
    messages: [],
    conversations: [],
    conversationId: '',
    editingTitle: false,
    conversationTitle: '',
    input: '',
    allowTools: true,
    toolAccess: 'READ_ONLY',
    sending: false,
    managing: false,
    deepThinking: false,
    allowFileWrites: false,
    selectedModel: '',
    attachments: [],
    runId: '',
    stopping: false,
    started: false,
    tab: 'chat'
  }

  // ---- 状态与页面骨架 ----
  root.innerHTML = `${STYLE}
<div class="aiv-page" style="display:flex;flex-direction:column;gap:14px">
  <div class="card" style="padding:12px 16px" data-status></div>
  <div class="tabs">
    <button class="tab on" type="button" data-tab-btn="chat">对话</button>
    <button class="tab" type="button" data-tab-btn="tools">可用工具</button>
    <button class="tab" type="button" data-tab-btn="external">外部服务</button>
    <button class="tab" type="button" data-tab-btn="manual">操作手册</button>
  </div>
  <div class="ai-layout" data-panel="chat">
    <aside class="card ai-side" aria-label="历史对话">
      <div class="aiv-side-head"><h3>历史对话</h3>
        <button class="btn sm" type="button" data-action="new-conv">新建</button>
      </div>
      <div class="list" data-conv-list></div>
      <div class="aiv-side-foot">
        <button class="btn sm" type="button" data-action="archive">历史归档</button>
        <button class="btn sm" type="button" data-action="reset">重置上下文</button>
        <button class="btn sm hidden" type="button" data-action="reload" data-manage>重建会话</button>
      </div>
    </aside>
    <section class="card ai-main">
      <div class="ai-messages" data-messages></div>
      <div class="ai-composer">
        <div class="ai-options">
          <select class="select" data-model aria-label="选择模型"></select>
          <label class="checkbox-line"><input type="checkbox" data-allow-tools /><span class="small">工具</span></label>
          <select class="select" data-tool-access aria-label="工具权限档位"></select>
          <label class="checkbox-line" title="授权本轮生成文件、关联业务附件或更新个人头像">
            <input type="checkbox" data-file-writes /><span class="small">文件写入</span>
          </label>
          <label class="checkbox-line"><input type="checkbox" data-deep-thinking /><span class="small">深度思考</span></label>
          <div class="grow"></div>
          <button class="btn sm" type="button" data-action="pick-file">添加文件</button>
          <button class="btn sm" type="button" data-action="pick-image">添加图片</button>
          <input type="file" multiple hidden data-input-file />
          <input type="file" multiple hidden accept="image/png,image/jpeg,image/webp,image/gif" data-input-image />
        </div>
        <div class="aiv-pending hidden" data-pending></div>
        <textarea class="textarea" rows="2" data-input
          placeholder="发消息，或添加文件和图片 · Enter 发送 · Ctrl+Enter 换行"></textarea>
        <div class="row between" style="margin-top:8px">
          <span class="muted small" data-note></span>
          <div class="row">
            <button class="btn primary" type="button" data-action="send">发送</button>
            <button class="btn danger hidden" type="button" data-action="stop">停止本轮</button>
          </div>
        </div>
      </div>
    </section>
  </div>
  <div class="card card-pad hidden" data-panel="tools"></div>
  <div class="card card-pad hidden" data-panel="external"></div>
  <div class="card card-pad hidden" data-panel="manual"></div>
</div>`

  const statusBox = qs<HTMLElement>(root, '[data-status]')
  const convList = qs<HTMLElement>(root, '[data-conv-list]')
  const messagesBox = qs<HTMLElement>(root, '[data-messages]')
  const modelSelect = qs<HTMLSelectElement>(root, '[data-model]')
  const allowToolsBox = qs<HTMLInputElement>(root, '[data-allow-tools]')
  const accessSelect = qs<HTMLSelectElement>(root, '[data-tool-access]')
  const fileWritesBox = qs<HTMLInputElement>(root, '[data-file-writes]')
  const deepBox = qs<HTMLInputElement>(root, '[data-deep-thinking]')
  const pendingBox = qs<HTMLElement>(root, '[data-pending]')
  const inputBox = qs<HTMLTextAreaElement>(root, '[data-input]')
  const noteBox = qs<HTMLElement>(root, '[data-note]')
  const sendBtn = qs<HTMLButtonElement>(root, '[data-action="send"]')
  const stopBtn = qs<HTMLButtonElement>(root, '[data-action="stop"]')
  const filePicker = qs<HTMLInputElement>(root, '[data-input-file]')
  const imagePicker = qs<HTMLInputElement>(root, '[data-input-image]')

  qs<HTMLElement>(root, '[data-manage]').classList.toggle('hidden', !can('ai:manage'))

  // ---- 模型与工具权限派生 ----
  const currentModel = (): AiModelOption | undefined =>
    state.status?.models.find((item) => item.id === state.selectedModel)

  type AiModelOption = NonNullable<AiStatus['models']>[number]

  /** 当前模型是否允许调用工具。 */
  const toolsAllowed = (): boolean => currentModel()?.allowTools === true
  /** 按当前模型的 maxToolAccess 截断可选工具权限档位，防止越权选择。 */
  const toolAccessOptions = (): ToolLevel[] => {
    const max = TOOL_LEVELS.findIndex((level) => level.id === currentModel()?.maxToolAccess)
    return TOOL_LEVELS.slice(0, Math.max(0, max) + 1)
  }
  /** 仅当模型允许工具、已开启工具且档位高于只读时，才允许本轮文件写入。 */
  const canWriteFiles = (): boolean => toolsAllowed() && state.allowTools && state.toolAccess !== 'READ_ONLY'
  /** 切换模型或会话失效时收回工具档位与文件写入授权，避免沿用水准。 */
  const resetToolOptions = (): void => {
    state.toolAccess = 'READ_ONLY'
    state.allowFileWrites = false
  }

  // ---- 顶部状态、历史会话与消息渲染 ----
  /** 渲染模型就绪徽标、工具/外部服务/手册数量及管理员重建会话入口。 */
  function renderStatus(): void {
    if (disposed) return
    const status = state.status
    const ready = status?.ready === true
    const model = currentModel()
    const parts = [
      `<span class="badge ${ready ? 'ok' : 'grey'}">${ready ? '已就绪' : '未启用'}</span>`,
      `<span class="muted small">模型 ${esc(model?.name || '—')} · 协议 ${esc(model?.provider || '—')}</span>`,
      `<span class="muted small">工具 ${status?.tools.length ?? 0} 个</span>`,
      `<span class="muted small">外部服务 ${status?.mcp.length ?? 0} 个</span>`,
      `<span class="muted small">操作手册 ${status?.skills.length ?? 0} 个</span>`,
      '<div class="grow"></div>',
      '<button class="btn sm" type="button" data-action="refresh-status">刷新状态</button>'
    ]
    if (can('ai:manage')) parts.push('<button class="btn sm" type="button" data-action="reload">重建会话</button>')
    let html = `<div class="row wrap">${parts.join('')}</div>`
    if (status?.reason) {
      html += `<p class="aiv-note">${esc(status.reason)}${auth.user?.isAdmin
        ? ' <button class="btn ghost sm" type="button" data-action="go-models">管理模型</button>' : ''}</p>`
    }
    if (state.statusError) html += `<p class="aiv-note error">${esc(state.statusError)}</p>`
    statusBox.innerHTML = html
  }

  /** 渲染历史会话列表与重命名表单；发送或管理会话期间禁用切换操作。 */
  function renderConversations(): void {
    if (disposed) return
    if (!state.conversations.length) {
      convList.innerHTML = '<p class="muted small" style="padding:6px">暂无历史对话</p>'
      return
    }
    const locked = state.sending || state.managing
    convList.innerHTML = `<ul style="list-style:none;margin:0;padding:0">${state.conversations.map((item) => {
      const active = item.id === state.conversationId
      if (active && state.editingTitle) {
        return `<li><form class="aiv-conv-edit" data-rename-form="${esc(item.id)}">
          <input class="input" name="title" maxlength="120" required value="${esc(state.conversationTitle)}" aria-label="对话名称" />
          <button class="btn sm" type="submit" ${locked ? 'disabled' : ''}>保存</button>
          <button class="btn ghost sm" type="button" data-action="cancel-rename">取消</button>
        </form></li>`
      }
      return `<li><button class="btn ghost aiv-conv-link ${active ? 'active' : ''}"
        type="button" data-action="select-conv" data-id="${esc(item.id)}" title="${esc(item.title)}"
        ${locked ? 'disabled' : ''}>${esc(item.title)}</button>
        ${active ? `<div class="aiv-conv-actions">
          <button class="btn ghost sm" type="button" data-action="edit-conv" data-id="${esc(item.id)}" ${locked ? 'disabled' : ''}>重命名</button>
          <button class="btn ghost sm" type="button" data-action="delete-conv" data-id="${esc(item.id)}" ${locked ? 'disabled' : ''}>删除</button>
        </div>` : ''}</li>`
    }).join('')}</ul>`
  }

  /** 将单条工具审计渲染为徽标，失败或错误码提供可展开的原始详情。 */
  function auditHtml(audit: AuditRecord): string {
    const ok = audit.result?.ok !== false
    const label = `${ok ? '调用' : '失败'} ${audit.name || '工具'}`
    const info = audit.result?.error || audit.result?.code || ''
    return `<span class="badge grey" title="${esc(info)}">${esc(label)}</span>`
      + (info ? `<details class="badge grey"><summary>详情</summary><pre>${esc(info)}</pre></details>` : '')
  }

  /** 渲染消息附件的下载按钮，图片附件显示缩略图；data-msg/data-index 用于定位下载。 */
  function attachmentsHtml(items: ChatAttachment[], messageIndex: number): string {
    return (items || []).map((item, index) => {
      const name = item.name || '文件'
      const inner = `${item.preview ? `<img src="${esc(item.preview)}" alt="${esc(name)}" />` : ''}<span>${esc(name)}</span>`
      return `<button class="aiv-attach" type="button" data-action="download" data-msg="${messageIndex}"
        data-index="${index}" title="下载 ${esc(name)}">${inner}</button>`
    }).join('')
  }

  /** 渲染全部消息（含思考过程、Markdown 回复、错误详情、附件与工具记录）并滚动到底部。 */
  function renderMessages(): void {
    if (disposed) return
    if (!state.messages.length) {
      messagesBox.innerHTML = `<div class="empty">
        <h3>向数据提问，或让助手改数据</h3>
        <p class="muted small">试试：「当前有多少员工？」「把工单 #1 的状态改成处理中」「列出状态为闲置的资产」。</p>
        <p class="muted small">助手只能看到你有权看到的数据；删除操作会先向你确认。</p>
      </div>`
      return
    }
    messagesBox.innerHTML = state.messages.map((message, messageIndex) => {
      const who = message.role === 'user' ? '我' : message.role === 'error' ? '提示' : '助手'
      let content = ''
      if (message.role === 'error') {
        content = `<div class="aiv-warning"><strong>请求遇到问题</strong>
          <div class="text">${esc(message.text || '')}</div>
          ${message.detail ? `<details><summary>查看原始信息</summary><pre>${esc(message.detail)}</pre></details>` : ''}
        </div>`
      } else if (message.thinking) {
        content = `<details class="aiv-thinking"><summary>查看思考过程</summary>
          <div class="text">${esc(message.thinking)}</div></details>`
      } else if (message.thinkingRequested) {
        content = '<div class="muted small">深度思考…</div>'
      } else if (message.html) {
        content = `<div class="md">${message.html}</div>`
      } else {
        content = `<div class="text">${esc(message.text || '')}</div>`
      }
      const files = message.attachments?.length
        ? `<div class="aiv-pending" style="margin:6px 0 0">${attachmentsHtml(message.attachments, messageIndex)}</div>` : ''
      const audit = message.audit?.length
        ? `<div class="aiv-audit"><span class="muted small">工具记录</span>${message.audit.map(auditHtml).join('')}</div>` : ''
      return `<div class="msg ${message.role}"><div class="who">${who}</div>
        <div class="bubble">${content}${files}${audit}</div></div>`
    }).join('')
    messagesBox.scrollTop = messagesBox.scrollHeight
  }

  // ---- 输入区与标签页渲染 ----
  /** 同步模型/权限下拉、发送区控件禁用态、待发附件与视觉模型提示。 */
  function renderComposer(): void {
    if (disposed) return
    const models = state.status?.models || []
    const ready = state.status?.ready === true
    modelSelect.innerHTML = models.length
      ? models.map((item) => `<option value="${esc(item.id)}">${esc(item.name)}${item.vision ? ' · 视觉' : ''}</option>`).join('')
      : '<option value="">无可用模型</option>'
    if (models.some((item) => item.id === state.selectedModel)) modelSelect.value = state.selectedModel
    else state.selectedModel = models[0]?.id || ''

    const levels = toolAccessOptions()
    if (!levels.some((level) => level.id === state.toolAccess)) state.toolAccess = 'READ_ONLY'
    accessSelect.innerHTML = levels.map((level) =>
      `<option value="${esc(level.id)}">${esc(level.label)}</option>`).join('')
    accessSelect.value = state.toolAccess

    allowToolsBox.checked = state.allowTools && toolsAllowed()
    allowToolsBox.disabled = state.sending || !toolsAllowed()
    accessSelect.disabled = state.sending || !toolsAllowed() || !state.allowTools
    fileWritesBox.checked = state.allowFileWrites && canWriteFiles()
    fileWritesBox.disabled = state.sending || !canWriteFiles()
    deepBox.checked = state.deepThinking
    deepBox.disabled = state.sending || !ready
    inputBox.disabled = state.sending
    qs<HTMLButtonElement>(root, '[data-action="pick-file"]').disabled = state.sending || !ready
    qs<HTMLButtonElement>(root, '[data-action="pick-image"]').disabled = state.sending || !ready

    pendingBox.classList.toggle('hidden', !state.attachments.length)
    pendingBox.innerHTML = state.attachments.map((item, index) => {
      const name = item.name || '文件'
      return `<span class="aiv-attach">${item.preview ? `<img src="${esc(item.preview)}" alt="${esc(name)}" />` : ''}
        <span>${esc(name)}</span>
        <button type="button" data-action="remove-attach" data-index="${index}" aria-label="移除 ${esc(name)}" ${state.sending ? 'disabled' : ''}>×</button>
      </span>`
    }).join('')

    const hasImage = state.attachments.some((item) => Boolean(item.preview))
    noteBox.textContent = hasImage && !currentModel()?.vision
      ? '当前模型只接收图片的文件信息。选择视觉模型可识别图片。' : ''
    updateActionButtons()
  }

  /** 根据就绪状态与发送/管理标记更新「发送」与「停止本轮」按钮显隐和禁用态。 */
  function updateActionButtons(): void {
    if (disposed) return
    const canSend = state.status?.ready === true && !state.sending && !state.managing
      && Boolean(state.input.trim() || state.attachments.length)
    sendBtn.classList.toggle('hidden', state.sending)
    sendBtn.disabled = !canSend
    stopBtn.classList.toggle('hidden', !state.sending)
    stopBtn.disabled = !state.started || state.stopping
    stopBtn.textContent = state.stopping ? '正在停止' : '停止本轮'
  }

  /** 切换对话/可用工具/外部服务/操作手册标签页，并按当前状态渲染对应面板内容。 */
  function renderTabs(): void {
    if (disposed) return
    qsa<HTMLButtonElement>(root, '[data-tab-btn]').forEach((button) => {
      button.classList.toggle('on', button.dataset.tabBtn === state.tab)
    })
    qsa<HTMLElement>(root, '[data-panel]').forEach((panel) => {
      panel.classList.toggle('hidden', panel.dataset.panel !== state.tab)
    })
    if (state.tab === 'tools') {
      const tools = state.status?.tools || []
      qs<HTMLElement>(root, '[data-panel="tools"]').innerHTML = `<h3>可用工具</h3>
        <p class="muted small">助手可按所选权限调用下列工具；每次调用都会显示工具记录。</p>
        <div class="aiv-tools-grid">${tools.map((name) => `<div class="aiv-tool-card mono">${esc(name)}</div>`).join('')}</div>
        ${tools.length ? '' : '<p class="empty">暂无可用工具</p>'}`
    } else if (state.tab === 'external') {
      const items = state.status?.mcp || []
      qs<HTMLElement>(root, '[data-panel="external"]').innerHTML = `<h3>外部服务</h3>
        <p class="muted small">保存后，下一次对话生效。</p>
        ${items.length ? items.map((item) => `<div class="aiv-list-line row wrap">
          <span class="badge ${item.ok ? 'ok' : 'danger'}">${item.ok ? '运行中' : '启动失败'}</span>
          <b>${esc(item.name)}</b><span class="muted small">前缀 ${esc(item.prefix)}</span>
          ${item.error ? `<span class="muted small">${esc(item.error)}</span>` : ''}
        </div>`).join('') : '<p class="empty">未连接外部服务</p>'}`
    } else if (state.tab === 'manual') {
      const skills = state.status?.skills || []
      const errors = state.status?.skillErrors || []
      qs<HTMLElement>(root, '[data-panel="manual"]').innerHTML = `<h3>操作手册</h3>
        <p class="muted small">操作手册用于补充助手的业务处理方式，不改变工具权限。</p>
        ${skills.map((name) => `<div class="aiv-list-line row"><span class="badge ok">已加载</span><b class="mono">${esc(name)}</b></div>`).join('')}
        ${errors.map((item) => `<div class="aiv-list-line row"><span class="badge danger">失败</span><span class="muted small">${esc(item)}</span></div>`).join('')}
        ${skills.length || errors.length ? '' : '<p class="empty">暂无操作手册</p>'}`
    }
  }

  // ---- 状态加载与会话管理 ----
  /** 释放所有待发图片预览的 object URL 并清空集合。 */
  function releasePreviews(): void {
    previews.forEach((url) => URL.revokeObjectURL(url))
    previews.clear()
  }

  /** 将归档中的助手纯文本回复预渲染为 html 并清空 text，避免重复转换。 */
  function normalizeHistory(history: ChatMessage[]): ChatMessage[] {
    return history.map((message) => message.role === 'assistant' && message.text
      ? { ...message, html: renderMarkdown(message.text), text: undefined }
      : message)
  }

  /** 拉取 /ai/status；选中模型失效时回退首个模型并收回工具授权，随后刷新状态与输入区。 */
  async function loadStatus(): Promise<void> {
    state.statusError = ''
    try {
      state.status = await api<AiStatus>('/ai/status')
      if (!state.status.models.some((model) => model.id === state.selectedModel)) {
        state.selectedModel = state.status.models[0]?.id || ''
        resetToolOptions()
      }
    } catch (error) {
      state.statusError = error instanceof Error ? error.message : '状态读取失败'
    }
    renderStatus()
    renderComposer()
    renderTabs()
  }

  /** 拉取 /ai/conversations 并刷新历史会话列表。 */
  async function loadConversations(): Promise<void> {
    state.conversations = await api<AiConversation[]>('/ai/conversations')
    renderConversations()
  }

  /** 切换当前会话：释放旧预览、设置会话 id 与消息历史并刷新列表和消息区。 */
  async function showConversation(id: string, history: ChatMessage[]): Promise<void> {
    releasePreviews()
    state.conversationId = id
    state.editingTitle = false
    state.messages = normalizeHistory(history)
    renderConversations()
    renderMessages()
  }

  /** 串行化会话管理操作（新建/切换/重命名/删除），期间锁定发送与切换，异常统一 toastError。 */
  async function manage(action: () => Promise<void>): Promise<void> {
    if (state.sending || state.managing) return
    state.managing = true
    renderConversations()
    updateActionButtons()
    try {
      await action()
    } catch (error) {
      toastError(error)
    } finally {
      state.managing = false
      renderConversations()
      updateActionButtons()
    }
  }

  // ---- 附件与停止控制 ----
  /** 校验每轮最多 4 个、单个非空且不超过 10MB，为图片生成预览并加入待发列表。 */
  function addAttachments(picker: HTMLInputElement): void {
    for (const file of picker.files || []) {
      if (state.attachments.length >= 4) {
        toast('每轮最多发送 4 个附件')
        break
      }
      if (!file.size || file.size > 10 * 1024 * 1024) {
        toast('请选择 10MB 以内的非空文件')
        continue
      }
      const preview = /^image\/(png|jpeg|webp|gif)$/.test(file.type) ? URL.createObjectURL(file) : ''
      if (preview) previews.add(preview)
      state.attachments.push({ file, name: file.name, preview })
    }
    picker.value = ''
    renderComposer()
  }

  /** 移除待发附件并释放其图片预览 URL。 */
  function removeAttachment(index: number): void {
    const [item] = state.attachments.splice(index, 1)
    if (item?.preview) {
      URL.revokeObjectURL(item.preview)
      previews.delete(item.preview)
    }
    renderComposer()
  }

  /** 按消息与附件下标定位下载路径，拉取 Blob 后触发下载；无路径时提示暂不可下载。 */
  async function downloadAttachment(messageIndex: number, attachmentIndex: number): Promise<void> {
    const item = state.messages[messageIndex]?.attachments?.[attachmentIndex]
    if (!item) return
    try {
      const path = item.downloadPath || (item.id ? '/files/' + encodeURIComponent(item.id) + '/download' : '')
      if (!path) {
        toast('附件暂不可下载')
        return
      }
      const blob = await api(path, { responseType: 'blob' })
      downloadBlob(blob, item.name || '下载文件')
    } catch (error) {
      toastError(error)
    }
  }

  /** 以当前 runId 调用 /ai/cancel 请求停止本轮；后端未确认或失败时恢复停止按钮。 */
  async function stop(): Promise<void> {
    if (!state.started || state.stopping) return
    state.stopping = true
    updateActionButtons()
    try {
      const result = await api<{ ok?: boolean }>('/ai/cancel', { method: 'POST', body: { runId: state.runId } })
      if (!result.ok) state.stopping = false
    } catch (error) {
      state.stopping = false
      toastError(error)
    }
    updateActionButtons()
  }

  // ---- 发送消息与流式事件处理 ----
  /**
   * 发送本轮消息：先上传待发附件、必要时创建会话，再以 NDJSON 流消费回复。
   * 文件写入授权仅本轮有效并受模型上限约束；异常转为业务错误消息展示。
   */
  async function send(): Promise<void> {
    if (state.status?.ready !== true || (!state.input.trim() && !state.attachments.length)
      || state.sending || state.managing) return
    state.sending = true
    state.started = false
    state.stopping = false
    state.runId = newId()
    updateActionButtons()
    // ---- 前置检查与文件上传 ----
    try {
      for (const item of state.attachments) {
        if (!item.id && item.file) {
          const uploaded = await upload('/files?chatPrivate=true', item.file)
          item.id = uploaded.id
        }
      }
      // ---- 创建会话并追加用户消息 ----
      if (!state.conversationId) {
        const created = await api<AiConversation>('/ai/conversations', { method: 'POST' })
        state.conversations.unshift(created)
        state.conversationId = created.id
        renderConversations()
      }
      const text = state.input.trim()
      const sent = state.attachments.slice()
      state.messages.push({ role: 'user', text, attachments: sent })
      const thinkingRequested = state.deepThinking
      let pendingThinkingIndex = thinkingRequested ? state.messages.length : -1
      if (thinkingRequested) state.messages.push({ role: 'assistant', thinkingRequested: true })
      state.input = ''
      inputBox.value = ''
      state.attachments = []
      renderMessages()
      renderComposer()

      // ---- 组装流式请求 ----
      const fileWrites = state.allowFileWrites && canWriteFiles()
      state.allowFileWrites = false
      const request: StreamChatRequest = {
        message: text,
        conversationId: state.conversationId,
        model: state.selectedModel,
        runId: state.runId,
        attachments: sent.map((item) => item.id).filter((id): id is string => Boolean(id)),
        allowTools: state.allowTools && toolsAllowed(),
        toolAccess: state.toolAccess,
        deepThinking: thinkingRequested,
        allowFileWrites: fileWrites
      }
      // ---- 消费流式事件 ----
      await streamChat(request, (event: ChatEvent) => {
        if (disposed) return
        // started 启用「停止本轮」；cancelled 追加停止提示。
        if (event.type === 'started') {
          state.started = true
          updateActionButtons()
        } else if (event.type === 'cancelled') {
          state.messages.push({ role: 'assistant', text: '本轮已停止。' })
        // thinking 替换深度思考占位消息或追加思考过程。
        } else if (event.type === 'thinking') {
          const entry: ChatMessage = { role: 'assistant', thinking: event.text || '' }
          if (pendingThinkingIndex >= 0) {
            state.messages[pendingThinkingIndex] = entry
            pendingThinkingIndex = -1
          } else {
            state.messages.push(entry)
          }
        // assistant 渲染 Markdown 回复。
        } else if (event.type === 'assistant') {
          state.messages.push({ role: 'assistant', html: renderMarkdown(event.text || '') })
        // tool 记录工具审计；权限被拒显示错误，成功时抽取可下载附件。
        } else if (event.type === 'tool') {
          const audit = event.audit
          if (audit.result?.code === 'tool_permission_denied') {
            state.messages.push({
              role: 'error',
              text: audit.result.error || '当前权限不允许执行此操作',
              audit: [audit]
            })
          } else {
            const result = audit.result?.result
            const files: ChatAttachment[] = []
            if (audit.result?.ok && result && result.id) {
              const base: ChatAttachment = {
                id: result.id,
                name: result.name,
                model: result.model,
                recordId: result.recordId,
                preview: typeof result.preview === 'string' ? result.preview : undefined
              }
              if (audit.name === 'ims_upload_text_file') files.push(base)
              if (audit.name === 'ims_attach_record_file') {
                files.push({
                  ...base,
                  downloadPath: `/models/${encodeURIComponent(result.model || '')}/${encodeURIComponent(result.recordId || '')}/attachments/${encodeURIComponent(result.id)}/download`
                })
              }
            }
            state.messages.push({ role: 'assistant', audit: [audit], attachments: files })
          }
        }
        renderMessages()
      })
    // ---- 异常兜底与收尾 ----
    } catch (error) {
      if (!disposed) {
        state.messages.push({ role: 'error', ...describeChatError(error) })
        renderMessages()
      }
    } finally {
      if (!disposed) {
        state.started = false
        state.stopping = false
        void loadConversations().catch(toastError).finally(() => {
          state.sending = false
          renderComposer()
        })
      }
    }
  }

  // ---- 历史归档与上下文重置 ----
  /** 打开历史归档弹层展示上下文消息与工具记录；可在弹层内触发清空上下文。 */
  async function openArchive(): Promise<void> {
    try {
      const archive = await api<HistoryArchive>('/ai/history')
      const messages = archive.messages || []
      const audits = archive.audit || []
      const lines = messages.length
        ? messages.map((item) => `<div class="aiv-list-line"><b>${esc(item.role === 'user' ? '我' : item.role === 'error' ? '提示' : '助手')}</b>
            <div class="small">${esc(item.text || item.thinking || (item.attachments?.length ? '附件' : ''))}</div></div>`).join('')
        : '<p class="muted small">当前上下文为空</p>'
      const body = `<p class="muted small">共 ${messages.length} 条上下文消息，${audits.length} 条工具记录。</p>
        <div class="aiv-archive">${lines}</div>`
      const footer = `<button class="btn" type="button" data-archive-reset>清空上下文</button>
        <button class="btn primary" type="button" data-archive-close>关闭</button>`
      closeModal?.()
      closeModal = openModal('历史归档', body, footer, (modal, close) => {
        const dismiss = (): void => {
          closeModal = null
          close()
        }
        qs<HTMLButtonElement>(modal, '[data-archive-close]').addEventListener('click', dismiss)
        qs<HTMLButtonElement>(modal, '[data-archive-reset]').addEventListener('click', () => {
          dismiss()
          void resetContext()
        })
      })
    } catch (error) {
      toastError(error)
    }
  }

  /** 二次确认后 POST /ai/reset 清空当前上下文与工具记录；历史对话归档保留。 */
  async function resetContext(): Promise<void> {
    if (state.sending) return
    const ok = await confirmDialog('清空当前对话上下文与工具记录？历史对话归档会保留。', '重置上下文')
    if (!ok) return
    try {
      await api('/ai/reset', { method: 'POST' })
      state.messages = []
      renderMessages()
      toastSuccess('上下文已重置')
    } catch (error) {
      toastError(error)
    }
  }

  // ---- 事件委托与初始化 ----
  // 点击委托：标签切换及所有 data-action 路由与对话操作。
  cleanups.push(on(root, 'click', (event) => {
    const target = event.target
    if (!(target instanceof Element)) return
    const tabBtn = target.closest<HTMLElement>('[data-tab-btn]')
    if (tabBtn?.dataset.tabBtn) {
      state.tab = tabBtn.dataset.tabBtn as ChatState['tab']
      renderTabs()
      return
    }
    const actionEl = target.closest<HTMLElement>('[data-action]')
    if (!actionEl) return
    const action = actionEl.dataset.action || ''
    if (action === 'refresh-status') {
      void loadStatus()
    } else if (action === 'go-models') {
      window.location.hash = '#/ai-models'
    } else if (action === 'new-conv') {
      void manage(async () => {
        const created = await api<AiConversation>('/ai/conversations', { method: 'POST' })
        state.conversations.unshift(created)
        await showConversation(created.id, [])
      })
    } else if (action === 'select-conv') {
      const id = actionEl.dataset.id || ''
      void manage(async () => {
        await showConversation(id, await api<ChatMessage[]>('/ai/conversations/' + encodeURIComponent(id)))
      })
    } else if (action === 'edit-conv') {
      const item = state.conversations.find((entry) => entry.id === actionEl.dataset.id)
      if (!item) return
      state.conversationTitle = item.title
      state.editingTitle = true
      renderConversations()
    } else if (action === 'cancel-rename') {
      state.editingTitle = false
      renderConversations()
    } else if (action === 'delete-conv') {
      const item = state.conversations.find((entry) => entry.id === actionEl.dataset.id)
      if (!item) return
      void confirmDialog('删除对话「' + item.title + '」？', '删除对话').then((ok) => {
        if (!ok) return
        void manage(async () => {
          await api('/ai/conversations/' + encodeURIComponent(item.id), { method: 'DELETE' })
          state.conversations = state.conversations.filter((entry) => entry.id !== item.id)
          if (state.conversationId === item.id) await showConversation('', [])
        })
      })
    } else if (action === 'archive') {
      void openArchive()
    } else if (action === 'reset') {
      void resetContext()
    } else if (action === 'reload') {
      if (state.sending) return
      void api('/ai/reload', { method: 'POST' }).then(async () => {
        toastSuccess('会话已重建')
        await loadStatus()
      }).catch(toastError)
    } else if (action === 'pick-file') {
      filePicker.click()
    } else if (action === 'pick-image') {
      imagePicker.click()
    } else if (action === 'remove-attach') {
      removeAttachment(Number(actionEl.dataset.index || 0))
    } else if (action === 'download') {
      void downloadAttachment(Number(actionEl.dataset.msg || -1), Number(actionEl.dataset.index || 0))
    } else if (action === 'send') {
      void send()
    } else if (action === 'stop') {
      void stop()
    }
  }))

  // 变更委托：文件/图片选择、模型切换（收回工具授权）、工具与深度思考选项。
  cleanups.push(on(root, 'change', (event) => {
    const target = event.target
    if (!(target instanceof HTMLInputElement || target instanceof HTMLSelectElement)) return
    if (target === filePicker) {
      addAttachments(filePicker)
    } else if (target === imagePicker) {
      addAttachments(imagePicker)
    } else if (target === modelSelect) {
      state.selectedModel = modelSelect.value
      resetToolOptions()
      renderComposer()
    } else if (target === allowToolsBox) {
      state.allowTools = allowToolsBox.checked
      if (!state.allowTools) state.allowFileWrites = false
      renderComposer()
    } else if (target === accessSelect) {
      state.toolAccess = accessSelect.value
      if (state.toolAccess === 'READ_ONLY') state.allowFileWrites = false
      renderComposer()
    } else if (target === fileWritesBox) {
      state.allowFileWrites = fileWritesBox.checked
      renderComposer()
    } else if (target === deepBox) {
      state.deepThinking = deepBox.checked
    }
  }))

  // 输入委托：同步消息草稿并更新发送按钮可用性。
  cleanups.push(on(root, 'input', (event) => {
    if (event.target === inputBox) {
      state.input = inputBox.value
      updateActionButtons()
    }
  }))

  // Enter 发送、Ctrl+Enter 换行；输入法合成期间不拦截按键。
  cleanups.push(on(root, 'keydown', (event) => {
    if (event.target !== inputBox || event.isComposing || event.keyCode === 229) return
    if (event.key !== 'Enter') return
    event.preventDefault()
    if (event.ctrlKey) {
      inputBox.setRangeText('\n', inputBox.selectionStart, inputBox.selectionEnd, 'end')
      state.input = inputBox.value
      updateActionButtons()
    } else {
      void send()
    }
  }))

  // 历史会话重命名表单提交。
  cleanups.push(on(root, 'submit', (event) => {
    const form = event.target
    if (!(form instanceof HTMLFormElement) || !form.matches('[data-rename-form]')) return
    event.preventDefault()
    const id = form.dataset.renameForm || ''
    const title = String(new FormData(form).get('title') || '').trim()
    if (!title) return
    void manage(async () => {
      const updated = await api<AiConversation>('/ai/conversations/' + encodeURIComponent(id), {
        method: 'PUT', body: { title }
      })
      state.conversations = state.conversations.map((item) => item.id === id ? updated : item)
      state.editingTitle = false
    })
  }))

  // 初始化状态并载入最近一条会话。
  void loadStatus()
  void manage(async () => {
    await loadConversations()
    const latest = state.conversations[0]
    if (latest) await showConversation(latest.id, await api<ChatMessage[]>('/ai/conversations/' + encodeURIComponent(latest.id)))
  })

  // 离开页面时取消进行中的轮次、关闭弹层并释放预览与事件监听。
  return () => {
    disposed = true
    if (state.sending && state.runId) {
      void api('/ai/cancel', { method: 'POST', body: { runId: state.runId } }).catch(() => {})
    }
    closeModal?.()
    releasePreviews()
    cleanups.forEach((dispose) => dispose())
  }
}
