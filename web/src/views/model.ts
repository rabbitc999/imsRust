/**
 * 通用数据列表页（/#/m/:key）：表格、表单、筛选与操作权限全部由服务端 schema 驱动。
 * 列显隐与每页条数按用户保存到 /views/:key；支持条件筛选、排序分页、导入导出 CSV/Excel、附件与批量删除。
 * 页面销毁时通过 disposed 与 loadVersion 丢弃迟到的异步响应。
 */
import { api, upload } from '../api/http'
import { toast, toastError } from '../api/toast'
import { openDataForm } from '../components/data-form'
import { confirmDialog, downloadBlob, errorText, esc, openModal, qs, qsa } from '../ui/dom'
import type { QueryParams } from '../types/api'
import type {
  AttachmentFile, BatchDeleteResult, FilterRow, ImportResult,
  ModelSchema, PageResult, RowData, SchemaField, ViewResponse
} from '../types/models'

// 筛选操作符中文标签，键与后端筛选约定一致。
const operators: Record<string, string> = {
  EQ: '等于', NE: '不等于', LIKE: '包含', GT: '大于', LT: '小于',
  GTE: '不小于', LTE: '不大于', IS_NULL: '为空', IS_NOT_NULL: '不为空'
}

/** 列表页全部可变状态；loadVersion 用于忽略过期请求，selected 保存当前页勾选的主键。 */
interface State {
  schema: ModelSchema | null
  hidden: string[]
  viewSize: number
  rows: RowData[]
  total: number
  pages: number
  page: number
  size: number
  sort: string
  order: 'asc' | 'desc'
  kw: string
  filters: FilterRow[]
  selected: string[]
  error: string
  loading: boolean
  transferFormat: 'csv' | 'xlsx'
  transferring: boolean
  ticketFilters: QueryParams
}

/** 仅 STRING 列支持 LIKE 等模糊匹配，其余类型一律走精确比较，避免后端类型解析失败。 */
function isFuzzy(field: SchemaField | undefined): boolean {
  return field?.type === 'STRING'
}

/** 枚举、关联 ID 与布尔字段使用下拉筛选，并限制为等值或空值比较。 */
function needsSelect(field: SchemaField | undefined): boolean {
  return field?.type === 'ASSOCIATION_ID' || field?.type === 'ENUM' || field?.type === 'BOOLEAN'
}

/** 返回筛选下拉的选项映射；布尔字段固定「是/否」，其余取 schema.options。 */
function selectOptions(field: SchemaField | undefined): Record<string, string> {
  if (field?.type === 'BOOLEAN') return { true: '是', false: '否' }
  return field?.options || {}
}

/** 为新筛选行选择默认操作符：可模糊匹配的字符串列用 LIKE，其余用 EQ。 */
function defaultOperator(field: SchemaField | undefined): string {
  return isFuzzy(field) && !needsSelect(field) ? 'LIKE' : 'EQ'
}

/** 按字段类型纠正地址栏中的非法操作符，避免非字符串列走 LIKE 或下拉列走范围比较。 */
function normalizeFilter(filter: FilterRow, fields: SchemaField[]): FilterRow {
  const meta = fields.find((field) => field.name === filter.field)
  if (!meta) return filter
  if (!isFuzzy(meta) && ['LIKE', 'STARTS_WITH', 'ENDS_WITH'].includes(filter.op)) {
    filter.op = 'EQ'
  }
  if (needsSelect(meta) && !['EQ', 'NE', 'IS_NULL', 'IS_NOT_NULL'].includes(filter.op)) {
    filter.op = 'EQ'
  }
  return filter
}

/** 解析正整数查询参数，非法值回退默认值以防页码或每页条数越界。 */
function positiveInt(value: unknown, fallback: number): number {
  const parsed = Number(value)
  return Number.isInteger(parsed) && parsed > 0 ? parsed : fallback
}

/** 从地址栏 filters 参数解析筛选条件，最多 20 条并丢弃结构非法项；解析失败返回空数组。 */
function parseUrlFilters(raw: string | null): FilterRow[] {
  if (!raw) return []
  try {
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    return parsed.slice(0, 20).filter((item): item is Record<string, unknown> =>
      Boolean(item && typeof item === 'object' && typeof item.field === 'string' && typeof item.op === 'string')
    ).map((item) => ({
      field: String(item.field),
      op: String(item.op).toUpperCase(),
      value: item.value === undefined || item.value === null ? '' : String(item.value)
    }))
  } catch {
    return []
  }
}

