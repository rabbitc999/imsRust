/** 工作台（/#/dashboard）：统计卡、工单报表、最近操作与快捷入口；报表筛选可同步到工单列表与 CSV 导出。 */
import { api, query } from '../api/http'
import { toastError } from '../api/toast'
import { can, auth } from '../store/auth'
import { features } from '../store/features'
import { downloadBlob, errorText, esc, qs } from '../ui/dom'
import type { QueryParams } from '../types/api'
import type { StatsData } from '../types/models'

const statusLabels: Record<string, string> = {
  OPEN: '待处理',
  PROCESSING: '处理中',
  RESOLVED: '已解决',
  CLOSED: '已关闭'
}

const actionLabels: Record<string, string> = {
  CREATE: '新增',
  UPDATE: '修改',
  DELETE: '删除',
  LOGIN: '登录'
}

/** 按本地小时数生成问候语，分界为 6/12/14/18 点。 */
function greeting(): string {
  const hour = new Date().getHours()
  if (hour < 6) return '夜深了'
  if (hour < 12) return '早上好'
  if (hour < 14) return '中午好'
  if (hour < 18) return '下午好'
  return '晚上好'
}

/** 将用户 dataScope 转为中文说明，未知值按「仅本人数据」处理。 */
function scopeText(): string {
  const scope = auth.user?.dataScope
  if (scope === 'ALL') return '全部数据'
  if (scope === 'DEPT') return '本部门数据'
  return '仅本人数据'
}

/**
 * 渲染工作台：统计卡跳 /m/:key，报表可按日期与部门筛选并导出 CSV，
 * 管理员额外看到最近操作与审计入口；智能助手入口受功能开关与 ai:use 权限控制。
 */
