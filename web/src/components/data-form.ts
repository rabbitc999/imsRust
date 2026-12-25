/**
 * schema 驱动的通用表单：字段控件、必填、长度、正则与下拉选项均由服务端 schema 决定。
 * 提交前做前端校验，图片字段可上传至 /files；提交异常由调用方统一提示。
 */
import { upload } from '../api/http'
import { toastError } from '../api/toast'
import { esc, openModal, qs, qsa } from '../ui/dom'
import type { ModelSchema, RowData, SchemaField } from '../types/models'

/** 表单值：主键与外键保持字符串以避免长数字精度丢失；密码编辑时留空表示不修改。 */
type FormValue = string | number | boolean | string[] | null | undefined

/** openDataForm 参数：row 为 null 表示新增；onSubmit 抛错时表单保持打开，由调用方提示错误。 */
export interface DataFormOptions {
  schema: ModelSchema
  row: RowData | null
  mode: 'create' | 'edit'
  onSubmit: (payload: RowData) => Promise<void> | void
}

/** 从行数据初始化单个字段：密码总为空，数字非法值回退空串，避免 NaN 进入表单。 */
function initialValue(field: SchemaField, row: RowData | null): FormValue {
  const raw = row ? row[field.name] : undefined
  if (field.type === 'MULTI_SELECT') {
    return Array.isArray(raw) ? raw.map((item) => String(item)) : []
  }
  if (field.type === 'BOOLEAN') return raw === true || raw === 'true'
  if (field.type === 'PASSWORD') return ''
  if (raw === null || raw === undefined) return ''
  if (field.type === 'NUMBER') {
    const parsed = Number(raw)
    return Number.isFinite(parsed) ? parsed : ''
  }
  if (field.type === 'ASSOCIATION_ID') return String(raw)
  return raw as FormValue
}

/** 按字段 type 生成下拉、多选、文本域、图片、密码、日期或数字控件；所有动态值经 esc 转义。 */
function fieldHtml(field: SchemaField, value: FormValue, mode: 'create' | 'edit'): string {
  // ---- 计算必填标记、宽度与字段标签 ----
  const name = esc(field.name)
  const required = field.required || (field.requiredOnCreate && mode === 'create')
  const wide = field.type === 'MULTI_SELECT' || field.type === 'IMAGE' || (field.maxLength ?? 0) > 120
  const options = Object.entries(field.options || {})
  const label = `<label>${esc(field.text)}${required ? '<span class="req">*</span>' : ''}</label>`
  // ---- 按字段类型生成输入控件 ----
  let control = ''
  if (field.type === 'ENUM' || field.type === 'ASSOCIATION_ID') {
    control = `<select class="select" data-field="${name}">
      <option value="">请选择</option>
      ${options.map(([key, text]) => `<option value="${esc(key)}" ${String(value) === key ? 'selected' : ''}>${esc(text)}</option>`).join('')}
    </select>`
  } else if (field.type === 'MULTI_SELECT') {
    const selected = Array.isArray(value) ? value.map(String) : []
    control = `<div class="chips">${options.map(([key, text]) => `
      <label class="chip ${selected.includes(key) ? 'on' : ''}">
        <input type="checkbox" data-multi="${name}" value="${esc(key)}" ${selected.includes(key) ? 'checked' : ''} />
        ${esc(text)}
      </label>`).join('') || '<span class="muted small">暂无可选项</span>'}</div>`
  } else if (field.type === 'STRING' && ((field.maxLength ?? 0) > 120 || field.name === 'description' || field.name === 'remark')) {
    control = `<textarea class="textarea" data-field="${name}" ${(field.maxLength ?? 0) > 0 ? `maxlength="${field.maxLength}"` : ''}>${esc(typeof value === 'string' || typeof value === 'number' ? value : '')}</textarea>`
  } else if (field.type === 'IMAGE') {
    const url = typeof value === 'string' ? value : ''
    control = `<div class="image-field">
      ${url ? `<img class="image-preview" src="${esc(url)}" alt="预览" />` : ''}
      <input class="input" data-field="${name}" value="${esc(url)}" placeholder="图片链接，或点击上传" />
      <div class="image-actions">
        <button class="btn ghost sm" type="button" data-pick-image="${name}">上传图片</button>
        ${url ? `<button class="btn ghost sm" type="button" data-clear-image="${name}">清除</button>` : ''}
      </div>
      <input class="visually-hidden" type="file" accept="image/*" data-image-file="${name}" />
    </div>`
  } else if (field.type === 'PASSWORD') {
    control = `<input class="input" type="password" data-field="${name}" autocomplete="new-password" placeholder="${mode === 'edit' ? '留空表示不修改' : '至少 6 位'}" />`
  } else if (field.type === 'DATE') {
    control = `<input class="input" type="date" data-field="${name}" value="${esc(typeof value === 'string' ? value : '')}" />`
  } else if (field.type === 'NUMBER') {
    control = `<input class="input" type="number" step="any" data-field="${name}" value="${esc(typeof value === 'number' || typeof value === 'string' ? value : '')}" />`
  } else if (field.type === 'BOOLEAN') {
    control = `<label class="switch"><input type="checkbox" data-bool="${name}" ${value ? 'checked' : ''} /><span>${value ? '是' : '否'}</span></label>`
  } else {
    control = `<input class="input" data-field="${name}" value="${esc(typeof value === 'string' || typeof value === 'number' ? value : '')}" ${(field.maxLength ?? 0) > 0 ? `maxlength="${field.maxLength}"` : ''} />`
  }
  // ---- 组装字段容器与错误提示位 ----
  return `<div class="field ${wide ? 'wide' : ''}" data-wrap="${name}">
    ${label}${control}<div class="err" data-error="${name}"></div>
  </div>`
}

