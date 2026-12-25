/** 教师端构建期嵌入的 .tmpl 模板注册表；与后端提示词模板共用同一套语法。 */
import { createGlobRegistry } from '../../../shared/template'

const sources = import.meta.glob('../../../shared/templates/*.tmpl', {
  query: '?raw',
  import: 'default',
  eager: true
}) as Record<string, string>

/** 教师端共享模板注册表：按名称渲染构建期嵌入的 .tmpl 模板，供页面结构与提示文案复用。 */
export const templates = createGlobRegistry(sources)
