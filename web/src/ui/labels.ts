/**
 * 用户可见名称的业务化呈现。
 * 服务端下发的模型与权限名称沿用既有契约，界面按业务语言展示。
 */
const replacements: Array<[RegExp, string]> = [
  [/管理\s*MCP\s*与\s*Skill/g, '管理外部服务与操作手册'],
  [/MCP\s*服务/g, '外部服务连接'],
  [/\bMCP\b/g, '外部服务'],
  [/\bSkill\b/g, '操作手册']
]

/** 仅替换服务端名称中的 MCP/Skill 技术名词，其余保持原契约；保存回后端时须使用原始名称。 */
export function displayName(name: string): string {
  return replacements.reduce((text, [pattern, value]) => text.replace(pattern, value), name)
}
