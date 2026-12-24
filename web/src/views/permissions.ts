/** 角色与权限（/#/permissions）：左侧角色列表、右侧按分组勾选权限点并整体保存；仅 system:role:manage 可新建/删除/保存，内置角色不可删。 */
import { api } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { can } from '../store/auth'
import { esc, on, openModal, qs } from '../ui/dom'
import { displayName } from '../ui/labels'
import type { DataScope, Permission, Role, RolePermissionsResult } from '../types/models'

const STYLE = `<style>
.pv-layout { display: grid; grid-template-columns: 260px 1fr; gap: 14px; align-items: start; }
.pv-roles { padding: 14px; position: sticky; top: 80px; }
.pv-roles-head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
.pv-role-item { display: block; width: 100%; text-align: left; padding: 10px; border-radius: 10px; border: 1px solid transparent; background: transparent; cursor: pointer; margin-bottom: 4px; color: var(--text); }
.pv-role-item:hover { background: var(--panel-2); }
.pv-role-item.on { background: var(--primary-weak); border-color: var(--primary); }
.pv-role-line { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
.pv-role-name { font-weight: 600; }
.pv-tip { margin: 12px 4px 0; line-height: 1.7; }
.pv-matrix { padding: 16px 18px; }
.pv-matrix-head { display: flex; justify-content: space-between; gap: 16px; align-items: flex-start; margin-bottom: 10px; }
.pv-group { border-top: 1px solid var(--border); padding-top: 12px; margin-top: 12px; }
.pv-group-head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
.pv-check-line { display: inline-flex; align-items: center; gap: 8px; cursor: pointer; }
.pv-perm-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 260px), 1fr)); gap: 8px; }
.pv-perm-item { display: flex; align-items: flex-start; gap: 8px; padding: 8px 10px; border: 1px solid var(--border); border-radius: 10px; cursor: pointer; background: var(--panel-2); }
.pv-perm-item > span { display: flex; flex-direction: column; }
.pv-modal { max-width: 440px; }
@media (max-width: 860px) { .pv-layout { grid-template-columns: 1fr; } .pv-roles { position: static; } }
</style>`

const scopeLabels: Record<DataScope, string> = { ALL: '全部数据', DEPT: '本部门', SELF: '仅本人' }

/** 将角色等级映射为中文名，4 及以上统一显示超级管理员。 */
function levelLabel(level: number): string {
  if (level >= 4) return '超级管理员'
  if (level === 3) return '管理员'
  if (level === 2) return '主管'
  if (level === 1) return '员工'
  return '受限'
}

/**
 * 渲染角色权限矩阵：切换角色拉取其已授权权限点，支持按分组全选或单项勾选并整体 PUT 保存。
 * 新建/删除角色通过弹层完成；销毁时解绑事件并关闭弹层，通过 disposed 忽略迟到响应。
 */