/** 单元格可读文本：关联模型取 label、枚举取 xxxText 中文标签、布尔转「是/否」，空值统一「—」。 */
function cellText(row: RowData, field: SchemaField): string {
  const value = row[field.name]
  if (field.type === 'ASSOCIATION_MODEL') {
    if (value && typeof value === 'object' && 'label' in value) {
      const label = (value as { label?: unknown }).label
      return typeof label === 'string' && label ? label : '—'
    }
    return '—'
  }
  if (field.type === 'ENUM') {
    const text = row[`${field.name}Text`]
    if (typeof text === 'string' && text) return text
    return typeof value === 'string' && value ? value : '—'
  }
  if (field.type === 'BOOLEAN') return value ? '是' : '否'
  if (value === null || value === undefined || value === '') return '—'
  if (typeof value === 'object') return JSON.stringify(value)
  return String(value)
}

// ---- 状态初始化与 schema 派生读取 ----
/**
 * 渲染 /#/m/:key 数据页：先取 /models/:key/schema 与用户视图配置，再按地址栏条件加载数据。
 * 工具栏涵盖搜索、条件筛选、排序、分页、导入导出与列设置；表格行支持附件、编辑与删除。
 * 所有写操作按钮由 schema.permissions 控制显隐，最终权限仍由服务端校验。
 */
