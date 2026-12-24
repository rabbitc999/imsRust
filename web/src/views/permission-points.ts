/**
 * 权限点配置页（/#/m/permission）：按分组展示用途说明、已授权角色与启用状态，支持新增、编辑与删除。
 * 权限点仅控制功能入口；数据可见范围由角色等级与数据范围决定，调整角色授权请前往「角色与权限」。
 * 内置权限编码不可删除或改编码，删除权限点会连带移除已分配给角色的授权。
 */
import { api } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { confirmDialog, errorText, esc, on, openModal, qs } from '../ui/dom'
import { displayName } from '../ui/labels'
import type { ModelSchema, PageResult, Role, RolePermissionsResult, RowData } from '../types/models'

const STYLE = `<style>
.pp-page { display: grid; gap: 14px; }
.pp-card { padding: 16px 18px; min-width: 0; }
.pp-filters { margin-top: 14px; }
.pp-list { display: grid; gap: 10px; margin-top: 12px; }
.pp-item { display: grid; grid-template-columns: 1fr auto; gap: 6px 14px; padding: 12px 14px; border: 1px solid var(--border); border-radius: 10px; background: var(--panel-2); }
.pp-item-head { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
.pp-item-title { font-weight: 700; }
.pp-desc { margin-top: 4px; line-height: 1.6; }
.pp-meta { margin-top: 6px; display: flex; flex-wrap: wrap; gap: 6px 12px; align-items: center; }
.pp-roles { display: flex; flex-wrap: wrap; gap: 6px; }
.pp-item-actions { display: flex; gap: 6px; align-items: flex-start; }
.pp-form { display: grid; gap: 12px; }
.pp-field { display: grid; gap: 5px; }
.pp-field > span { color: var(--muted); font-size: 13px; }
.pp-form-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px 16px; }
.pp-full { grid-column: 1 / -1; }
.pp-guide { padding: 10px 12px; border-radius: 8px; background: var(--panel-2); border: 1px solid var(--border); font-size: 12.5px; line-height: 1.7; color: var(--muted); }
.pp-guide b { color: var(--text); }
.pp-guide ul { margin: 6px 0 0; padding-left: 18px; }
.pp-guide li + li { margin-top: 4px; }
@media (max-width: 580px) { .pp-form-grid { grid-template-columns: 1fr; } }
</style>`

/** 内置权限点的业务化用途说明，不展示实现技术名词。 */
const DESCRIPTIONS: Record<string, string> = {
  'system:user:manage': '管理员工账号、头像与登录密码',
  'system:role:manage': '管理角色与权限分配',
  'system:audit:view': '查看操作审计记录',
  'system:setting:manage': '调整站点名称、图像与运行日志设置',
  'system:audit:delete': '删除操作审计记录',
  'ai:use': '使用智能助手对话与已开放的操作能力',
  'ai:manage': '管理智能助手的模型、外部服务与操作手册配置'
}

/** 系统默认权限编码，与服务端默认权限定义保持一致；这些权限不允许删除或改编码。 */
const BUILTIN_CODES = new Set([
  'system:user:manage',
  'system:role:manage',
  'system:audit:view',
  'system:setting:manage',
  'system:audit:delete',
  'ai:use',
  'ai:manage'
])

/** 界面业务化名称到契约名称的反向映射，编辑保存时还原原始名称。 */
const REVERSE_NAMES: Record<string, string> = {
  '管理外部服务与操作手册': '管理 MCP 与 Skill',
  '外部服务连接': 'MCP 服务',
  '外部服务': 'MCP',
  '操作手册': 'Skill'
}

interface Point {
  id: string
  code: string
  name: string
  rawName: string
  group: string
  sort: number
  remark: string
  description: string
  builtin: boolean
}

/** 安全读取行数据字符串字段，null/undefined 转空串避免出现 'null' 文本。 */
function fieldText(row: RowData, key: string): string {
  const value = row[key]
  return value === undefined || value === null ? '' : String(value)
}

/** 权限点配置页渲染入口，返回离开页面时的清理函数。 */
/**
 * 渲染权限点列表与筛选工具栏，支持关键词搜索、分组过滤及增删改。
 * 操作按钮由 schema.permissions 决定；销毁时解绑事件并关闭弹层。
 */
