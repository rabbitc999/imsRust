/** HTTP 与通用响应结构类型：所有后端接口经由 api() 统一收发。 */

/** 查询参数支持的标量值；空值由 api() 自动忽略。 */
export type QueryParamValue = string | number | boolean | null | undefined

/** 查询参数字典。 */
export type QueryParams = Record<string, QueryParamValue>

/** 请求方法。 */
export type ApiMethod = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'

/** api() 选项：默认 GET；body 存在时按 JSON 发送；responseType='blob' 仅用于下载。 */
export interface ApiOptions {
  method?: ApiMethod
  /** JSON 请求体，由调用方按接口契约构造。 */
  body?: unknown
  params?: QueryParams
  /** 仅下载场景使用，返回二进制 Blob。 */
  responseType?: 'blob'
}

/** 错误对象里允许携带的扩展诊断字段。 */
export interface ApiErrorFields {
  status?: number
  source?: 'model' | 'app' | string
  detail?: string
}

/** 任意抛出值的宽松结构；message 与诊断字段均可选，供 toastError 等安全读取。 */
export interface ErrorLike extends ApiErrorFields {
  message?: string
}

/** 接口错误响应体。 */
export interface ApiErrorPayload {
  message?: string
}

/** 文件上传成功后的响应（含 id/name/url 等字段）。 */
export interface UploadResult {
  id: string
  name?: string
  url: string
  [key: string]: unknown
}

/** 全局提示类型。 */
export type ToastType = 'info' | 'success' | 'error'

/** 全局提示项。 */
export interface ToastItem {
  id: number
  message: string
  type: ToastType
}