export default function render(root: HTMLElement): void {
  root.innerHTML = `<div class="hello">
    <div>
      <h2>${esc(greeting())}，${esc(auth.user?.name || '')}</h2>
      <p class="muted small">当前权限等级 ${esc(auth.user?.level ?? 0)} · 数据范围 ${esc(scopeText())}</p>
    </div>
    ${auth.user?.isAdmin ? '<a class="btn" href="#/permissions">权限矩阵</a>' : ''}
  </div><div data-dashboard><div class="empty">加载中…</div></div>`

  const holder = qs<HTMLElement>(root, '[data-dashboard]')
  let applied: QueryParams = {}
  let loadingReport = false
  let exporting = false

  /** 用统计数据渲染整块工作台并重新绑定筛选与导出事件；筛选成功后递归调用自身刷新。 */
  const draw = (data: StatsData): void => {
    const tickets = data.tickets || {}
    const entries = Object.entries(tickets).map(([key, value]) => [key, Number(value) || 0] as const)
    const max = Math.max(1, ...entries.map(([, value]) => value))
    const total = data.ticketTotal ?? entries.reduce((sum, [, value]) => sum + value, 0)
    const departments = data.ticketDepartments || {}

    // ---- 统计卡、工单条形图与筛选表单 HTML ----
    holder.innerHTML = `<div class="stat-grid">
      ${data.cards.map((card) => `<a class="card stat-card" href="#/m/${esc(card.key)}">
        <div class="row between"><span class="muted small">${esc(card.name)}</span><span class="arrow">→</span></div>
        <div class="value">${esc(card.count)}</div>
        <div class="muted small">可访问记录</div>
      </a>`).join('')}
    </div>
    <div class="dash-grid">
      <section class="card panel">
        <div class="panel-head"><h3>工单报表</h3><span class="muted small">共 ${esc(total)} 条</span></div>
        <form class="row wrap report-filters" data-report-form>
          <label>创建起日 <input class="input" type="date" name="from" value="${esc(applied.from || '')}" /></label>
          <label>创建止日 <input class="input" type="date" name="to" value="${esc(applied.to || '')}" /></label>
          <label>部门
            <select class="select" name="department">
              <option value="">全部可见部门</option>
              ${Object.entries(departments).map(([id, name]) => `<option value="${esc(id)}" ${applied.department === id ? 'selected' : ''}>${esc(name)}</option>`).join('')}
            </select>
          </label>
          <button class="btn sm primary" type="submit">筛选</button>
        </form>
        <p class="small" data-report-error></p>
        <div class="muted small" style="margin:12px 0">逾期 ${esc(data.overdueTickets ?? 0)} 条 · 截止日已过且仍待处理或处理中</div>
        ${total ? `<div class="bars">${entries.map(([key, value]) => `
          <div class="bar-line">
            <span class="bar-label">${esc(statusLabels[key] || key)}</span>
            <div class="bar-track"><div class="bar-fill st-${esc(key)}" style="width:${Math.round(value / max * 100)}%"></div></div>
            <span class="bar-value">${esc(value)}</span>
          </div>`).join('')}</div>` : '<div class="empty">没有可查看的工单</div>'}
        <div class="row wrap panel-foot">
          <a href="#/m/ticket${esc(query(applied))}">查看筛选明细 →</a>
          <button class="btn sm" type="button" data-export ${total ? '' : 'disabled'}>导出 CSV</button>
        </div>
      </section>
      <section class="card panel">
        <div class="panel-head"><h3>最近操作</h3><span class="muted small">仅管理员可见</span></div>
        ${data.recent.length ? `<ul class="audit-list">${data.recent.map((item) => `<li>
          <span class="badge grey">${esc(actionLabels[item.action] || item.action)}</span>
          <span class="grow"><b>${esc(item.model)}</b><span class="muted small"> · ${esc(item.detail)}</span></span>
          <span class="muted small">${esc(item.actor)} ${esc(item.time)}</span>
        </li>`).join('')}</ul>` : '<div class="empty">暂无记录或无权查看</div>'}
        ${auth.user?.isAdmin ? '<a href="#/m/auditLog" class="panel-foot">全部审计日志 →</a>' : ''}
      </section>
    </div>
    <div class="card quick">
      ${features.ai && can('ai:use') ? `<div class="quick-item">
        <div><b>用一句话维护数据</b><div class="muted small">智能助手可查询、新增、修改数据，删除前会向你确认。</div></div>
        <a href="#/ai" class="btn primary">打开助手</a>
      </div>` : ''}
      <div class="quick-item">
        <div><b>维护基础数据</b><div class="muted small">在列表中查看与编辑信息，调整后页面同步更新。</div></div>
        <a href="#/m/employee" class="btn">查看员工数据</a>
      </div>
    </div>`

    // ---- 报表筛选与 CSV 导出事件 ----
    const form = qs<HTMLFormElement>(holder, '[data-report-form]')
    const reportError = qs<HTMLElement>(holder, '[data-report-error]')
    // 筛选提交时用 loadingReport 防重入，成功后更新 applied 并重绘；失败在局部和 toast 展示。
    form.addEventListener('submit', async (event) => {
      event.preventDefault()
      if (loadingReport) return
      const data = new FormData(form)
      const params: QueryParams = {
        from: String(data.get('from') || ''),
        to: String(data.get('to') || ''),
        department: String(data.get('department') || '')
      }
      loadingReport = true
      reportError.textContent = ''
      try {
        const stats = await api<StatsData>('/stats', { params })
        applied = params
        draw(stats)
      } catch (error) {
        reportError.textContent = errorText(error)
        toastError(error)
      } finally {
        loadingReport = false
      }
    })

    // 按已应用的筛选条件下载工单 CSV；exporting 防重复导出，无数据时按钮禁用。
    qs<HTMLButtonElement>(holder, '[data-export]').addEventListener('click', async () => {
      if (exporting) return
      exporting = true
      reportError.textContent = ''
      try {
        const blob = await api('/stats/tickets.csv', { params: applied, responseType: 'blob' })
        downloadBlob(blob, '工单报表.csv')
      } catch (error) {
        reportError.textContent = errorText(error)
        toastError(error)
      } finally {
        exporting = false
      }
    })
  }

  // 首次加载统计；失败时以错误框替换占位内容。
  void api<StatsData>('/stats').then(draw).catch((error) => {
    holder.innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
  })
}
