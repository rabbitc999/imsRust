/** 学生端服务购买与模拟支付页（#/pay）：加载可购商品与本人论文编号 bizRefId，下单后获取二维码并按 2.5 秒轮询订单状态；进入已支付/已关闭等终态时停止轮询，离开页面时释放定时器与 blob URL。 */
import { api, apiBlob, asRecord, pick, str, toList } from '../api/http'
import { normalizeOrder, normalizeProduct, orderStatusLabel, type OrderItem, type ProductItem } from '../models'
import { errorText, esc, qs, toast } from '../ui/dom'

/** 渲染商品与订单区域；同一时刻只允许存在一笔活跃订单，防止重复下单与二维码资源泄漏。 */
export default function render(root: HTMLElement): () => void {
  // 页面骨架与当前订单、轮询、二维码资源状态。
  root.innerHTML = `<div class="page-title"><h1>服务购买</h1><span class="muted small">模拟支付流程</span></div>
    <div class="product-grid" data-products><div class="empty">加载中…</div></div>
    <div class="card panel" data-order-area style="margin-top:16px;display:none"></div>`

  let products: ProductItem[] = []
  let bizRefId = ''
  let activeOrder: OrderItem | null = null
  let pollTimer: number | undefined
  let qrObjectUrl = ''

  // ---- 轮询与二维码资源清理 ----
  /** 停止订单状态轮询定时器，终态或重置订单时调用。 */
  function stopPolling(): void {
    if (pollTimer !== undefined) {
      window.clearInterval(pollTimer)
      pollTimer = undefined
    }
  }

  /** 释放二维码图片的 blob URL，避免切换订单或离开页面时内存泄漏。 */
  function clearQr(): void {
    if (qrObjectUrl) {
      URL.revokeObjectURL(qrObjectUrl)
      qrObjectUrl = ''
    }
  }

  /** 同时停止轮询、释放二维码、清空活跃订单并隐藏订单区域。 */
  function resetOrder(): void {
    stopPolling()
    clearQr()
    activeOrder = null
    const area = qs<HTMLElement>(root, '[data-order-area]')
    area.style.display = 'none'
    area.innerHTML = ''
  }

  // ---- 商品与订单绘制 ----
  /** 渲染可购买服务卡片及购买按钮，无商品时显示空态。 */
  function drawProducts(): void {
    qs<HTMLElement>(root, '[data-products]').innerHTML = products.length
      ? products.map((product) => `<div class="card product-card">
          <h3>${esc(product.name)}</h3>
          <p class="muted small">${esc(product.description || '论文过程相关服务')}</p>
          <div class="price">${esc(product.price)} <span class="small muted">${esc(product.unit)}</span></div>
          <button class="btn primary" type="button" data-buy="${esc(product.code)}">购买</button>
        </div>`).join('')
      : '<div class="empty">暂无可购买的服务项目</div>'
  }

  /** 展示订单信息、状态标记与二维码占位，绑定刷新状态和返回列表按钮并异步加载二维码。 */
  function drawOrder(order: OrderItem): void {
    const area = qs<HTMLElement>(root, '[data-order-area]')
    const status = orderStatusLabel(order.status)
    area.style.display = ''
    area.innerHTML = `<div class="panel-head">
        <div><h3>${esc(order.productName || '服务订单')}</h3>
          <div class="muted small">${order.orderNo ? '订单号：' + esc(order.orderNo) : ''}${order.amount ? ' · 金额：' + esc(order.amount) : ''}</div></div>
        <span class="badge ${esc(status.tone)}" data-order-status>${esc(status.label)}</span>
      </div>
      <p class="small muted">请用手机扫码完成模拟支付，手机与电脑需在同一局域网。</p>
      <div class="split">
        <div class="qr-box" data-qr><span class="muted small">二维码加载中…</span></div>
        <div>
          <div class="kv-grid">
            <div><div class="muted small">服务</div><div>${esc(order.productName || order.productCode || '—')}</div></div>
            <div><div class="muted small">下单时间</div><div>${esc(order.createdAt || '—')}</div></div>
          </div>
          <div class="row" style="margin-top:14px">
            <button class="btn sm" type="button" data-refresh>刷新状态</button>
            <button class="btn ghost sm" type="button" data-new-order>返回服务列表</button>
          </div>
        </div>
      </div>`
    qs<HTMLButtonElement>(area, '[data-refresh]').addEventListener('click', () => { void refreshStatus() })
    qs<HTMLButtonElement>(area, '[data-new-order]').addEventListener('click', resetOrder)
    void loadQr(order.id)
  }

  // ---- 二维码加载 ----
  /** 以 image/svg+xml 请求支付二维码并转成 blob URL 显示；加载前检查二维码容器是否仍在文档中，避免竞态写入已卸载节点。 */
  async function loadQr(orderId: string): Promise<void> {
    const holder = root.querySelector<HTMLElement>('[data-qr]')
    if (!holder) return
    try {
      const blob = await apiBlob(`/student/pay/orders/${encodeURIComponent(orderId)}/qrcode`, { accept: 'image/svg+xml' })
      if (!root.querySelector('[data-qr]')) return
      clearQr()
      qrObjectUrl = URL.createObjectURL(blob)
      holder.innerHTML = ''
      const img = document.createElement('img')
      img.alt = '支付二维码'
      img.src = qrObjectUrl
      holder.appendChild(img)
    } catch (error) {
      holder.innerHTML = `<span class="small danger-text">${esc(errorText(error))}</span>`
    }
  }

  // ---- 订单状态轮询 ----
  /** 查询当前订单状态与支付时间并局部更新标记；进入终态后停止轮询并提示支付完成或订单关闭。 */
  async function refreshStatus(): Promise<void> {
    if (!activeOrder) return
    try {
      const payload = await api<unknown>(`/student/pay/orders/${encodeURIComponent(activeOrder.id)}/status`)
      const record = asRecord(payload)
      const nested = asRecord(record.order ?? record.data)
      const raw = asRecord(activeOrder)
      const next: OrderItem = normalizeOrder({
        ...raw,
        status: str(pick(record, 'status', 'payStatus', 'orderStatus') ?? pick(nested, 'status', 'payStatus', 'orderStatus'), activeOrder.status),
        paidAt: str(pick(record, 'paidAt', 'paid_at') ?? pick(nested, 'paidAt', 'paid_at'), str(raw.paidAt))
      })
      activeOrder = next
      const badge = root.querySelector<HTMLElement>('[data-order-status]')
      if (badge) {
        const label = orderStatusLabel(next.status)
        badge.className = `badge ${label.tone}`
        badge.textContent = label.label
      }
      if (labelDone(next.status)) {
        stopPolling()
        toast(next.status.toUpperCase().includes('PAID') || next.status.includes('已支付') ? '支付已完成' : '订单已关闭', 'success')
      }
    } catch (error) {
      toast(errorText(error), 'error')
    }
  }

  // ---- 终态判定 ----
  /** 判断订单是否已支付或关闭/取消/过期/失败，命中后不再轮询状态。 */
  function labelDone(status: string): boolean {
    const upper = status.toUpperCase()
    return ['PAID', 'SUCCESS', 'COMPLETED', 'CANCELLED', 'CLOSED', 'EXPIRED', 'FAILED'].includes(upper)
      || status.includes('已支付') || status.includes('已关闭')
  }

  // ---- 下单与轮询启动 ----
  /** 已有活跃订单时直接忽略重复购买；下单成功后重置旧订单、展示二维码，仅在非终态时启动 2.5 秒轮询。 */
  async function buy(code: string): Promise<void> {
    if (!code || activeOrder) return
    const button = Array.from(root.querySelectorAll<HTMLButtonElement>('[data-buy]'))
      .find((item) => item.dataset.buy === code)
    if (button) button.disabled = true
    try {
      const payload = await api<unknown>('/student/pay/orders', {
        method: 'POST',
        body: { productCode: code, bizRefId }
      })
      const record = asRecord(payload)
      const nested = asRecord(record.order ?? record.data)
      const source = asRecord(payload)
      const order = normalizeOrder({
        ...source,
        ...nested,
        id: str(pick(record, 'id', 'orderId', 'order_id') ?? pick(nested, 'id', 'orderId', 'order_id')),
        productCode: code,
        productName: str(pick(record, 'productName', 'product_name', 'name') ?? pick(nested, 'productName', 'product_name', 'name'),
          products.find((item) => item.code === code)?.name || '')
      })
      if (!order.id) throw new Error('下单未返回订单编号，请重试')
      resetOrder()
      activeOrder = order
      drawOrder(order)
      if (!labelDone(order.status)) {
        pollTimer = window.setInterval(() => { void refreshStatus() }, 2500)
      }
    } catch (error) {
      toast(errorText(error), 'error')
    } finally {
      if (button) button.disabled = false
    }
  }

  // ---- 事件绑定与初始加载 ----
  qs<HTMLElement>(root, '[data-products]').addEventListener('click', (event) => {
    const button = (event.target as HTMLElement).closest<HTMLButtonElement>('[data-buy]')
    if (button) void buy(button.dataset.buy || '')
  })

  // 并行加载商品与本人论文编号，论文接口失败时 bizRefId 留空。
  void (async () => {
    try {
      const [productPayload, paperPayload] = await Promise.all([
        api<unknown>('/student/pay/products'),
        api<unknown>('/student/paper').catch(() => null)
      ])
      const paperRecord = asRecord(Array.isArray(paperPayload) ? paperPayload[0] : paperPayload)
      bizRefId = str(pick(paperRecord, 'id', 'paperId', 'paper_id'))
      products = toList<unknown>(productPayload).map(normalizeProduct)
      drawProducts()
    } catch (error) {
      qs<HTMLElement>(root, '[data-products]').innerHTML = `<div class="error-box">${esc(errorText(error))}</div>`
    }
  })()

  // 返回清理函数：离开页面时释放轮询与二维码资源。
  return () => { resetOrder() }
}
