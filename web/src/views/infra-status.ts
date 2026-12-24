/** 运行支撑状态（/#/infra-status）：查看缓存、后台任务与运行配置，可手动刷新；异常时提示检查配置文件。 */
import { api } from '../api/http'
import { esc, errorText, on, qs } from '../ui/dom'

const STYLE = `<style>
.is-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(260px, 1fr)); gap: 16px; }
.is-card { border: 1px solid var(--border); border-radius: 10px; padding: 16px; background: var(--card); }
.is-card h2 { margin: 0 0 10px; font-size: 15px; }
.is-row { display: flex; justify-content: space-between; gap: 12px; padding: 6px 0; border-bottom: 1px solid var(--border); font-size: 13px; }
.is-row:last-child { border-bottom: none; }
.is-label { color: var(--muted); }
.is-pill { display: inline-block; padding: 2px 8px; border-radius: 10px; font-size: 12px; background: var(--soft); }
.is-ok { background: var(--soft); color: var(--text); }
.is-warn { background: var(--warn-soft, #fff3cd); color: #8a5a00; }
.is-note { padding: 10px 12px; border-radius: 8px; background: var(--soft); color: var(--muted); font-size: 13px; line-height: 1.6; margin: 14px 0; }
</style>`

/** 单个支撑组件的运行状态：启用方式、后端实现、就绪情况与说明。 */
interface ComponentStatus {
  enabled: boolean
  backend: string
  ready: boolean
  detail: string
}

/** /admin/infra/status 响应结构，包含缓存、后台任务、数据库模式与运行配置。 */
interface InfraStatus {
  cache: ComponentStatus
  bus: ComponentStatus
  database: { dialect: string; mode: string }
  vueShell: { enabled: boolean; available: boolean }
  config: {
    mockVerify: boolean
    paymentMode: string
    smsEnabled: boolean
    auditEnabled: boolean
    aiAvailable: boolean
  }
}

/** 渲染状态标签；ok=false 时使用警告色以突出连接异常。 */
function pill(text: string, ok: boolean): string {
  return `<span class="is-pill ${ok ? 'is-ok' : 'is-warn'}">${esc(text)}</span>`
}

/** 渲染单个组件卡片，分别展示启用状态与实时运行状态。 */
function componentCard(title: string, item: ComponentStatus): string {
  return `<section class="is-card">
    <h2>${esc(title)}</h2>
    <div class="is-row"><span class="is-label">当前方式</span><span>${esc(item.backend)}</span></div>
    <div class="is-row"><span class="is-label">启用状态</span><span>${pill(item.enabled ? '已启用' : '未启用', true)}</span></div>
    <div class="is-row"><span class="is-label">运行状态</span><span>${pill(item.ready ? '运行正常' : '连接异常', item.ready)}</span></div>
    <div class="is-row"><span class="is-label">说明</span><span>${esc(item.detail)}</span></div>
  </section>`
}

/** 渲染状态页并绑定刷新按钮；离开页面时置 disposed，忽略迟到的异步响应。 */
export default function render(root: HTMLElement): () => void {
  let disposed = false
  root.innerHTML = `${STYLE}
    <div class="page-title">
      <h1>运行支撑状态</h1>
      <button class="btn ghost" type="button" data-refresh>刷新</button>
    </div>
    <div class="is-note">本地运行无需额外组件，调整设置后重启服务即可生效。</div>
    <div data-body>加载中…</div>`

  const body = qs<HTMLElement>(root, '[data-body]')
  const refresh = qs<HTMLButtonElement>(root, '[data-refresh]')

  /** 拉取 /admin/infra/status 并渲染卡片；请求期间禁用刷新按钮，失败显示可读错误。 */
  async function load(): Promise<void> {
    refresh.disabled = true
    try {
      const data = await api<InfraStatus>('/admin/infra/status')
      if (disposed) return
      const paymentLabel = data.config.paymentMode === 'MOCK' ? '本地模拟'
        : data.config.paymentMode === 'WECHAT' ? '微信支付' : '支付宝'
      body.innerHTML = `<div class="is-grid">
        ${componentCard('数据加速', data.cache)}
        ${componentCard('后台任务', data.bus)}
        <section class="is-card">
          <h2>运行设置</h2>
          <div class="is-row"><span class="is-label">运行方式</span><span>${esc(data.database.mode)}</span></div>
          <div class="is-row"><span class="is-label">页面示例</span><span>${pill(data.vueShell.enabled ? '已开启' : '未开启', data.vueShell.available || !data.vueShell.enabled)}</span></div>
          <div class="is-row"><span class="is-label">验证码</span><span>${data.config.mockVerify ? '本地模拟' : '真实通道'}</span></div>
          <div class="is-row"><span class="is-label">支付方式</span><span>${esc(paymentLabel)}</span></div>
          <div class="is-row"><span class="is-label">短信通知</span><span>${data.config.smsEnabled ? '已启用' : '未启用'}</span></div>
          <div class="is-row"><span class="is-label">操作记录</span><span>${data.config.auditEnabled ? '已启用' : '未启用'}</span></div>
          <div class="is-row"><span class="is-label">智能助手</span><span>${data.config.aiAvailable ? '已启用' : '未启用'}</span></div>
        </section>
      </div>`
    } catch (error) {
      if (!disposed) body.textContent = errorText(error)
    } finally {
      refresh.disabled = false
    }
  }

  // 点击刷新重新拉取；返回清理函数仅标记 disposed，避免写入已销毁的 DOM。
  on(refresh, 'click', () => { void load() })
  void load()
  return () => { disposed = true }
}