export default function render(root: HTMLElement): () => void {
  let disposed = false
  let points: Point[] = []
  let roles: Role[] = []
  let rolePerms = new Map<string, Set<string>>()
  let canCreate = false
  let canEdit = false
  let canDelete = false
  let keyword = ''
  let groupFilter = ''
  let closeModal: (() => void) | null = null
  const cleanups: Array<() => void> = []

  // ---- 状态与页面骨架 ----
  root.innerHTML = `${STYLE}
<div class="pp-page">
  <section class="card pp-card">
    <div class="row wrap">
      <div>
        <h3>权限点配置</h3>
        <p class="muted small">权限点控制功能入口，分组用于「角色与权限」矩阵分栏；数据可见范围由角色等级与数据范围决定。调整角色授权请前往 <a href="#/permissions">角色与权限</a>。</p>
      </div>
      <span class="grow"></span>
      <button class="btn" type="button" data-action="refresh">刷新</button>
      <button class="btn primary" type="button" data-action="create" hidden>新增权限点</button>
    </div>
    <div class="row wrap pp-filters">
      <input class="input" style="min-width:240px" data-kw placeholder="搜索编码、名称或用途（回车执行）" />
      <select class="input" data-group style="max-width:180px"><option value="">全部分组</option></select>
      <button class="btn" type="button" data-action="search">查询</button>
      <button class="btn ghost" type="button" data-action="reset">重置</button>
      <span class="grow"></span>
      <span class="muted small" data-summary></span>
    </div>
  </section>
  <div data-groups></div>
</div>`

  const kwInput = qs<HTMLInputElement>(root, '[data-kw]')
  const groupSelect = qs<HTMLSelectElement>(root, '[data-group]')
  const summary = qs<HTMLElement>(root, '[data-summary]')
  const groupsBox = qs<HTMLElement>(root, '[data-groups]')
  const createBtn = qs<HTMLButtonElement>(root, '[data-action="create"]')

  // ---- 工具栏与分组列表渲染 ----
  /** 按当前权限显隐新增按钮，重建分组下拉并尽量保留已选分组。 */
  function renderToolbar(): void {
    createBtn.hidden = !canCreate
    const current = groupSelect.value
    const groups = [...new Set(points.map((item) => item.group))].sort((a, b) => a.localeCompare(b))
    groupSelect.innerHTML = '<option value="">全部分组</option>'
      + groups.map((item) => `<option value="${esc(item)}">${esc(item)}</option>`).join('')
    groupSelect.value = groups.includes(current) ? current : (groupFilter && groups.includes(groupFilter) ? groupFilter : '')
    groupFilter = groupSelect.value
  }

  /** 按关键词与分组过滤权限点，按分组渲染用途、已授权角色标签及操作按钮。 */
  function renderGroups(): void {
    const needle = keyword.trim().toLowerCase()
    const visible = points.filter((item) => {
      if (groupFilter && item.group !== groupFilter) return false
      if (!needle) return true
      return [item.code, item.name, item.description, item.remark]
        .some((text) => text.toLowerCase().includes(needle))
    })
    summary.textContent = `共 ${visible.length} 项${visible.length !== points.length ? ` / 全部 ${points.length} 项` : ''}`
    if (!visible.length) {
      groupsBox.innerHTML = '<section class="card pp-card"><p class="muted small">没有符合条件的权限点。</p></section>'
      return
    }
    const byGroup = new Map<string, Point[]>()
    for (const item of visible) {
      const list = byGroup.get(item.group) || []
      list.push(item)
      byGroup.set(item.group, list)
    }
    groupsBox.innerHTML = [...byGroup.entries()].map(([group, list]) => {
      const rows = list.map((item) => {
        const granted = roles.filter((role) => (rolePerms.get(role.id) || new Set()).has(item.id))
        const roleTags = granted.length
          ? granted.map((role) => `<span class="badge">${esc(role.name)}</span>`).join('')
          : '<span class="badge grey">未分配角色</span>'
        const actions = [
          canEdit ? `<button class="btn sm" type="button" data-edit="${esc(item.id)}">编辑</button>` : '',
          canDelete && !item.builtin ? `<button class="btn sm danger" type="button" data-delete="${esc(item.id)}">删除</button>` : ''
        ].join('')
        return `<div class="pp-item">
          <div>
            <div class="pp-item-head"><span class="pp-item-title">${esc(item.name)}</span>${item.builtin ? '<span class="badge grey">系统默认</span>' : ''}<span class="mono muted small">${esc(item.code)}</span></div>
            <div class="muted small pp-desc">${esc(item.description)}</div>
            <div class="pp-meta">
              <span class="pp-roles">${roleTags}</span>
              <span class="muted small">排序 ${esc(item.sort)}</span>
              ${item.remark ? `<span class="muted small">备注 · ${esc(item.remark)}</span>` : ''}
            </div>
          </div>
          <div class="pp-item-actions">${actions}</div>
        </div>`
      }).join('')
      return `<section class="card pp-card">
        <div class="row"><h3>${esc(group)}</h3><span class="badge grey">${list.length} 项</span></div>
        <div class="pp-list">${rows}</div>
      </section>`
    }).join('')
  }

  // ---- 新增与编辑表单 ----
  /** 打开新增或编辑弹层；编辑时编码只读，保存时把业务化名称还原为原始契约名称。 */
  function openForm(row: Point | null): void {
    if (closeModal) closeModal()
    const isEdit = Boolean(row)
    const knownGroups = [...new Set([...points.map((item) => item.group), '系统管理', '智能助手', '业务数据'])]
    // ---- 填写指引与表单 HTML ----
    const body = `<div class="pp-guide">
      <b>填写指引</b>
      <ul>
        <li>编码按「模块:对象:动作」组织，仅用小写字母、数字和冒号，例如 <span class="mono">system:user:manage</span>、<span class="mono">ai:use</span>；创建后不可修改。</li>
        <li>分组决定「角色与权限」矩阵的分栏，排序决定栏内显示顺序；可从下方建议中选取或输入新分组。</li>
        <li>权限点定义功能入口。要调整角色能使用哪些功能，请到「角色与权限」勾选；新增权限点需由系统功能引用后才会生效。</li>
      </ul>
    </div>
    <form class="pp-form" data-pp-form style="margin-top:14px">
      <datalist id="pp-group-options">${knownGroups.map((item) => `<option value="${esc(item)}"></option>`).join('')}</datalist>
      <div class="pp-form-grid">
        <label class="pp-field"><span>编码</span>
          <input class="input" name="code" required maxlength="64" value="${esc(row?.code || '')}" ${isEdit ? 'readonly' : ''} placeholder="如 system:user:manage" />
          <span class="muted small" data-code-hint></span>
        </label>
        <label class="pp-field"><span>名称</span>
          <input class="input" name="name" required maxlength="64" value="${esc(row?.name || '')}" placeholder="如 管理业务数据" />
        </label>
        <label class="pp-field"><span>分组</span>
          <input class="input" name="groupName" list="pp-group-options" maxlength="64" value="${esc(row?.group === '其它' ? '' : row?.group || '')}" placeholder="选择或输入分组" />
        </label>
        <label class="pp-field"><span>排序</span>
          <input class="input" name="sortNo" type="number" value="${esc(row ? row.sort : points.length + 1)}" />
        </label>
        <label class="pp-field pp-full"><span>备注</span>
          <input class="input" name="remark" maxlength="255" value="${esc(row?.remark || '')}" placeholder="补充说明，可选" />
        </label>
      </div>
    </form>`
    const footer = `<button class="btn" type="button" data-cancel>取消</button>
      <button class="btn primary" type="button" data-save>保存</button>`
    closeModal = openModal(isEdit ? '编辑权限点' : '新增权限点', body, footer, (mask, close) => {
      // ---- 编码提示与保存事件 ----
      const codeInput = qs<HTMLInputElement>(mask, '[data-pp-form] [name="code"]')
      const codeHint = qs<HTMLElement>(mask, '[data-code-hint]')
      // 按「模块:对象:动作」格式实时校验编码并提示，编辑态提示编码不可修改。
      const updateCodeHint = (): void => {
        const value = codeInput.value.trim()
        if (isEdit) {
          codeHint.textContent = '已创建的编码不可修改'
        } else if (!value) {
          codeHint.textContent = '按「模块:对象:动作」命名'
        } else {
          codeHint.textContent = /^[a-z0-9]+(:[a-z0-9]+)+$/.test(value)
            ? '格式正确'
            : '格式应为 模块:对象:动作，如 system:user:manage'
        }
      }
      updateCodeHint()
      codeInput.addEventListener('input', updateCodeHint)
      qs<HTMLButtonElement>(mask, '[data-cancel]').addEventListener('click', close)
      // 保存前校验编码与名称非空、新建编码格式；成功后关闭弹层并重新加载列表。
      qs<HTMLButtonElement>(mask, '[data-save]').addEventListener('click', async () => {
        const form = qs<HTMLFormElement>(mask, '[data-pp-form]')
        const data = new FormData(form)
        const code = String(data.get('code') || '').trim()
        const rawName = String(data.get('name') || '').trim()
        if (!code || !rawName) {
          toastError(new Error('编码与名称不能为空'))
          return
        }
        if (!isEdit && !/^[a-z0-9]+(:[a-z0-9]+)+$/.test(code)) {
          toastError(new Error('编码需使用小写字母、数字与冒号，如 system:user:manage'))
          return
        }
        const payload = {
          code,
          name: REVERSE_NAMES[rawName] ?? rawName,
          groupName: String(data.get('groupName') || '').trim(),
          sortNo: Number(data.get('sortNo')) || 0,
          remark: String(data.get('remark') || '').trim()
        }
        const saveBtn = qs<HTMLButtonElement>(mask, '[data-save]')
        saveBtn.disabled = true
        try {
          if (row) await api(`/models/permission/${encodeURIComponent(row.id)}`, { method: 'PUT', body: payload })
          else await api('/models/permission', { method: 'POST', body: payload })
          close()
          closeModal = null
          toastSuccess(isEdit ? '已保存' : '已新增')
          await load()
        } catch (error) {
          toastError(error)
          saveBtn.disabled = false
        }
      })
    })
  }

  // ---- 数据加载 ----
  /** 并行拉取 schema、权限点列表与角色列表，再逐角色读取授权；按分组与排序号整理展示。 */
  async function load(): Promise<void> {
    try {
      const [schema, page, roleList] = await Promise.all([
        api<ModelSchema>('/models/permission/schema'),
        api<PageResult<RowData>>('/models/permission', { params: { page: 1, size: 200 } }),
        api<Role[]>('/roles')
      ])
      const grants = await Promise.all(roleList.map(async (role) => {
        const result = await api<RolePermissionsResult>(`/roles/${encodeURIComponent(role.id)}/permissions`)
          .catch(() => ({ permissionIds: [] as string[] }))
        return [role.id, new Set(result.permissionIds || [])] as const
      }))
      if (disposed) return
      canCreate = Boolean(schema.permissions?.create)
      canEdit = Boolean(schema.permissions?.edit)
      canDelete = Boolean(schema.permissions?.delete)
      roles = roleList
      rolePerms = new Map(grants)
      points = page.rows.map((row) => {
        const id = fieldText(row, 'id')
        const code = fieldText(row, 'code')
        const rawName = fieldText(row, 'name')
        const remark = fieldText(row, 'remark')
        return {
          id,
          code,
          name: displayName(rawName),
          rawName,
          group: fieldText(row, 'groupName') || '其它',
          sort: Number(fieldText(row, 'sortNo')) || 0,
          remark,
          description: DESCRIPTIONS[code] || remark || '自定义功能入口',
          builtin: BUILTIN_CODES.has(code)
        }
      }).sort((a, b) => a.group.localeCompare(b.group) || a.sort - b.sort || a.code.localeCompare(b.code))
      renderToolbar()
      renderGroups()
    } catch (error) {
      if (disposed) return
      groupsBox.innerHTML = `<section class="card pp-card"><p class="muted">${esc(errorText(error))}</p></section>`
    }
  }

  // ---- 事件绑定与清理 ----
  // 点击委托处理刷新、新增、查询、重置、编辑及二次确认删除。
  cleanups.push(on(root, 'click', (event) => {
    const target = event.target
    if (!(target instanceof Element)) return
    const action = target.closest<HTMLElement>('[data-action]')?.dataset.action
    if (action === 'refresh') {
      void load()
      return
    }
    if (action === 'create') {
      openForm(null)
      return
    }
    if (action === 'search') {
      keyword = kwInput.value
      renderGroups()
      return
    }
    if (action === 'reset') {
      keyword = ''
      groupFilter = ''
      kwInput.value = ''
      groupSelect.value = ''
      renderGroups()
      return
    }
    const editId = target.closest<HTMLElement>('[data-edit]')?.dataset.edit
    if (editId) {
      const row = points.find((item) => item.id === editId)
      if (row) openForm(row)
      return
    }
    const deleteId = target.closest<HTMLElement>('[data-delete]')?.dataset.delete
    if (deleteId) {
      const row = points.find((item) => item.id === deleteId)
      if (!row) return
      void confirmDialog(`确定删除权限点「${row.name}」？已分配给角色的授权也会一并移除。`).then(async (ok) => {
        if (!ok || disposed) return
        try {
          await api(`/models/permission/${encodeURIComponent(row.id)}`, { method: 'DELETE' })
          toastSuccess('已删除')
          await load()
        } catch (error) {
          toastError(error)
        }
      })
    }
  }))

  // 关键词框按 Enter 应用搜索。
  cleanups.push(on(kwInput, 'keydown', (event) => {
    if (event.key === 'Enter') {
      keyword = kwInput.value
      renderGroups()
    }
  }))
  // 切换分组过滤时立即重绘列表。
  cleanups.push(on(groupSelect, 'change', () => {
    groupFilter = groupSelect.value
    renderGroups()
  }))

  void load()
  return () => {
    disposed = true
    closeModal?.()
    for (const cleanup of cleanups) cleanup()
  }
}
