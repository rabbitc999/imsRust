/** 通用业务模型、认证状态与 schema 驱动的数据结构。 */

// ---- 认证与站点状态 ----
/** 数据范围档位。 */
export type DataScope = 'ALL' | 'DEPT' | 'SELF'

/** 当前登录用户的快照。 */
export interface AuthUser {
  id: string
  username: string
  name: string
  avatar?: string | null
  level: number
  dataScope: DataScope
  isAdmin: boolean
  permissions: string[]
  [key: string]: unknown
}

/** 登录响应。 */
export interface LoginResult {
  token: string
  user: AuthUser
}

/** 登录状态。 */
export interface AuthState {
  token: string | null
  user: AuthUser | null
  ready: boolean
}

/** 站点品牌配置。 */
export interface BrandData {
  siteName?: string
  logoUrl?: string
  loginImageUrl?: string
}

/** 站点品牌状态（含加载标记）。 */
export interface BrandState extends BrandData {
  loaded: boolean
}

/** 轻量功能开关：ai 表示模块启用与否，aiAvailable 表示后端依赖是否就绪。 */
export interface FeaturesState {
  ai: boolean
  aiAvailable: boolean
}

/** 功能开关接口响应。 */
export interface AiModuleState {
  enabled: boolean
  available: boolean
}

/** 左侧导航项。 */
export interface NavItem {
  key: string
  name: string
  group: string
}

// ---- schema 与数据列表 ----
/** 服务端运行时字段描述：type 决定控件与比较方式，form/table 控制其在表单或表格中出现。 */
export interface SchemaField {
  name: string
  text: string
  type: string
  form: boolean
  table: boolean
  sortable: boolean
  required: boolean
  requiredOnCreate?: boolean
  maxLength: number
  pattern: string
  options?: Record<string, string>
  [key: string]: unknown
}

/** 服务端按用户下发的模型级增改删权限；前端仅据此显隐按钮，最终校验仍在后端。 */
export interface SchemaPermissions {
  create?: boolean
  edit?: boolean
  delete?: boolean
}

/** 模型 schema：表格列、表单字段与权限全部由此驱动。 */
export interface ModelSchema {
  name: string
  table: string
  supportsAttachments?: boolean
  permissions?: SchemaPermissions
  fields: SchemaField[]
}

/** schema 驱动的通用行数据；主键与外键均为 UUID 字符串，_display 为展示名，其余字段由运行时 schema 决定。 */
export interface RowData {
  id?: string
  _display?: string
  [key: string]: unknown
}

/** 分页响应：page 从 1 开始，total/pages 用于翻页，size 可缺省。 */
export interface PageResult<T> {
  rows: T[]
  total: number
  pages: number
  page: number
  size?: number
}

/** 用户视图配置响应。 */
export interface ViewResponse {
  config?: {
    hidden?: string[]
    size?: number
  }
}

/** 业务附件。 */
export interface AttachmentFile {
  id: string
  name: string
  [key: string]: unknown
}

/** 附件弹窗状态。 */
export interface AttachmentPanel {
  path: string
  files: AttachmentFile[]
  loading: boolean
}

/** 查询条件行。 */
export interface FilterRow {
  field: string
  op: string
  value: string
}

/** 工作台统计：cards 为各模型可访问记录数，工单与最近操作字段按权限可能缺省。 */
export interface StatsData {
  cards: Array<{ key: string; name: string; count: number }>
  tickets?: Record<string, number>
  ticketDepartments?: Record<string, string>
  ticketTotal?: number
  overdueTickets?: number
  recent: Array<{
    id: string
    action: string
    model: string
    detail: string
    actor: string
    time: string
  }>
  [key: string]: unknown
}

// ---- 权限与角色 ----
/** 角色。 */
export interface Role {
  id: string
  code: string
  name: string
  level: number
  dataScope: DataScope
  builtin: boolean
  remark?: string
}

/** 权限点。 */
export interface Permission {
  id: string
  code: string
  name: string
  group?: string
}

/** 角色权限响应。 */
export interface RolePermissionsResult {
  permissionIds: string[]
}

// ---- 系统设置与操作结果 ----
/** 站点图像设置；logoUrl 与 loginImageUrl 为空表示未配置。 */
export interface SettingsData {
  siteName: string
  logoUrl: string
  loginImageUrl: string
}

/** 品牌缓存刷新响应。 */
export interface BrandCacheRefreshResult {
  status: 'active' | 'disabled' | 'unavailable'
  brand: BrandData
}

/** 日志留存设置。 */
export interface LogSettings {
  retentionDays: number | null
  logFile: string
}

/** 清空数据密码验证结果。 */
export interface DataResetVerifyResult {
  token: string
  expiresInSeconds: number
}

/** 清空数据执行结果。 */
export interface DataResetExecuteResult {
  deleted: number
}

/** 批量删除结果。 */
export interface BatchDeleteResult {
  deleted: number
}

/** 导入结果。 */
export interface ImportResult {
  imported: number
}
