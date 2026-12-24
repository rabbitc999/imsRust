/** 轻量功能状态用于路由和入口显隐，细粒度权限仍由后端检查。 */
import { api } from '../api/http'
import type { AiModuleState, FeaturesState } from '../types/models'

/** 轻量功能标记：ai 为模块开关，aiAvailable 为后端依赖是否就绪；仅用于路由和入口显隐。 */
export const features: FeaturesState = { ai: false, aiAvailable: false }

/** 拉取 /ai/module 更新开关与可用性；接口不可用时两个标记都置 false，避免入口误开。 */
export async function loadFeatures(): Promise<void> {
  try {
    const module = await api<AiModuleState>('/ai/module')
    features.ai = module.enabled === true
    features.aiAvailable = module.available === true
  } catch {
    features.ai = false
    features.aiAvailable = false
  }
}
