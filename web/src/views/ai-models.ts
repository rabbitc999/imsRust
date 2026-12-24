/** AI 模型管理（/#/ai-models）：模块开关、模型配置、密钥使用范围与工具权限上限；仅管理员可见。 */
import { api } from '../api/http'
import { toast, toastError, toastSuccess } from '../api/toast'
import { features } from '../store/features'
import { confirmDialog, esc, on, openModal, qs } from '../ui/dom'
import type {
  AccessOption, AiAccessOptions, AiConfigResponse, AiModelConfig, AiModelDraft,
  AiModuleToggleResult, KeyAccess, ProviderPreset, ToolLevel
} from '../types/ai'

// 供应商预设仅提供接口协议与地址，模型标识与密钥仍由管理员填写。
const PROVIDERS: ProviderPreset[] = [
  { name: 'DeepSeek', protocol: 'openai', url: 'https://api.deepseek.com', docs: 'https://api-docs.deepseek.com/' },
  { name: 'OpenAI', protocol: 'openai', url: 'https://api.openai.com/v1', docs: 'https://developers.openai.com/api/reference/chat-completions/overview' },
  { name: 'Anthropic Claude', protocol: 'anthropic', url: 'https://api.anthropic.com/v1', docs: 'https://platform.claude.com/docs/en/api/overview' },
  { name: '阿里云百炼 / 通义千问（中国北京）', protocol: 'openai', url: 'https://dashscope.aliyuncs.com/compatible-mode/v1', docs: 'https://www.alibabacloud.com/help/en/model-studio/base-url' },
  { name: 'Google Gemini（OpenAI 兼容）', protocol: 'openai', url: 'https://generativelanguage.googleapis.com/v1beta/openai', docs: 'https://ai.google.dev/gemini-api/docs/openai' },
  { name: '智谱 AI / GLM', protocol: 'openai', url: 'https://open.bigmodel.cn/api/paas/v4', docs: 'https://docs.bigmodel.cn/cn/best-practice/case/ai-search-engine' }
]

// 工具权限档位，顺序由低到高，决定编辑弹层可选择的权限上限。
const TOOL_LEVELS: ToolLevel[] = [
  { id: 'READ_ONLY', label: '仅读取' },
  { id: 'ADD', label: '可添加' },
  { id: 'ADD_EDIT', label: '可添加编辑' },
  { id: 'FULL', label: '所有权限' }
]

// 密钥使用范围模式对应的展示文案。
const SCOPE_LABELS: Record<KeyAccess['mode'], string> = {
  ALL: '所有符合角色要求的账号',
  ALLOW: '仅允许所选对象',
  DENY: '禁止所选对象'
}

// 最低角色等级选项说明，0 表示所有具备 ai:use 的账号。
const LEVEL_LABELS: Record<number, string> = {
  0: '0 · 所有拥有使用权限的账号',
  1: '1 · 普通员工',
  2: '2 · 部门主管',
  3: '3 · 管理员',
  4: '4 · 超级管理员'
}

const STYLE = `<style>
.aime-page { display: grid; gap: 14px; }
.aime-card { padding: 16px 18px; min-width: 0; }
.aime-form-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px 16px; }
.aime-full { grid-column: 1 / -1; }
.aime-field { display: grid; gap: 4px; align-content: start; min-width: 0; }
.aime-field > span { color: var(--muted); font-size: 13px; }
.aime-fieldset { border: 0; padding: 0; margin: 0 0 18px; }
.aime-fieldset:last-child { margin-bottom: 0; }
.aime-legend { font-weight: 700; margin-bottom: 10px; }
.aime-access { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 240px), 1fr)); gap: 12px; }
.aime-access-list { min-height: 48px; max-height: 160px; overflow: auto; padding: 6px; border: 1px solid var(--border); border-radius: 8px; }
.aime-access-list label { display: flex; align-items: center; gap: 6px; padding: 3px 2px; font-size: 13px; cursor: pointer; }
.aime-flags { display: flex; flex-wrap: wrap; gap: 12px 18px; }
.aime-flags label { display: inline-flex; align-items: center; gap: 6px; cursor: pointer; }
@media (max-width: 580px) { .aime-form-grid { grid-template-columns: minmax(0, 1fr); } }
</style>`

