/** 智能助手、模型配置与流式对话的数据结构。 */

// ---- 模型配置 ----
/** 供应商预设：只提供接口协议和地址，模型 ID 与密钥由管理员填写。 */
export interface ProviderPreset {
  name: string
  protocol: string
  url: string
  docs: string
}

/** 工具权限档位标识与展示名，档位取值由服务端约定（如 READ_ONLY/ADD/ADD_EDIT/FULL）。 */
export interface ToolLevel {
  id: string
  label: string
}

/** 部门或用户候选对象：id 为服务端标识，label 为界面展示名。 */
export interface AccessOption {
  id: string
  label: string
}

/** 密钥使用范围：ALL 不限，ALLOW/DENY 按部门或用户名单过滤；两类名单命中任一即生效，最低角色等级仍需满足。 */
export interface KeyAccess {
  mode: 'ALL' | 'ALLOW' | 'DENY'
  departmentIds: string[]
  userIds: string[]
}

/** 模型配置的编辑草稿（密钥字段始终从空白开始）。 */
export interface AiModelDraft {
  id?: string
  name: string
  modelId: string
  provider: string
  baseUrl: string
  apiKey: string
  keyName: string
  hasKey?: boolean
  enabled: boolean
  vision: boolean
  allowTools: boolean
  minLevel: number
  maxToolAccess: string
  keyAccess: KeyAccess
}

/** 模型配置列表项，与草稿同构；apiKey 始终为空，hasKey 表示服务端是否已保存密钥。 */
export type AiModelConfig = AiModelDraft

/** 模型配置接口响应。 */
export interface AiConfigResponse {
  enabled: boolean
  models: AiModelConfig[]
}

/** 智能助手模块开关切换后的生效状态。 */
export interface AiModuleToggleResult {
  enabled: boolean
}

/** 部门与用户选项。 */
export interface AiAccessOptions {
  departments: AccessOption[]
  users: AccessOption[]
}

// ---- 对话状态与历史 ----
/** 对话状态栏中的可用模型。 */
export interface AiModelOption {
  id: string
  name: string
  provider: string
  vision?: boolean
  allowTools?: boolean
  maxToolAccess?: string
}

/** 外部服务连接运行状态。 */
export interface McpStatusItem {
  name: string
  prefix: string
  ok: boolean
  error?: string
}

/** 智能助手状态。 */
export interface AiStatus {
  ready: boolean
  reason?: string
  models: AiModelOption[]
  tools: string[]
  mcp: McpStatusItem[]
  skills: string[]
  skillErrors: string[]
}

/** 历史对话摘要。 */
export interface AiConversation {
  id: string
  title: string
}

/** 对话附件（本地待上传或服务端已保存的文件）。 */
export interface ChatAttachment {
  id?: string
  file?: File
  name?: string
  preview?: string
  downloadPath?: string
  model?: string
  recordId?: string
  [key: string]: unknown
}

/** 工具执行结果载荷。 */
export interface AuditToolResult {
  ok?: boolean
  code?: string
  error?: string
  result?: {
    id?: string
    name?: string
    model?: string
    recordId?: string
    [key: string]: unknown
  }
}

/** 工具执行审计记录。 */
export interface AuditRecord {
  name: string
  result?: AuditToolResult
  [key: string]: unknown
}

/** 对话消息。 */
export interface ChatMessage {
  role: 'user' | 'assistant' | 'error'
  text?: string
  html?: string
  thinking?: string
  thinkingRequested?: boolean
  detail?: string
  attachments?: ChatAttachment[]
  audit?: AuditRecord[]
}

/** 流式对话事件联合类型；一轮以 done 或 error 结束，error 携带 source/detail 区分模型与应用故障。 */
export type ChatEvent =
  | { type: 'started'; [key: string]: unknown }
  | { type: 'cancelled'; [key: string]: unknown }
  | { type: 'thinking'; text?: string; [key: string]: unknown }
  | { type: 'assistant'; text?: string; [key: string]: unknown }
  | { type: 'tool'; audit: AuditRecord; [key: string]: unknown }
  | { type: 'done'; [key: string]: unknown }
  | { type: 'error'; message?: string; status?: number; source?: string; detail?: string; [key: string]: unknown }

// ---- 请求与错误 ----
/** 发起流式对话的请求体；runId 用于取消本轮，attachments 为已上传附件的 id 列表。 */
export interface StreamChatRequest {
  message: string
  conversationId: string
  model: string
  runId: string
  attachments: string[]
  allowTools: boolean
  toolAccess: string
  deepThinking: boolean
  allowFileWrites: boolean
}

/** 面向用户的错误文案与可展开的原始诊断信息。 */
export interface ChatErrorDescription {
  text: string
  detail: string
}