/**
 * 打开 schema 驱动的新增/编辑弹层，仅渲染 form 字段；校验必填、最大长度与正则。
 * 后端正则配置有误时静默跳过由服务端兜底；编辑模式空值提交 null，密码留空不发送。
 * 提交期间禁用按钮防止重复提交，失败时弹层不关闭且错误由调用方提示。
 */
export function openDataForm(options: DataFormOptions): void {
  const { schema, row, mode, onSubmit } = options
  // ---- 初始化字段值与弹层 HTML ----
  const fields = schema.fields.filter((field) => field.form)
  const values: Record<string, FormValue> = {}
  const errors: Record<string, string> = {}
  for (const field of fields) values[field.name] = initialValue(field, row)

  const body = `<div class="form-grid">${fields.map((field) => fieldHtml(field, values[field.name], mode)).join('')}</div>`
  const footer = `<button class="btn" type="button" data-cancel>取消</button>
    <button class="btn primary" type="button" data-submit>${mode === 'create' ? '新增' : '保存'}</button>`

  openModal(`${mode === 'create' ? '新增' : '编辑'}${schema.name}`, body, footer, (root, close) => {
    /** 同步图片预览与「清除」按钮：地址为空时移除预览和清除入口。 */
    const refreshImage = (name: string): void => {
      const wrap = root.querySelector<HTMLElement>(`[data-wrap="${CSS.escape(name)}"]`)
      if (!wrap) return
      const preview = wrap.querySelector<HTMLImageElement>('.image-preview')
      const url = typeof values[name] === 'string' ? values[name] as string : ''
      if (url) {
        if (preview) preview.src = url
        else {
          const created = document.createElement('img')
          created.className = 'image-preview'
          created.src = url
          created.alt = '预览'
          wrap.querySelector('.image-field')?.prepend(created)
        }
      } else {
        preview?.remove()
      }
      const clear = wrap.querySelector<HTMLButtonElement>(`[data-clear-image="${CSS.escape(name)}"]`)
      if (clear && !url) clear.remove()
    }

    /** 写入字段错误文案，传空串清除该字段的错误显示。 */
    const setError = (name: string, message: string): void => {
      errors[name] = message
      const element = root.querySelector<HTMLElement>(`[data-error="${CSS.escape(name)}"]`)
      if (element) element.textContent = message
    }

    // ---- 字段变更：文本/下拉同步 values 并清除该字段错误，图片链接同步预览 ----
    qsa<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>(root, '[data-field]').forEach((input) => {
      const name = input.dataset.field as string
      input.addEventListener('input', () => {
        values[name] = input.value
        if (errors[name]) setError(name, '')
        if (input instanceof HTMLInputElement && input.closest('.image-field')) refreshImage(name)
      })
      input.addEventListener('change', () => {
        values[name] = input.value
        if (errors[name]) setError(name, '')
      })
    })

    // 布尔开关变更时同步 values 并更新「是/否」文案。
    qsa<HTMLInputElement>(root, '[data-bool]').forEach((input) => {
      const name = input.dataset.bool as string
      input.addEventListener('change', () => {
        values[name] = input.checked
        const label = input.parentElement?.querySelector('span')
        if (label) label.textContent = input.checked ? '是' : '否'
      })
    })

    // 多选变更时收集所有勾选值，并同步 chip 高亮状态。
    qsa<HTMLInputElement>(root, '[data-multi]').forEach((input) => {
      const name = input.dataset.multi as string
      input.addEventListener('change', () => {
        const checked = qsa<HTMLInputElement>(root, `[data-multi="${CSS.escape(name)}"]:checked`)
          .map((item) => item.value)
        values[name] = checked
        qsa<HTMLLabelElement>(root, `[data-multi="${CSS.escape(name)}"]`).forEach((box) => {
          box.classList.toggle('on', box.contains(input) ? input.checked : checked.includes(box.querySelector('input')?.value || ''))
        })
      })
    })

    // ---- 图片选择与上传：点击按钮触发隐藏文件框，选中后传 /files 并回填地址 ----
    qsa<HTMLButtonElement>(root, '[data-pick-image]').forEach((button) => {
      button.addEventListener('click', () => {
        const name = button.dataset.pickImage as string
        root.querySelector<HTMLInputElement>(`[data-image-file="${CSS.escape(name)}"]`)?.click()
      })
    })

    // 清除图片时置空字段值、清空输入框并移除预览。
    qsa<HTMLButtonElement>(root, '[data-clear-image]').forEach((button) => {
      button.addEventListener('click', () => {
        const name = button.dataset.clearImage as string
        values[name] = ''
        const input = root.querySelector<HTMLInputElement>(`[data-field="${CSS.escape(name)}"]`)
        if (input) input.value = ''
        refreshImage(name)
      })
    })

    // 选中文件后上传 /files，成功回填 URL 并刷新预览，失败 toastError；清空 value 允许重复选同一文件。
    qsa<HTMLInputElement>(root, '[data-image-file]').forEach((input) => {
      input.addEventListener('change', async () => {
        const name = input.dataset.imageFile as string
        const file = input.files?.[0]
        input.value = ''
        if (!file) return
        try {
          const result = await upload('/files', file)
          values[name] = result.url
          const fieldInput = root.querySelector<HTMLInputElement>(`[data-field="${CSS.escape(name)}"]`)
          if (fieldInput) fieldInput.value = result.url
          refreshImage(name)
        } catch (error) {
          toastError(error)
        }
      })
    })

    // ---- 取消与提交 ----
    qs<HTMLButtonElement>(root, '[data-cancel]').addEventListener('click', close)

    const submitButton = qs<HTMLButtonElement>(root, '[data-submit]')
    /** 依次校验必填、最大长度与正则；正则本身配置有误时忽略并交由服务端校验。 */
    const validate = (): boolean => {
      let ok = true
      for (const field of fields) {
        const value = values[field.name]
        const required = field.required || (field.requiredOnCreate && mode === 'create')
        setError(field.name, '')
        if (field.type === 'MULTI_SELECT') continue
        if (required && (value === '' || value === null || value === undefined)) {
          setError(field.name, `请填写${field.text}`)
          ok = false
          continue
        }
        if (typeof value === 'string' && (field.maxLength ?? 0) > 0 && value.length > (field.maxLength ?? 0)) {
          setError(field.name, `${field.text}最多 ${field.maxLength} 个字符`)
          ok = false
          continue
        }
        if (typeof value === 'string' && field.pattern && value) {
          try {
            if (!new RegExp(`^(?:${field.pattern})$`).test(value)) {
              setError(field.name, `${field.text}格式不正确`)
              ok = false
            }
          } catch {
            // 正则配置有误时交给服务端校验
          }
        }
      }
      return ok
    }

    // 提交时先校验，再按字段类型组装 payload；密码留空不发送，编辑模式空值传 null，错误由调用方统一处理。
    submitButton.addEventListener('click', async () => {
      if (!validate()) return
      const payload: RowData = {}
      for (const field of fields) {
        const value = values[field.name]
        if (field.type === 'PASSWORD') {
          if (typeof value === 'string' && value.trim()) payload[field.name] = value.trim()
          continue
        }
        if (field.type === 'MULTI_SELECT') {
          payload[field.name] = Array.isArray(value) ? value.map(String) : []
          continue
        }
        if (value === '' || value === null || value === undefined) {
          if (mode === 'edit') payload[field.name] = null
          continue
        }
        payload[field.name] = field.type === 'NUMBER' ? Number(value) : value
      }
      submitButton.disabled = true
      try {
        await onSubmit(payload)
        close()
      } catch {
        // 错误提示由调用方统一处理
      } finally {
        submitButton.disabled = false
      }
    })
  })
}