/** 按关键字过滤部门/用户候选项，并保留已选但已停用或删除的 id，避免保存时误删既有授权。 */
function visibleOptions(choices: AccessOption[], selected: string[], query: string): AccessOption[] {
  const known = new Set(choices.map((item) => item.id))
  const unavailable = selected.filter((id) => !known.has(id)).map((id) => ({ id, label: '已停用或删除的对象 ' + id }))
  const needle = query.trim().toLowerCase()
  return [...unavailable, ...choices].filter((item) => item.label.toLowerCase().includes(needle))
}

/**
 * 渲染模型管理页：切换助手模块开关，新增/编辑/删除模型并配置密钥范围与工具权限上限。
 * 编辑时密钥留空表示保留原密钥；更换地址或协议需重新输入密钥。
 * 销毁时解绑事件并关闭编辑弹层，通过 disposed 忽略迟到响应。
 */
export default function render(
  root: HTMLElement,
  _params: Record<string, string>,
  _query: URLSearchParams
): () => void {
  let disposed = false
  let busy = false
  let loaded = false
  let config: AiConfigResponse = { enabled: false, models: [] }
  let options: AiAccessOptions = { departments: [], users: [] }
  let draft: AiModelDraft | null = null
  let departmentQuery = ''
  let userQuery = ''
  const cleanups: Array<() => void> = []
  let modalCleanups: Array<() => void> = []
  let modalDispose: (() => void) | null = null

  // ---- 状态与页面骨架 ----
  root.innerHTML = `${STYLE}
<div class="aime-page">
  <section class="card aime-card">
    <div class="row wrap">
      <h3>智能助手模块</h3>
      <span class="badge grey" data-module-badge>未启用</span>
      <div class="grow"></div>
      <button class="btn" type="button" data-action="toggle-module">启用助手</button>
    </div>
    <p class="muted small">关闭后隐藏对话入口，模型设置仍可管理，保存后立即生效。</p>
  </section>
  <section class="card aime-card">
    <div class="row wrap" style="margin-bottom:12px">
      <h3>模型列表</h3>
      <div class="grow"></div>
      <button class="btn" type="button" data-action="refresh">刷新</button>
      <button class="btn primary" type="button" data-action="create">新增模型</button>
    </div>
    <div class="table-wrap" data-model-list></div>
  </section>
</div>`

  const badge = qs<HTMLElement>(root, '[data-module-badge]')
  const toggleBtn = qs<HTMLButtonElement>(root, '[data-action="toggle-module"]')
  const refreshBtn = qs<HTMLButtonElement>(root, '[data-action="refresh"]')
  const createBtn = qs<HTMLButtonElement>(root, '[data-action="create"]')
  const listBox = qs<HTMLElement>(root, '[data-model-list]')

  // ---- 模块与列表渲染 ----
  /** 按 config.enabled 更新模块徽标与开关按钮文案，加载中或请求期间禁用操作。 */
  function renderModule(): void {
    if (disposed) return
    badge.textContent = config.enabled ? '已启用' : '已关闭'
    badge.className = `badge ${config.enabled ? 'ok' : 'grey'}`
    toggleBtn.textContent = config.enabled ? '关闭助手' : '启用助手'
    toggleBtn.disabled = busy || !loaded
    refreshBtn.disabled = busy
    createBtn.disabled = busy || !loaded
  }

  /** 按名称排序渲染模型表，展示能力、最低等级、密钥配置与范围；加载中显示占位文案。 */
  function renderList(): void {
    if (disposed) return
    const rows = [...config.models].sort((a, b) => a.name.localeCompare(b.name))
    if (!rows.length) {
      listBox.innerHTML = loaded
        ? '<p class="muted small">添加一个供应商模型，配置密钥后即可启用。</p>'
        : '<p class="muted small">正在加载模型配置…</p>'
      return
    }
    listBox.innerHTML = `<table class="data">
      <thead><tr><th>模型</th><th>协议</th><th>能力</th><th>最低等级</th><th>密钥</th><th>状态</th><th style="width:130px">操作</th></tr></thead>
      <tbody>${rows.map((row) => {
        const id = row.id || ''
        const level = TOOL_LEVELS.find((item) => item.id === row.maxToolAccess)?.label || row.maxToolAccess
        const capabilities = [
          row.vision ? '<span class="badge">图片识别</span>' : '',
          row.allowTools ? '<span class="badge">工具 · ' + esc(level) + '</span>' : '<span class="badge grey">无工具</span>'
        ].join(' ')
        return `<tr>
          <td><b>${esc(row.name)}</b><div class="muted small">${esc(row.modelId)}</div></td>
          <td>${esc(row.provider)}</td>
          <td>${capabilities}</td>
          <td>${esc(row.minLevel)}</td>
          <td><b>${esc(row.keyName)}</b>
            <span class="badge ${row.hasKey ? 'ok' : 'grey'}">${row.hasKey ? '已配置' : '未配置'}</span>
            <div class="muted small">${esc(SCOPE_LABELS[row.keyAccess.mode] || row.keyAccess.mode)}</div>
          </td>
          <td><span class="badge ${row.enabled ? 'ok' : 'grey'}">${row.enabled ? '启用' : '停用'}</span></td>
          <td class="actions">
            <button class="btn ghost sm" type="button" data-action="edit" data-id="${esc(id)}" ${busy ? 'disabled' : ''}>编辑</button>
            <button class="btn ghost sm" type="button" data-action="delete" data-id="${esc(id)}" ${busy ? 'disabled' : ''}>删除</button>
          </td>
        </tr>`
      }).join('')}</tbody>
    </table>`
  }

  /** 同时刷新模块状态与模型列表。 */
  function renderAll(): void {
    renderModule()
    renderList()
  }

  // ---- 配置加载与模块开关 ----
  /** 并行拉取 /ai/config 与 /ai/config/access-options，并同步 features.ai；失败 toastError。 */
  async function load(): Promise<void> {
    busy = true
    renderAll()
    try {
      const [result, access] = await Promise.all([
        api<AiConfigResponse>('/ai/config'),
        api<AiAccessOptions>('/ai/config/access-options')
      ])
      if (disposed) return
      config = result
      options = access
      features.ai = config.enabled
      loaded = true
    } catch (error) {
      toastError(error)
    } finally {
      busy = false
      renderAll()
    }
  }

  /** 切换助手模块开关并同步 features.ai；请求期间 busy 防重复操作。 */
  async function toggleModule(): Promise<void> {
    if (busy || !loaded) return
    busy = true
    renderAll()
    try {
      const result = await api<AiModuleToggleResult>('/ai/config/module', {
        method: 'PUT', body: { enabled: !config.enabled }
      })
      config.enabled = result.enabled
      features.ai = result.enabled
      toastSuccess(result.enabled ? '智能助手已启用' : '智能助手已关闭')
    } catch (error) {
      toastError(error)
    } finally {
      busy = false
      renderAll()
    }
  }

  // ---- 模型编辑弹层 ----
  /** 请求未进行时关闭编辑弹层并清理草稿。 */
  function closeEditor(): void {
    if (busy) return
    disposeEditor()
  }

  /** 解绑弹层内部事件、关闭弹层并清空 draft，避免重复打开时监听器堆积。 */
  function disposeEditor(): void {
    modalCleanups.forEach((dispose) => dispose())
    modalCleanups = []
    modalDispose?.()
    modalDispose = null
    draft = null
  }

  /** 按服务地址与协议反查供应商预设，用于高亮下拉与显示文档链接。 */
  function matchedPreset(): ProviderPreset | undefined {
    return PROVIDERS.find((item) => item.url === draft?.baseUrl && item.protocol === draft?.provider)
  }

  /** 打开新增或编辑弹层；编辑时 apiKey 始终从空白开始，密钥范围数组做浅拷贝以免取消时污染原配置。 */
  function showEditor(row?: AiModelConfig): void {
    departmentQuery = ''
    userQuery = ''
    draft = row ? {
      ...row,
      apiKey: '',
      keyAccess: {
        mode: row.keyAccess.mode,
        departmentIds: [...row.keyAccess.departmentIds],
        userIds: [...row.keyAccess.userIds]
      }
    } : {
      name: '', modelId: '', provider: 'openai', baseUrl: '', apiKey: '', keyName: '默认密钥',
      enabled: true, vision: false, allowTools: false, minLevel: 1, maxToolAccess: 'READ_ONLY',
      keyAccess: { mode: 'ALL', departmentIds: [], userIds: [] }
    }
    const current = draft
    const preset = matchedPreset()
    const isEdit = Boolean(row)
    // ---- 初始化草稿与编辑表单 HTML ----
    const body = `<div class="aime-form-grid">
      <fieldset class="aime-fieldset aime-full">
        <legend class="aime-legend">模型与供应商</legend>
        <div class="aime-form-grid">
          <label class="aime-field"><span>显示名称</span>
            <input class="input" data-field="name" maxlength="255" required value="${esc(current.name)}" placeholder="例如：日常助手" />
          </label>
          <label class="aime-field"><span>供应商模型标识</span>
            <input class="input" data-field="modelId" maxlength="255" required value="${esc(current.modelId)}" placeholder="deepseek-chat" />
          </label>
          <label class="aime-field"><span>供应商预设</span>
            <select class="input" data-preset>
              <option value="" disabled>自定义地址或选择供应商</option>
              ${PROVIDERS.map((item) => `<option value="${esc(item.url)}" ${preset?.url === item.url ? 'selected' : ''}>${esc(item.name)}</option>`).join('')}
            </select>
            <span data-preset-docs></span>
          </label>
          <label class="aime-field"><span>接口协议</span>
            <select class="input" data-field="provider">
              <option value="openai" ${current.provider === 'openai' ? 'selected' : ''}>OpenAI 兼容</option>
              <option value="anthropic" ${current.provider === 'anthropic' ? 'selected' : ''}>Anthropic</option>
            </select>
          </label>
          <label class="aime-field aime-full"><span>服务地址</span>
            <input class="input" type="url" data-field="baseUrl" maxlength="255" required value="${esc(current.baseUrl)}" placeholder="https://api.deepseek.com" />
          </label>
        </div>
      </fieldset>
      <fieldset class="aime-fieldset aime-full">
        <legend class="aime-legend">密钥与账号范围</legend>
        <div class="aime-form-grid">
          <label class="aime-field"><span>密钥名称</span>
            <input class="input" data-field="keyName" maxlength="255" required value="${esc(current.keyName)}" placeholder="例如：技术部专用" />
          </label>
          <label class="aime-field"><span>模型密钥</span>
            <input class="input" type="password" data-field="apiKey" maxlength="4096" autocomplete="new-password"
              ${current.hasKey ? '' : 'required'}
              placeholder="${current.hasKey ? '输入新密钥可替换，留空保留' : '粘贴完整的供应商密钥'}" />
            <span class="muted small">直接粘贴完整密钥，无需额外前缀。${current.hasKey ? '更换地址或协议时需重新输入密钥。' : ''}</span>
          </label>
          <label class="aime-field"><span>最低角色等级</span>
            <select class="input" data-field="minLevel">
              ${Object.entries(LEVEL_LABELS).map(([value, label]) =>
                `<option value="${esc(value)}" ${current.minLevel === Number(value) ? 'selected' : ''}>${esc(label)}</option>`).join('')}
            </select>
          </label>
          <label class="aime-field"><span>密钥使用范围</span>
            <select class="input" data-field="keyAccessMode">
              ${(['ALL', 'ALLOW', 'DENY'] as KeyAccess['mode'][]).map((mode) =>
                `<option value="${mode}" ${current.keyAccess.mode === mode ? 'selected' : ''}>${esc(SCOPE_LABELS[mode])}</option>`).join('')}
            </select>
            <span class="muted small">部门和员工账号任一匹配即命中名单，最低角色等级仍需满足。</span>
          </label>
          <div class="aime-full aime-access hidden" data-access-options>
            <div class="aime-field">
              <span>部门（已选 <b data-access-count="dept">${current.keyAccess.departmentIds.length}</b>）</span>
              <input class="input" type="search" data-search="dept" placeholder="搜索部门" />
              <div class="aime-access-list" data-access-list="dept"></div>
            </div>
            <div class="aime-field">
              <span>员工账号（已选 <b data-access-count="user">${current.keyAccess.userIds.length}</b>）</span>
              <input class="input" type="search" data-search="user" placeholder="按姓名或账号搜索" />
              <div class="aime-access-list" data-access-list="user"></div>
            </div>
          </div>
        </div>
      </fieldset>
      <fieldset class="aime-fieldset aime-full">
        <legend class="aime-legend">模型能力</legend>
        <div class="aime-flags" style="margin-bottom:12px">
          <label><input type="checkbox" data-field="enabled" ${current.enabled ? 'checked' : ''} /> 启用模型</label>
          <label><input type="checkbox" data-field="vision" ${current.vision ? 'checked' : ''} /> 支持图片识别</label>
          <label><input type="checkbox" data-field="allowTools" ${current.allowTools ? 'checked' : ''} /> 允许调用工具</label>
        </div>
        <label class="aime-field"><span>工具权限上限</span>
          <select class="input" data-field="maxToolAccess" ${current.allowTools ? '' : 'disabled'}>
            ${TOOL_LEVELS.map((level) =>
              `<option value="${esc(level.id)}" ${current.maxToolAccess === level.id ? 'selected' : ''}>${esc(level.label)}</option>`).join('')}
          </select>
          <span class="muted small">删除需要「所有权限」，并且仍须满足账号的业务权限。</span>
        </label>
      </fieldset>
    </div>`
    const footer = `<button class="btn" type="button" data-editor-cancel>取消</button>
      <button class="btn primary" type="button" data-editor-save>${isEdit ? '保存模型' : '创建模型'}</button>`

    // ---- 弹层挂载与内部事件委托 ----
    modalDispose = openModal(isEdit ? '编辑模型' : '新增模型', body, footer, (modal) => {
      const presetSelect = qs<HTMLSelectElement>(modal, '[data-preset]')
      const presetDocs = qs<HTMLElement>(modal, '[data-preset-docs]')
      const accessOptions = qs<HTMLElement>(modal, '[data-access-options]')
      const deptList = qs<HTMLElement>(modal, '[data-access-list="dept"]')
      const userList = qs<HTMLElement>(modal, '[data-access-list="user"]')
      const toolSelect = qs<HTMLSelectElement>(modal, '[data-field="maxToolAccess"]')

      /** 同步供应商预设下拉选中态与官方文档链接。 */
      const renderPreset = (): void => {
        const match = matchedPreset()
        presetSelect.value = match?.url || ''
        presetDocs.innerHTML = match
          ? `<a class="small" href="${esc(match.docs)}" target="_blank" rel="noopener noreferrer">查看官方接口文档</a>` : ''
      }

      /** 按搜索词渲染部门与用户勾选项，并更新已选数量。 */
      const renderAccess = (): void => {
        if (!draft) return
        const fill = (host: HTMLElement, choices: AccessOption[], selected: string[], query: string, group: 'dept' | 'user'): void => {
          host.innerHTML = visibleOptions(choices, selected, query).map((item) =>
            `<label><input type="checkbox" data-access-option="${group}" value="${esc(item.id)}"
              ${selected.includes(item.id) ? 'checked' : ''} /><span>${esc(item.label)}</span></label>`).join('')
        }
        fill(deptList, options.departments, draft.keyAccess.departmentIds, departmentQuery, 'dept')
        fill(userList, options.users, draft.keyAccess.userIds, userQuery, 'user')
        qs<HTMLElement>(modal, '[data-access-count="dept"]').textContent = String(draft.keyAccess.departmentIds.length)
        qs<HTMLElement>(modal, '[data-access-count="user"]').textContent = String(draft.keyAccess.userIds.length)
      }

      /** 按密钥范围模式显隐名单区域，并按 allowTools 启用/禁用工具权限上限下拉。 */
      const renderVisibility = (): void => {
        if (!draft) return
        accessOptions.classList.toggle('hidden', draft.keyAccess.mode === 'ALL')
        toolSelect.disabled = !draft.allowTools
        if (draft.keyAccess.mode !== 'ALL') renderAccess()
      }

      renderPreset()
      renderVisibility()

      // 选择供应商预设时同步服务地址与协议，并刷新文档链接。
      modalCleanup(presetSelect, 'change', () => {
        const provider = PROVIDERS.find((item) => item.url === presetSelect.value)
        if (!provider || !draft) return
        draft.baseUrl = provider.url
        draft.provider = provider.protocol
        qs<HTMLInputElement>(modal, '[data-field="baseUrl"]').value = provider.url
        qs<HTMLSelectElement>(modal, '[data-field="provider"]').value = provider.protocol
        renderPreset()
      })

      // 输入委托：同步草稿文本、密钥、搜索词与范围模式，并按需刷新可见性。
      modalCleanup(modal, 'input', (event) => {
        const target = event.target
        if (!(target instanceof HTMLInputElement || target instanceof HTMLSelectElement) || !draft) return
        const field = target.dataset.field
        if (field === 'name') draft.name = target.value
        else if (field === 'modelId') draft.modelId = target.value
        else if (field === 'provider') {
          draft.provider = target.value
          renderPreset()
        } else if (field === 'baseUrl') {
          draft.baseUrl = target.value
          renderPreset()
        } else if (field === 'keyName') draft.keyName = target.value
        else if (field === 'apiKey') draft.apiKey = target.value
        else if (field === 'minLevel') draft.minLevel = Number(target.value)
        else if (field === 'keyAccessMode') {
          draft.keyAccess.mode = target.value as KeyAccess['mode']
          renderVisibility()
        } else if (target.dataset.search === 'dept') {
          departmentQuery = target.value
          renderAccess()
        } else if (target.dataset.search === 'user') {
          userQuery = target.value
          renderAccess()
        }
      })

      // 变更委托：同步名单勾选、工具开关与权限上限；关闭工具时禁用上限选择。
      modalCleanup(modal, 'change', (event) => {
        const target = event.target
        if (!(target instanceof HTMLInputElement || target instanceof HTMLSelectElement) || !draft) return
        const field = target.dataset.field
        if (target instanceof HTMLInputElement && target.dataset.accessOption === 'dept') {
          const id = target.value
          draft.keyAccess.departmentIds = target.checked
            ? [...new Set([...draft.keyAccess.departmentIds, id])]
            : draft.keyAccess.departmentIds.filter((value) => value !== id)
          renderAccess()
          return
        }
        if (target instanceof HTMLInputElement && target.dataset.accessOption === 'user') {
          const id = target.value
          draft.keyAccess.userIds = target.checked
            ? [...new Set([...draft.keyAccess.userIds, id])]
            : draft.keyAccess.userIds.filter((value) => value !== id)
          renderAccess()
          return
        }
        if (field === 'provider') {
          draft.provider = target.value
          renderPreset()
        } else if (field === 'minLevel') draft.minLevel = Number(target.value)
        else if (field === 'keyAccessMode') {
          draft.keyAccess.mode = target.value as KeyAccess['mode']
          renderVisibility()
        } else if (field === 'maxToolAccess') draft.maxToolAccess = target.value
        else if (target instanceof HTMLInputElement) {
          if (field === 'enabled') draft.enabled = target.checked
          else if (field === 'vision') draft.vision = target.checked
          else if (field === 'allowTools') {
            draft.allowTools = target.checked
            toolSelect.disabled = !draft.allowTools
          }
        }
      })

      // 取消或保存按钮点击委托。
      modalCleanup(modal, 'click', (event) => {
        const target = event.target
        if (!(target instanceof Element)) return
        if (target.closest('[data-editor-cancel]')) {
          closeEditor()
        } else if (target.closest('[data-editor-save]')) {
          void save()
        }
      })
    })
  }

  /** 绑定弹层内事件并记录解绑函数，供关闭弹层时统一清理。 */
  function modalCleanup<K extends keyof HTMLElementEventMap>(
    target: EventTarget,
    type: K,
    handler: (event: HTMLElementEventMap[K]) => void
  ): void {
    modalCleanups.push(on(target, type, handler))
  }

  // ---- 保存与删除 ----
  /** 校验必填项与新建时的密钥后 POST/PUT /ai/config/models；成功后关闭弹层并刷新列表。 */
  async function save(): Promise<void> {
    if (!draft || busy) return
    const current = draft
    const firstInvalid = modalDispose
      ? document.querySelector<HTMLInputElement>('.modal-mask .body .input:invalid') : null
    if (firstInvalid) {
      firstInvalid.focus()
      toast('请先填写完整的必填项')
      return
    }
    if (!current.name.trim() || !current.modelId.trim() || !current.baseUrl.trim() || !current.keyName.trim()) {
      toast('请先填写完整的必填项')
      return
    }
    if (!current.hasKey && !current.apiKey.trim()) {
      toast('请填写模型密钥')
      return
    }
    const body: AiModelDraft = {
      name: current.name.trim(),
      modelId: current.modelId.trim(),
      provider: current.provider,
      baseUrl: current.baseUrl.trim(),
      apiKey: current.apiKey.trim(),
      keyName: current.keyName.trim(),
      enabled: current.enabled,
      vision: current.vision,
      allowTools: current.allowTools,
      minLevel: current.minLevel,
      maxToolAccess: current.maxToolAccess,
      keyAccess: {
        mode: current.keyAccess.mode,
        departmentIds: [...current.keyAccess.departmentIds],
        userIds: [...current.keyAccess.userIds]
      }
    }
    busy = true
    try {
      const result = await api<AiModelConfig>(
        '/ai/config/models' + (current.id ? '/' + encodeURIComponent(current.id) : ''),
        { method: current.id ? 'PUT' : 'POST', body }
      )
      config.models = [...config.models.filter((row) => row.id !== result.id), result]
      disposeEditor()
      toastSuccess('模型已保存')
    } catch (error) {
      toastError(error)
    } finally {
      busy = false
      renderAll()
    }
  }

  /** 二次确认后删除指定模型并刷新列表；请求期间 busy 防重复操作。 */
  async function remove(row: AiModelConfig): Promise<void> {
    if (busy || !row.id) return
    const ok = await confirmDialog('删除模型「' + row.name + '」？', '删除模型')
    if (!ok) return
    busy = true
    renderAll()
    try {
      await api('/ai/config/models/' + encodeURIComponent(row.id), { method: 'DELETE' })
      config.models = config.models.filter((item) => item.id !== row.id)
      toastSuccess('模型已删除')
    } catch (error) {
      toastError(error)
    } finally {
      busy = false
      renderAll()
    }
  }

  // ---- 事件绑定与清理 ----
  // 页面点击委托：模块开关、刷新、新增、编辑与删除。
  cleanups.push(on(root, 'click', (event) => {
    const target = event.target
    if (!(target instanceof Element)) return
    const actionEl = target.closest<HTMLElement>('[data-action]')
    if (!actionEl) return
    const action = actionEl.dataset.action || ''
    if (action === 'toggle-module') {
      void toggleModule()
    } else if (action === 'refresh') {
      void load()
    } else if (action === 'create') {
      showEditor()
    } else if (action === 'edit') {
      const row = config.models.find((item) => item.id === actionEl.dataset.id)
      if (row) showEditor(row)
    } else if (action === 'delete') {
      const row = config.models.find((item) => item.id === actionEl.dataset.id)
      if (row) void remove(row)
    }
  }))

  void load()

  return () => {
    disposed = true
    disposeEditor()
    cleanups.forEach((dispose) => dispose())
  }
}