export default function render(root: HTMLElement, _params: Record<string, string>, _query: URLSearchParams): () => void {
  let disposed = false
  let saving = false
  let roles: Role[] = []
  const permissions: Permission[] = []
  const groups: Array<{ name: string; items: Permission[] }> = []
  let selectedId: string | null = null
  let checked = new Set<string>()
  let closeModal: (() => void) | null = null
  const cleanups: Array<() => void> = []

  const canManage = can('system:role:manage')
  const selected = (): Role | null => roles.find((role) => role.id === selectedId) || null

  // ---- 状态与页面骨架 ----
  root.innerHTML = `${STYLE}
    <div class="page-title"><h1>角色与权限</h1></div>
    <div class="pv-layout">
      <div class="card pv-roles">
        <div class="pv-roles-head"><h3>角色</h3>${canManage ? '<button class="btn sm primary" type="button" data-create>新建</button>' : ''}</div>
        <div data-role-list><p class="muted small">加载中…</p></div>
      </div>
      <div class="card pv-matrix">
        <div class="pv-matrix-head">
          <div>
            <h3 data-matrix-title>选择角色</h3>
            <p class="muted small">勾选该角色可用的功能权限点。超级管理员无需勾选即拥有一切。</p>
          </div>
          <div class="row">
            <button class="btn danger" type="button" data-delete hidden>删除角色</button>
            <button class="btn primary" type="button" data-save disabled>保存权限</button>
          </div>
        </div>
        <div data-matrix-body></div>
        ${canManage ? '' : '<p class="muted small pv-tip">当前账号没有角色管理权限，只能查看矩阵，不能保存。</p>'}
      </div>
    </div>`

  const roleList = qs<HTMLElement>(root, '[data-role-list]')
  const matrixTitle = qs<HTMLElement>(root, '[data-matrix-title]')
  const matrixBody = qs<HTMLElement>(root, '[data-matrix-body]')
  const saveBtn = qs<HTMLButtonElement>(root, '[data-save]')
  const deleteBtn = qs<HTMLButtonElement>(root, '[data-delete]')

  // ---- 角色列表与权限矩阵渲染 ----
  /** 渲染左侧角色列表及当前选中态，并同步删除/保存按钮的可用性。 */
  function renderRoles(): void {
    roleList.innerHTML = roles.map((role) => `<button class="pv-role-item ${role.id === selectedId ? 'on' : ''}" type="button" data-role-id="${esc(role.id)}">
      <div class="pv-role-line"><span class="pv-role-name">${esc(role.name)}</span><span class="badge grey">${esc(levelLabel(role.level))}</span></div>
      <div class="muted small">${esc(role.code)} · ${esc(scopeLabels[role.dataScope] || role.dataScope)}${role.builtin ? ' · 内置' : ''}</div>
    </button>`).join('') || '<p class="muted small">暂无角色</p>'
    const current = selected()
    matrixTitle.textContent = current ? current.name : '选择角色'
    deleteBtn.hidden = !canManage || !current || current.builtin
    saveBtn.disabled = !canManage || saving || !current
  }

  /** 按分组渲染权限点勾选框；分组标题勾选状态由组内项是否全选决定。 */
  function renderMatrix(): void {
    const all = groups.map((group) => {
      const allChecked = group.items.every((item) => checked.has(item.id))
      const itemsHtml = group.items.map((item) => `<label class="pv-perm-item">
        <input type="checkbox" data-perm-id="${esc(item.id)}" ${checked.has(item.id) ? 'checked' : ''} />
        <span><b>${esc(displayName(item.name))}</b><span class="mono muted small">${esc(item.code)}</span></span>
      </label>`).join('')
      return `<div class="pv-group">
        <div class="pv-group-head">
          <label class="pv-check-line"><input type="checkbox" data-group="${esc(group.name)}" ${allChecked ? 'checked' : ''} /><b>${esc(displayName(group.name))}</b></label>
          <span class="muted small">${group.items.length} 项</span>
        </div>
        <div class="pv-perm-grid">${itemsHtml}</div>
      </div>`
    }).join('')
    matrixBody.innerHTML = all || '<p class="empty">暂无权限点</p>'
  }

  /** 单项勾选变化后刷新各分组全选框状态，不重建整个矩阵。 */
  function syncGroupCheckboxes(): void {
    for (const input of matrixBody.querySelectorAll<HTMLInputElement>('[data-group]')) {
      const group = groups.find((item) => item.name === input.dataset.group)
      input.checked = !!group && group.items.every((item) => checked.has(item.id))
    }
  }

  // ---- 授权读取与角色重载 ----
  /** 拉取当前角色的已授权权限点并重绘矩阵；未选角色时清空勾选。 */
  async function loadChecked(): Promise<void> {
    if (!selectedId) {
      checked = new Set<string>()
      renderMatrix()
      return
    }
    const result = await api<RolePermissionsResult>(`/roles/${encodeURIComponent(selectedId)}/permissions`)
    if (disposed) return
    checked = new Set<string>(result.permissionIds || [])
    renderMatrix()
  }

  /** 重新拉取角色列表，优先保留 preferId 或原选中角色，否则选中首个，再加载其授权。 */
  async function reloadRoles(preferId?: string): Promise<void> {
    roles = await api<Role[]>('/roles')
    if (disposed) return
    if (preferId && roles.some((role) => role.id === preferId)) selectedId = preferId
    else if (!roles.some((role) => role.id === selectedId)) selectedId = roles[0]?.id || null
    renderRoles()
    await loadChecked()
  }

  // ---- 新建与删除角色弹层 ----
  /** 打开新建角色弹层，绑定取消与创建提交；重复打开先关闭旧弹层。 */
  function openCreateModal(): void {
    closeModal?.()
    closeModal = openModal(
      '新建角色',
      `<form data-create-form>
        <div class="field"><label>角色编码<span class="req">*</span></label><input class="input" name="code" maxlength="64" placeholder="例如 AUDITOR" required /></div>
        <div class="field"><label>角色名称</label><input class="input" name="name" maxlength="64" placeholder="例如 审计员" /></div>
        <div class="field"><label>等级</label><select class="select" name="level">
          <option value="0">0 · 受限</option><option value="1" selected>1 · 员工</option><option value="2">2 · 主管</option>
          <option value="3">3 · 管理员</option><option value="4">4 · 超级管理员</option>
        </select></div>
        <div class="field"><label>数据范围</label><select class="select" name="dataScope">
          <option value="SELF">仅本人</option><option value="DEPT">本部门</option><option value="ALL">全部数据</option>
        </select></div>
        <div class="field"><label>备注</label><input class="input" name="remark" maxlength="255" /></div>
      </form>`,
      `<button class="btn" type="button" data-cancel>取消</button><button class="btn primary" type="button" data-submit>创建</button>`,
      (modal, close) => {
        const finish = (): void => { close(); closeModal = null }
        cleanups.push(on(modal, 'click', (event) => {
          const target = event.target
          if (!(target instanceof Element)) return
          if (target.closest('[data-cancel]')) finish()
          if (target.closest('[data-submit]')) {
            void submitCreate(modal, finish)
          }
        }))
        cleanups.push(on(modal, 'submit', (event) => {
          event.preventDefault()
          void submitCreate(modal, finish)
        }))
      }
    )
  }

  /** 校验角色编码非空后 POST /roles，成功后关闭弹层并选中新角色；失败 toastError。 */
  async function submitCreate(modal: HTMLElement, finish: () => void): Promise<void> {
    const form = qs<HTMLFormElement>(modal, '[data-create-form]')
    const data = new FormData(form)
    const code = String(data.get('code') || '').trim()
    if (!code) {
      toastError(new Error('角色编码不能为空'))
      return
    }
    const name = String(data.get('name') || '').trim()
    const level = Number(data.get('level') || 1)
    const dataScope = String(data.get('dataScope') || 'SELF') as DataScope
    const remark = String(data.get('remark') || '').trim()
    try {
      const created = await api<{ id: string }>('/roles', {
        method: 'POST',
        body: { code, name, level, dataScope, remark }
      })
      if (disposed) return
      finish()
      toastSuccess('角色已创建')
      await reloadRoles(created.id)
    } catch (error) {
      toastError(error)
    }
  }

  /** 打开删除角色确认弹层；内置角色不允许删除，确认后 DELETE 并重载列表。 */
  function openDeleteModal(): void {
    const current = selected()
    if (!current || current.builtin) return
    closeModal?.()
    closeModal = openModal(
      '删除角色',
      `<p class="confirm-text">确定删除角色「${esc(current.name)}」？关联的权限与用户角色关系会一并移除。</p>`,
      `<button class="btn" type="button" data-cancel>取消</button><button class="btn danger" type="button" data-ok>删除</button>`,
      (modal, close) => {
        const finish = (): void => { close(); closeModal = null }
        cleanups.push(on(modal, 'click', (event) => {
          const target = event.target
          if (!(target instanceof Element)) return
          if (target.closest('[data-cancel]')) finish()
          if (target.closest('[data-ok]')) {
            void (async () => {
              try {
                await api(`/roles/${encodeURIComponent(current.id)}`, { method: 'DELETE' })
                if (disposed) return
                finish()
                toastSuccess('角色已删除')
                selectedId = null
                await reloadRoles()
              } catch (error) {
                toastError(error)
              }
            })()
          }
        }))
      }
    )
  }

  // ---- 保存权限与事件绑定 ----
  /** 将当前勾选的权限点 id 整体 PUT 到角色授权接口；saving 防重复提交。 */
  async function savePermissions(): Promise<void> {
    if (!selectedId || saving || !canManage) return
    saving = true
    saveBtn.disabled = true
    saveBtn.textContent = '保存中…'
    try {
      await api(`/roles/${encodeURIComponent(selectedId)}/permissions`, {
        method: 'PUT',
        body: { permissionIds: [...checked] }
      })
      if (disposed) return
      toastSuccess('权限已保存')
    } catch (error) {
      toastError(error)
    } finally {
      saving = false
      saveBtn.textContent = '保存权限'
      saveBtn.disabled = !canManage || !selected()
    }
  }

  // 点击委托处理角色切换、新建、删除与保存权限。
  cleanups.push(on(root, 'click', (event) => {
    const target = event.target
    if (!(target instanceof Element)) return
    const roleBtn = target.closest<HTMLElement>('[data-role-id]')
    if (roleBtn && roleBtn.dataset.roleId) {
      const id = roleBtn.dataset.roleId
      if (id === selectedId) return
      selectedId = id
      renderRoles()
      void loadChecked().catch(toastError)
      return
    }
    if (target.closest('[data-create]')) openCreateModal()
    if (target.closest('[data-delete]')) openDeleteModal()
    if (target.closest('[data-save]')) void savePermissions()
  }))

  // 分组全选批量增删组内权限点并重建矩阵；单项勾选仅更新 checked 与分组全选框。
  cleanups.push(on(root, 'change', (event) => {
    const target = event.target
    if (!(target instanceof HTMLInputElement)) return
    if (target.dataset.group) {
      const group = groups.find((item) => item.name === target.dataset.group)
      if (!group) return
      const ids = group.items.map((item) => item.id)
      if (target.checked) ids.forEach((id) => checked.add(id))
      else ids.forEach((id) => checked.delete(id))
      renderMatrix()
      return
    }
    if (target.dataset.permId) {
      if (target.checked) checked.add(target.dataset.permId)
      else checked.delete(target.dataset.permId)
      syncGroupCheckboxes()
    }
  }))

  // 初始化并行拉取角色与权限点，按 group 分组后选中首个角色并加载授权。
  void (async () => {
    try {
      const [roleData, permissionData] = await Promise.all([
        api<Role[]>('/roles'),
        api<Permission[]>('/permissions')
      ])
      if (disposed) return
      roles = roleData
      permissions.push(...permissionData)
      const map = new Map<string, Permission[]>()
      for (const permission of permissionData) {
        const name = permission.group || '其它'
        const list = map.get(name) || []
        list.push(permission)
        map.set(name, list)
      }
      groups.push(...[...map.entries()].map(([name, items]) => ({ name, items })))
      selectedId = roles[0]?.id || null
      renderRoles()
      await loadChecked()
    } catch (error) {
      if (!disposed) {
        matrixBody.innerHTML = `<div class="error-box">${esc(error instanceof Error ? error.message : '加载失败，请稍后重试')}</div>`
        toastError(error)
      }
    }
  })()

  return () => {
    disposed = true
    cleanups.forEach((dispose) => dispose())
    closeModal?.()
  }
}