export default function render(root: HTMLElement, params: Record<string, string>, query: URLSearchParams): () => void {
  const key = params.key || ''
  const state: State = {
    schema: null, hidden: [], viewSize: 20, rows: [], total: 0, pages: 0,
    page: positiveInt(query.get('page'), 1), size: positiveInt(query.get('size'), 20),
    sort: query.get('sort') || '', order: query.get('order') === 'asc' ? 'asc' : 'desc',
    kw: query.get('kw') || '', filters: [], selected: [], error: '',
    loading: false, transferFormat: 'csv', transferring: false,
    ticketFilters: key === 'ticket'
      ? { from: query.get('from') || '', to: query.get('to') || '', department: query.get('department') || '' }
      : {}
  }
  let loadVersion = 0
  let disposed = false
  root.innerHTML = '<div class="empty">加载中…</div>'

  const fields = (): SchemaField[] => state.schema?.fields || []
  const tableFields = (): SchemaField[] => fields().filter((field) => field.table)
  const visibleFields = (): SchemaField[] => tableFields().filter((field) => !state.hidden.includes(field.name))
  const filterFields = (): SchemaField[] => fields().filter((field) =>
    !['ASSOCIATION_MODEL', 'AGGREGATION', 'MODEL_ID'].includes(field.type))
  const can = (action: 'create' | 'edit' | 'delete'): boolean => state.schema?.permissions?.[action] === true
  const supportsAttachments = (): boolean => state.schema?.supportsAttachments === true

  // ---- 查询串同步与数据加载 ----
  /** 用 replaceState 同步可分享的查询状态到地址栏，不触发 hashchange 与视图重新挂载。 */
  const syncQuery = (): void => {
    const parts: string[] = []
    if (state.kw.trim()) parts.push(`kw=${encodeURIComponent(state.kw.trim())}`)
    const active = state.filters.filter((item) => {
      const unary = item.op === 'IS_NULL' || item.op === 'IS_NOT_NULL'
      return item.field && (unary || item.value !== '')
    })
    if (active.length) parts.push(`filters=${encodeURIComponent(JSON.stringify(active))}`)
    if (state.page > 1) parts.push(`page=${state.page}`)
    if (state.size !== 20) parts.push(`size=${state.size}`)
    if (state.sort) parts.push(`sort=${encodeURIComponent(state.sort)}&order=${state.order}`)
    for (const [name, value] of Object.entries(state.ticketFilters)) {
      if (value) parts.push(`${name}=${encodeURIComponent(String(value))}`)
    }
    window.history.replaceState(null, '', `#/m/${key}${parts.length ? '?' + parts.join('&') : ''}`)
  }

  /** 将分页、排序、关键词、条件与工单报表筛选组装为列表请求参数。 */
  const requestParams = (): QueryParams => {
    const result: QueryParams = { page: state.page, size: state.size, ...state.ticketFilters }
    if (state.kw.trim()) result.kw = state.kw.trim()
    if (state.sort) {
      result.sort = state.sort
      result.order = state.order
    }
    for (const item of state.filters) {
      const unary = item.op === 'IS_NULL' || item.op === 'IS_NOT_NULL'
      if (!item.field || (!unary && item.value === '')) continue
      result[`f_${item.field}`] = item.value
      result[`op_${item.field}`] = item.op
    }
    return result
  }

  /** 拉取当前页数据；loadVersion 丢弃过期响应，页码超出总页数时回退并重拉，错误写入 state.error。 */
  const loadRows = async (): Promise<void> => {
    const version = ++loadVersion
    state.loading = true
    state.error = ''
    state.selected = []
    try {
      const result = await api<PageResult<RowData>>(`/models/${key}`, { params: requestParams() })
      if (disposed || version !== loadVersion) return
      if (result.pages > 0 && result.page > result.pages) {
        state.page = result.pages
        syncQuery()
        await loadRows()
        return
      }
      state.rows = result.rows
      state.total = result.total
      state.pages = result.pages
      state.page = result.page
    } catch (error) {
      if (disposed || version !== loadVersion) return
      state.error = errorText(error)
      state.rows = []
      state.total = 0
      state.pages = 0
    } finally {
      if (!disposed && version === loadVersion) {
        state.loading = false
        draw()
      }
    }
  }

  /** 应用新的筛选或排序条件：重置到第 1 页，同步地址栏并重新加载。 */
  const search = (): void => {
    state.page = 1
    syncQuery()
    void loadRows()
  }

  /** 清空关键词、条件、排序与工单报表筛选，回到第 1 页重新加载。 */
  const resetSearch = (): void => {
    state.kw = ''
    state.filters = []
    state.sort = ''
    state.order = 'desc'
    state.page = 1
    state.ticketFilters = {}
    syncQuery()
    void loadRows()
  }

  // ---- 导入导出与附件弹层 ----
  /** 按当前筛选条件和所选格式导出数据或下载空白导入模板；transferring 防重复传输。 */
  const downloadTable = async (template = false): Promise<void> => {
    if (state.transferring) return
    state.transferring = true
    draw()
    try {
      const blob = await api(`/models/${key}/transfer/export`, {
        params: { ...requestParams(), format: state.transferFormat, template },
        responseType: 'blob'
      })
      downloadBlob(blob, `${key}${template ? '-template' : ''}.${state.transferFormat}`)
    } catch (error) {
      toastError(error)
    } finally {
      state.transferring = false
      draw()
    }
  }

  /** 上传 CSV/Excel 文件导入数据，成功后 toast 条数并刷新列表；失败 toastError。 */
  const importTable = async (file: File): Promise<void> => {
    state.transferring = true
    draw()
    try {
      const result = await upload(`/models/${key}/transfer/import`, file) as unknown as ImportResult
      toast(`已导入 ${result.imported} 条记录`, 'success')
      await loadRows()
    } catch (error) {
      toastError(error)
    } finally {
      state.transferring = false
      draw()
    }
  }

  /** 打开行业务附件弹层：支持下载与解除关联，解除前二次确认，仅编辑权限可见操作按钮。 */
  const openAttachments = (row: RowData): void => {
    const path = `/models/${key}/${row.id}/attachments`
    openModal('业务附件', '<p class="muted small">正在读取附件…</p>',
      '<button class="btn" type="button" data-close>关闭</button>', (modal, close) => {
        qs<HTMLButtonElement>(modal, '[data-close]').addEventListener('click', close)
        void api<AttachmentFile[]>(path).then((files) => {
          const body = qs<HTMLElement>(modal, '.body')
          body.innerHTML = files.length
            ? files.map((file) => `<div class="attach-row">
                <span class="grow">${esc(file.name)}</span>
                <button class="btn ghost sm" type="button" data-dl="${esc(file.id)}">下载</button>
                ${can('edit') ? `<button class="btn ghost sm danger-text" type="button" data-detach="${esc(file.id)}">解除关联</button>` : ''}
              </div>`).join('')
            : '<p class="muted small">此记录暂无附件。</p>'
          qsa<HTMLButtonElement>(body, '[data-dl]').forEach((button) => {
            button.addEventListener('click', async () => {
              const file = files.find((item) => item.id === button.dataset.dl)
              if (!file) return
              try {
                const blob = await api(`${path}/${file.id}/download`, { responseType: 'blob' })
                downloadBlob(blob, file.name)
              } catch (error) {
                toastError(error)
              }
            })
          })
          qsa<HTMLButtonElement>(body, '[data-detach]').forEach((button) => {
            button.addEventListener('click', async () => {
              const file = files.find((item) => item.id === button.dataset.detach)
              if (!file) return
              if (!await confirmDialog(`解除「${file.name}」与此记录的关联？`)) return
              try {
                await api(`${path}/${file.id}`, { method: 'DELETE' })
                button.closest('.attach-row')?.remove()
                toast('已解除关联', 'success')
              } catch (error) {
                toastError(error)
              }
            })
          })
        }).catch((error) => {
          qs<HTMLElement>(modal, '.body').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
        })
      })
  }

  // ---- 列设置与增删改 ----
  /** 打开列设置弹层：勾选可见列与每页条数，保存时 PUT /views/:key 并重绘列表。 */
  const openColumns = (): void => {
    const pendingVisible = tableFields().filter((field) => !state.hidden.includes(field.name)).map((field) => field.name)
    let pendingSize = state.size
    openModal('列设置',
      `<p class="muted small">勾选要显示的列，设置会保存在当前账号下。</p>
       <div data-columns>${tableFields().map((field) => `<label class="check-line">
         <input type="checkbox" data-col="${esc(field.name)}" ${pendingVisible.includes(field.name) ? 'checked' : ''} />
         <span>${esc(field.text)}</span>
       </label>`).join('')}</div>
       <div class="field" style="margin-top:14px"><label>每页条数</label>
         <select class="select" data-page-size>
           ${[10, 20, 50, 100].map((num) => `<option value="${num}" ${num === pendingSize ? 'selected' : ''}>${num}</option>`).join('')}
         </select>
       </div>`,
      '<button class="btn" type="button" data-cancel>取消</button><button class="btn primary" type="button" data-save>保存</button>',
      (modal, close) => {
        qs<HTMLButtonElement>(modal, '[data-cancel]').addEventListener('click', close)
        qs<HTMLSelectElement>(modal, '[data-page-size]').addEventListener('change', (event) => {
          pendingSize = Number((event.target as HTMLSelectElement).value) || 20
        })
        qs<HTMLButtonElement>(modal, '[data-save]').addEventListener('click', async () => {
          const checked = qsa<HTMLInputElement>(modal, '[data-col]:checked').map((input) => input.dataset.col as string)
          state.hidden = tableFields().filter((field) => !checked.includes(field.name)).map((field) => field.name)
          state.size = pendingSize
          state.viewSize = pendingSize
          state.page = 1
          close()
          try {
            await api(`/views/${key}`, { method: 'PUT', body: { hidden: state.hidden, size: state.size } })
            toast('视图已保存', 'success')
          } catch (error) {
            toastError(error)
          }
          syncQuery()
          await loadRows()
        })
      })
  }

  /** 以 create 模式打开 schema 表单，提交成功后刷新列表。 */
  const openCreate = (): void => {
    if (!state.schema) return
    openDataForm({
      schema: state.schema, row: null, mode: 'create',
      onSubmit: async (payload) => {
        await api(`/models/${key}`, { method: 'POST', body: payload })
        toast('已新增', 'success')
        await loadRows()
      }
    })
  }

  /** 以 edit 模式打开 schema 表单编辑指定行，保存成功后刷新列表。 */
  const openEdit = (row: RowData): void => {
    if (!state.schema) return
    openDataForm({
      schema: state.schema, row, mode: 'edit',
      onSubmit: async (payload) => {
        await api(`/models/${key}/${row.id}`, { method: 'PUT', body: payload })
        toast('已保存', 'success')
        await loadRows()
      }
    })
  }

  /** 二次确认后删除单行数据并刷新列表。 */
  const removeRow = async (row: RowData): Promise<void> => {
    if (!await confirmDialog(`确定删除「${row._display || row.id}」？`)) return
    try {
      await api(`/models/${key}/${row.id}`, { method: 'DELETE' })
      toast('已删除', 'success')
      await loadRows()
    } catch (error) {
      toastError(error)
    }
  }

  /** 二次确认后批量删除已勾选行，提示实际删除数量并刷新列表。 */
  const removeSelected = async (): Promise<void> => {
    if (!state.selected.length) return
    if (!await confirmDialog(`确定删除选中的 ${state.selected.length} 条记录？`)) return
    try {
      const result = await api<BatchDeleteResult>(`/models/${key}/batch-delete`, {
        method: 'POST', body: { ids: state.selected }
      })
      toast(`已删除 ${result.deleted} 条`, 'success')
      await loadRows()
    } catch (error) {
      toastError(error)
    }
  }

  // ---- 页面渲染：工具栏、筛选行与表格 ----
  /** 渲染筛选行：按字段类型决定可用操作符与值控件，一元操作符不显示值输入。 */
  const filterRowsHtml = (): string => state.filters.map((filter, index) => {
    const meta = fields().find((field) => field.name === filter.field)
    const unary = filter.op === 'IS_NULL' || filter.op === 'IS_NOT_NULL'
    const ops = needsSelect(meta)
      ? ['EQ', 'NE', 'IS_NULL', 'IS_NOT_NULL']
      : isFuzzy(meta)
        ? ['LIKE', 'EQ', 'NE', 'GT', 'LT', 'GTE', 'LTE', 'IS_NULL', 'IS_NOT_NULL']
        : ['EQ', 'NE', 'GT', 'LT', 'GTE', 'LTE', 'IS_NULL', 'IS_NOT_NULL']
    const valueControl = unary ? '' : needsSelect(meta)
      ? `<select class="select tiny" data-filter-value="${index}">
          <option value="">全部</option>
          ${Object.entries(selectOptions(meta)).map(([val, label]) => `<option value="${esc(val)}" ${filter.value === val ? 'selected' : ''}>${esc(label)}</option>`).join('')}
        </select>`
      : `<input class="input tiny" data-filter-value="${index}" value="${esc(filter.value)}" placeholder="值" />`
    return `<div class="row wrap filter-row">
      <select class="select tiny" data-filter-field="${index}">
        ${filterFields().map((field) => `<option value="${esc(field.name)}" ${field.name === filter.field ? 'selected' : ''}>${esc(field.text)}</option>`).join('')}
      </select>
      <select class="select tiny" data-filter-op="${index}">
        ${ops.map((op) => `<option value="${op}" ${op === filter.op ? 'selected' : ''}>${esc(operators[op] || op)}</option>`).join('')}
      </select>
      ${valueControl}
      <button class="btn ghost sm" type="button" data-filter-remove="${index}">移除</button>
    </div>`
  }).join('')

  /** 渲染工具栏、筛选行、表格与分页并重绑所有事件；每次状态变化后整体重绘。 */
  const draw = (): void => {
    if (disposed) return
    if (!state.schema) return
    const schema = state.schema
    const visible = visibleFields()
    const allChecked = state.rows.length > 0 && state.selected.length === state.rows.length
    const showActions = can('edit') || can('delete') || supportsAttachments()
    const ticketApplied = Boolean(state.ticketFilters.from || state.ticketFilters.to || state.ticketFilters.department)

    root.innerHTML = `<div class="head">
      <div>
        <h2>${esc(schema.name)}</h2>
        <div class="muted small">共 ${esc(state.total)} 条${can('create') || can('edit') ? ' · 可编辑' : ''}</div>
      </div>
      <div class="row wrap">
        <button class="btn" type="button" data-columns>列设置</button>
        <button class="btn" type="button" data-refresh ${state.loading ? 'disabled' : ''}>刷新</button>
        <div class="format-switch" role="group" aria-label="文件格式">
          <span class="format-label">格式</span>
          ${(['csv', 'xlsx'] as const).map((fmt) => `<button class="format-option ${state.transferFormat === fmt ? 'active' : ''}" type="button" data-format="${fmt}" ${state.transferFormat === fmt ? 'aria-pressed="true"' : ''}>${fmt === 'csv' ? 'CSV' : 'Excel'}</button>`).join('')}
        </div>
        <button class="btn" type="button" data-export ${state.transferring ? 'disabled' : ''}>导出</button>
        ${can('create') ? `<button class="btn" type="button" data-template ${state.transferring ? 'disabled' : ''}>下载导入模板</button>
          <button class="btn" type="button" data-import ${state.transferring ? 'disabled' : ''}>导入</button>
          <input type="file" accept=".csv,.xlsx" data-import-file class="visually-hidden" />
          <button class="btn primary" type="button" data-create>新增${esc(schema.name)}</button>` : ''}
      </div>
    </div>
    <div class="card toolbar-card">
      <div class="row wrap">
        <input class="input search" data-kw value="${esc(state.kw)}" placeholder="关键字搜索（回车执行）" />
        <button class="btn" type="button" data-search>查询</button>
        <button class="btn ghost" type="button" data-reset>重置</button>
        <span class="grow"></span>
        <button class="btn sm" type="button" data-add-filter>+ 条件</button>
        ${can('delete') ? `<button class="btn sm danger" type="button" data-delete-selected ${state.selected.length ? '' : 'disabled'}>删除选中（${state.selected.length}）</button>` : ''}
      </div>
      <div data-filter-list>${filterRowsHtml()}</div>
    </div>
    ${ticketApplied ? `<div class="row wrap" style="margin-bottom:12px">
      <span class="muted small">已应用工作台的日期与部门筛选</span>
      <button class="btn ghost sm" type="button" data-clear-report>清除报表筛选</button>
    </div>` : ''}
    ${state.error ? `<div class="error-box">${esc(state.error)}</div>` : `<div class="card table-card">
      <div class="table-wrap">
        <table class="data">
          <thead><tr>
            ${can('delete') ? '<th style="width:38px"><input type="checkbox" data-check-all ' + (allChecked ? 'checked' : '') + ' /></th>' : ''}
            ${visible.map((field) => `<th class="${field.sortable ? 'sortable' : ''}" data-sort="${esc(field.name)}">${esc(field.text)}${state.sort === field.name ? (state.order === 'asc' ? ' ↑' : ' ↓') : ''}</th>`).join('')}
            ${showActions ? '<th style="width:140px">操作</th>' : ''}
          </tr></thead>
          <tbody>${state.rows.map((row, index) => `<tr>
            ${can('delete') ? `<td><input type="checkbox" data-check-row="${index}" ${state.selected.includes(String(row.id || '')) ? 'checked' : ''} /></td>` : ''}
            ${visible.map((field) => {
              const value = row[field.name]
              let content = esc(cellText(row, field))
              if (field.type === 'IMAGE') {
                content = typeof value === 'string' && value
                  ? `<img class="cell-img" src="${esc(value)}" alt="" />`
                  : '<span class="muted">—</span>'
              } else if (field.type === 'ENUM') {
                content = `<span class="badge grey">${content}</span>`
              }
              return `<td class="${field.type === 'STRING' && (field.maxLength ?? 0) > 120 ? 'wrap' : ''}">${content}</td>`
            }).join('')}
            ${showActions ? `<td class="actions">
              ${supportsAttachments() ? `<button class="btn ghost sm" type="button" data-attach="${index}">附件</button>` : ''}
              ${can('edit') ? `<button class="btn ghost sm" type="button" data-edit="${index}">编辑</button>` : ''}
              ${can('delete') ? `<button class="btn ghost sm danger-text" type="button" data-delete="${index}">删除</button>` : ''}
            </td>` : ''}
          </tr>`).join('')}</tbody>
        </table>
      </div>
      ${state.rows.length ? '' : `<div class="empty">${state.loading ? '加载中…' : '暂无数据'}</div>`}
      <div class="pager">
        <span class="muted small">第 ${esc(state.page)} / ${esc(state.pages || 1)} 页</span>
        <span class="grow"></span>
        <button class="btn sm" type="button" data-prev ${state.page <= 1 ? 'disabled' : ''}>上一页</button>
        <button class="btn sm" type="button" data-next ${state.page >= state.pages ? 'disabled' : ''}>下一页</button>
      </div>
    </div>`}`

        // ---- 工具栏事件：搜索、重置、导入导出与筛选行 ----
    const kwInput = qs<HTMLInputElement>(root, '[data-kw]')
    // 回车触发关键字搜索。
    kwInput.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        state.kw = kwInput.value
        search()
      }
    })
    // 查询按钮与回车共用 search()。
    qs<HTMLButtonElement>(root, '[data-search]').addEventListener('click', () => {
      state.kw = kwInput.value
      search()
    })
    // 重置清空关键词、条件、排序与分页。
    qs<HTMLButtonElement>(root, '[data-reset]').addEventListener('click', resetSearch)
    // 打开列设置弹层，保存后持久化到 /views/:key。
    qs<HTMLButtonElement>(root, '[data-columns]').addEventListener('click', openColumns)
    qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void loadRows())
    // 切换 CSV / Excel 导出格式并重绘工具栏。
    qsa<HTMLButtonElement>(root, '[data-format]').forEach((button) => {
      button.addEventListener('click', () => {
        state.transferFormat = button.dataset.format === 'xlsx' ? 'xlsx' : 'csv'
        draw()
      })
    })
    // 导出当前筛选结果或下载空白模板。
    qs<HTMLButtonElement>(root, '[data-export]').addEventListener('click', () => void downloadTable(false))
    qs<HTMLButtonElement>(root, '[data-template]').addEventListener('click', () => void downloadTable(true))
    // 点击导入时触发隐藏的文件选择框。
    qs<HTMLButtonElement>(root, '[data-import]').addEventListener('click', () =>
      qs<HTMLInputElement>(root, '[data-import-file]').click())
    // 选中文件后导入；清空 value 允许重复导入同一文件。
    qs<HTMLInputElement>(root, '[data-import-file]').addEventListener('change', (event) => {
      const file = (event.target as HTMLInputElement).files?.[0]
      ;(event.target as HTMLInputElement).value = ''
      if (file) void importTable(file)
    })
    // 打开新增表单，提交成功后重新拉取列表。
    qs<HTMLButtonElement>(root, '[data-create]').addEventListener('click', openCreate)
    // 追加一条使用默认操作符的筛选行并重绘。
    qs<HTMLButtonElement>(root, '[data-add-filter]').addEventListener('click', () => {
      const first = filterFields()[0]
      state.filters.push({ field: first?.name || '', op: defaultOperator(first), value: '' })
      draw()
    })
    // 二次确认后批量删除选中行。
    qs<HTMLButtonElement>(root, '[data-delete-selected]').addEventListener('click', () => void removeSelected())
    // 清除来自工作台的日期与部门筛选。
    root.querySelector<HTMLButtonElement>('[data-clear-report]')?.addEventListener('click', () => {
      state.ticketFilters = {}
      search()
    })

    // 筛选字段变化时重置操作符与值，并重绘以切换值控件。
    qsa<HTMLSelectElement>(root, '[data-filter-field]').forEach((select) => {
      select.addEventListener('change', () => {
        const index = Number(select.dataset.filterField)
        const item = state.filters[index]
        if (!item) return
        item.field = select.value
        item.op = defaultOperator(fields().find((field) => field.name === item.field))
        item.value = ''
        search()
      })
    })
    // 操作符变化时立即按新条件查询。
    qsa<HTMLSelectElement>(root, '[data-filter-op]').forEach((select) => {
      select.addEventListener('change', () => {
        const item = state.filters[Number(select.dataset.filterOp)]
        if (!item) return
        item.op = select.value
        search()
      })
    })
    // 筛选值变化时立即查询。
    qsa<HTMLInputElement | HTMLSelectElement>(root, '[data-filter-value]').forEach((input) => {
      input.addEventListener('change', () => {
        const item = state.filters[Number(input.dataset.filterValue)]
        if (!item) return
        item.value = input.value
        search()
      })
    })
    // 移除筛选行并立即查询。
    qsa<HTMLButtonElement>(root, '[data-filter-remove]').forEach((button) => {
      button.addEventListener('click', () => {
        state.filters.splice(Number(button.dataset.filterRemove), 1)
        search()
      })
    })

        // ---- 表格事件：勾选、排序、行操作与翻页 ----
    // 全选/取消当前页所有行。
    root.querySelector<HTMLInputElement>('[data-check-all]')?.addEventListener('change', (event) => {
      const checked = (event.target as HTMLInputElement).checked
      state.selected = checked ? state.rows.map((row) => String(row.id || '')).filter(Boolean) : []
      draw()
    })
    // 单行勾选变化时维护 selected 并重绘。
    qsa<HTMLInputElement>(root, '[data-check-row]').forEach((input) => {
      input.addEventListener('change', () => {
        const row = state.rows[Number(input.dataset.checkRow)]
        if (!row) return
        const id = String(row.id || '')
        if (input.checked) {
          if (!state.selected.includes(id)) state.selected.push(id)
        } else {
          state.selected = state.selected.filter((item) => item !== id)
        }
        draw()
      })
    })
    // 仅 sortable 列可排序，重复点击切换升降序。
    qsa<HTMLElement>(root, '[data-sort]').forEach((th) => {
      th.addEventListener('click', () => {
        const name = th.dataset.sort as string
        if (!fields().find((field) => field.name === name)?.sortable) return
        if (state.sort === name) state.order = state.order === 'asc' ? 'desc' : 'asc'
        else {
          state.sort = name
          state.order = 'asc'
        }
        search()
      })
    })
    // 打开该行业务附件弹层。
    qsa<HTMLButtonElement>(root, '[data-attach]').forEach((button) => {
      button.addEventListener('click', () => {
        const row = state.rows[Number(button.dataset.attach)]
        if (row) openAttachments(row)
      })
    })
    // 打开该行编辑表单。
    qsa<HTMLButtonElement>(root, '[data-edit]').forEach((button) => {
      button.addEventListener('click', () => {
        const row = state.rows[Number(button.dataset.edit)]
        if (row) openEdit(row)
      })
    })
    // 二次确认后删除该行。
    qsa<HTMLButtonElement>(root, '[data-delete]').forEach((button) => {
      button.addEventListener('click', () => {
        const row = state.rows[Number(button.dataset.delete)]
        if (row) void removeRow(row)
      })
    })
    // 翻页时同步地址栏并重新加载。
    root.querySelector<HTMLButtonElement>('[data-prev]')?.addEventListener('click', () => {
      if (state.page <= 1) return
      state.page -= 1
      syncQuery()
      void loadRows()
    })
    root.querySelector<HTMLButtonElement>('[data-next]')?.addEventListener('click', () => {
      if (state.pages && state.page >= state.pages) return
      state.page += 1
      syncQuery()
      void loadRows()
    })
  }

  // ---- 启动流程 ----
  /** 启动顺序：schema → 视图配置 → 地址栏筛选条件（按字段校正）→ 列表数据；失败显示错误框。 */
  const bootstrap = async (): Promise<void> => {
    try {
      const schema = await api<ModelSchema>(`/models/${key}/schema`)
      if (disposed) return
      state.schema = schema
      document.title = `${schema.name} · 信息管理系统`
      try {
        const view = await api<ViewResponse>(`/views/${key}`)
        const config = view.config || {}
        state.hidden = Array.isArray(config.hidden) ? config.hidden : []
        state.viewSize = Number(config.size) > 0 ? Number(config.size) : 20
        if (!query.get('size')) state.size = state.viewSize
      } catch {
        state.hidden = []
      }
      const allowed = new Set(filterFields().map((field) => field.name))
      state.filters = parseUrlFilters(query.get('filters'))
        .filter((item) => allowed.has(item.field))
        .map((item) => normalizeFilter(item, fields()))
      await loadRows()
    } catch (error) {
      if (!disposed) {
        state.error = errorText(error)
        root.innerHTML = `<div class="error-box">${esc(state.error)}</div>`
      }
    }
  }

  void bootstrap()
  return () => { disposed = true }
}
