/** 教师端构建期嵌入的 .tmpl 模板注册表；与后端提示词模板共用同一套语法。 */
import { createGlobRegistry } from '../../../shared/template'

const sources = import.meta.glob('../../../shared/templates/*.tmpl', {
  query: '?raw',
  import: 'default',
  eager: true
}) as Record<string, string>

export const templates = createGlobRegistry(sources)
