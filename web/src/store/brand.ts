/** 站点品牌信息（来自公开接口 /api/brand），失败时保持字符串目录中的默认站点名。 */
import { api } from '../api/http'
import { t } from './i18n'
import type { BrandData, BrandState } from '../types/models'

let serverSiteName: string | null = null

/** 全局品牌状态；siteName 实时回退到默认文案，loaded 仅表示 /brand 请求已处理。 */
export const brand: BrandState = {
  get siteName(): string | undefined {
    return serverSiteName || t('project.name')
  },
  set siteName(value: string | undefined) {
    serverSiteName = value || null
  },
  logoUrl: '',
  loginImageUrl: '',
  loaded: false
}

/** 同步 /brand 或设置页返回的品牌数据；空站点名时清空覆盖值，由 getter 回退默认文案。 */
export function applyBrand(data?: BrandData | null): void {
  // 服务端未单独设置站点名时清空覆盖值，由 getter 实时回退到 t('project.name')
  brand.siteName = typeof data?.siteName === 'string' && data.siteName ? data.siteName : undefined
  brand.logoUrl = data?.logoUrl || ''
  brand.loginImageUrl = data?.loginImageUrl || ''
  brand.loaded = true
}

/** 拉取公开接口 /brand（登录前后均可调用）；失败时静默保持默认品牌，不阻塞页面渲染。 */
export async function loadBrand(): Promise<void> {
  try {
    applyBrand(await api<BrandData>('/brand'))
  } catch {
    // 保持默认值
  }
}
