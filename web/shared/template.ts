/**
 * 轻量 HTML 模板引擎，语法与 Rust 侧 `ims-ai/src/prompt/template.rs` 及参考实现对齐。
 *
 * 模板以 `.tmpl` 文件独立存放，构建期由 Vite 按原始文本嵌入，运行时不请求外部文件。
 * 支持语法：
 * - `{{ path.to.value }}` 变量替换，默认做 HTML 转义，缺失输出空串；
 * - `{{{ path.to.value }}}` 原文输出，仅用于已构造好的可信 HTML 片段；
 * - `{% if cond %}…{% else %}…{% endif %}` 条件分支；
 * - `{% for item in list %}…{% endfor %}` 循环，内置 loop_index / loop_first / loop_last / loop_count；
 * - `{% include "name" %}` 插入同名模板，嵌套最多 8 层；
 * - `{# 注释 #}` 解析时丢弃。
 */

/** 模板数据模型：键为变量名，值支持嵌套对象与数组。 */
export type TemplateModel = Record<string, unknown>

/** 词法分析产出的 token：纯文本、变量或标签（名称与参数）。 */
type Token =
  | { kind: 'text'; value: string }
  | { kind: 'var'; path: string; raw: boolean }
  | { kind: 'tag'; name: string; arg: string }

/** 解析后的模板节点：文本、变量、条件、循环或包含。 */
type Node =
  | { kind: 'text'; value: string }
  | { kind: 'var'; path: string; raw: boolean }
  | { kind: 'if'; cond: string; then: Node[]; otherwise: Node[] }
  | { kind: 'for'; item: string; list: string; body: Node[] }
  | { kind: 'include'; name: string }

/** 模板注册表：按名字查源码，供 include 展开。 */
export type TemplateLookup = (name: string) => string | undefined

/** 把模板源码切成 token 序列，遇未闭合的分隔符抛出中文错误。 */
export function tokenize(input: string): Token[] {
  const out: Token[] = []
  let text = ''
  let i = 0
  while (i < input.length) {
    const rawAt = input.indexOf('{{{', i)
    const varAt = input.indexOf('{{', i)
    const tagAt = input.indexOf('{%', i)
    const commentAt = input.indexOf('{#', i)
    // 原始变量优先于普通变量，避免 `{{{` 被当作 `{{` 后紧跟 `{`。
    const candidates: Array<[number, number]> = [
      [rawAt >= 0 ? rawAt : Number.MAX_SAFE_INTEGER, 3],
      [varAt >= 0 ? varAt : Number.MAX_SAFE_INTEGER, 2],
      [tagAt >= 0 ? tagAt : Number.MAX_SAFE_INTEGER, 2],
      [commentAt >= 0 ? commentAt : Number.MAX_SAFE_INTEGER, 2]
    ]
    candidates.sort((a, b) => a[0] - b[0] || b[1] - a[1])
    const [next, width] = candidates[0]
    if (next === Number.MAX_SAFE_INTEGER) {
      text += input.slice(i)
      break
    }
    if (next > i) text += input.slice(i, next)
    if (text) {
      out.push({ kind: 'text', value: text })
      text = ''
    }
    if (width === 3) {
      const end = input.indexOf('}}}', next + 3)
      if (end < 0) throw new Error('模板里有没闭合的 {{{')
      out.push({ kind: 'var', path: input.slice(next + 3, end).trim(), raw: true })
      i = end + 3
    } else if (next === varAt) {
      const end = input.indexOf('}}', next + 2)
      if (end < 0) throw new Error('模板里有没闭合的 {{')
      out.push({ kind: 'var', path: input.slice(next + 2, end).trim(), raw: false })
      i = end + 2
    } else if (next === tagAt) {
      const end = input.indexOf('%}', next + 2)
      if (end < 0) throw new Error('模板里有没闭合的 {%')
      const body = input.slice(next + 2, end).trim()
      const space = body.search(/\s/)
      if (space < 0) out.push({ kind: 'tag', name: body, arg: '' })
      else out.push({ kind: 'tag', name: body.slice(0, space), arg: body.slice(space).trim() })
      i = end + 2
    } else {
      const end = input.indexOf('#}', next + 2)
      if (end < 0) throw new Error('模板里有没闭合的 {#')
      i = end + 2
    }
  }
  if (text) out.push({ kind: 'text', value: text })
  return out
}

/** 语法分析器：把 token 流解析为可求值的节点树。 */
class Parser {
  private pos = 0
  private readonly tokens: Token[]

  constructor(tokens: Token[]) {
    this.tokens = tokens
  }

  /** 解析节点直到遇到 stops 中的结束标签，返回节点列表与命中的标签。 */
  private parseUntil(stops: string[]): [Node[], string | null] {
    const out: Node[] = []
    while (this.pos < this.tokens.length) {
      const token = this.tokens[this.pos]
      if (token.kind === 'text') {
        out.push({ kind: 'text', value: token.value })
        this.pos += 1
      } else if (token.kind === 'var') {
        out.push({ kind: 'var', path: token.path, raw: token.raw })
        this.pos += 1
      } else if (stops.includes(token.name)) {
        return [out, token.name]
      } else if (token.name === 'if') {
        this.pos += 1
        out.push(this.parseIf(token.arg))
      } else if (token.name === 'for') {
        this.pos += 1
        out.push(this.parseFor(token.arg))
      } else if (token.name === 'include') {
        this.pos += 1
        out.push({ kind: 'include', name: unquote(token.arg) })
      } else {
        throw new Error(`未知模板标签：${token.name}`)
      }
    }
    return [out, null]
  }

  /** 解析全部 token，要求没有未闭合的块标签。 */
  parseAll(): Node[] {
    const [nodes, stop] = this.parseUntil([])
    if (stop) throw new Error(`多余的模板结束标签：${stop}`)
    return nodes
  }

  /** 解析 if/else/endif 块。 */
  private parseIf(cond: string): Node {
    const [then, stop] = this.parseUntil(['else', 'endif'])
    let otherwise: Node[] = []
    let terminator = stop
    if (terminator === 'else') {
      this.pos += 1
      ;[otherwise, terminator] = this.parseUntil(['endif'])
    }
    if (terminator !== 'endif') throw new Error('if 没有对应的 endif')
    this.pos += 1
    return { kind: 'if', cond, then, otherwise }
  }

  /** 解析 for item in list / endfor 循环块。 */
  private parseFor(arg: string): Node {
    const parts = arg.split(/\s+in\s+/)
    if (parts.length !== 2 || !parts[0].trim() || !parts[1].trim()) {
      throw new Error(`for 语法应为：for item in list（当前：${arg}）`)
    }
    const [body, stop] = this.parseUntil(['endfor'])
    if (stop !== 'endfor') throw new Error('for 没有对应的 endfor')
    this.pos += 1
    return { kind: 'for', item: parts[0].trim(), list: parts[1].trim(), body }
  }
}

/** 去掉字符串首尾的引号与空白。 */
function unquote(value: string): string {
  return value.trim().replace(/^["']|["']$/g, '')
}

/** 在模型与循环局部变量中按点路径查值；局部变量优先于模型同名字段。 */
export function lookup(model: TemplateModel, locals: TemplateModel, path: string): unknown {
  const parts = path.split('.')
  if (!parts[0]) return undefined
  let current: unknown = Object.prototype.hasOwnProperty.call(locals, parts[0])
    ? locals[parts[0]]
    : model[parts[0]]
  for (let index = 1; index < parts.length; index += 1) {
    if (current === null || typeof current !== 'object') return undefined
    current = (current as Record<string, unknown>)[parts[index]]
  }
  return current
}

/** 模板真值规则：非 null / undefined / false / 0 / 空串 / 空集合为真。 */
export function truthy(value: unknown): boolean {
  if (value === null || value === undefined || value === false) return false
  if (typeof value === 'string') return value.trim().length > 0
  if (typeof value === 'number') return value !== 0 && !Number.isNaN(value)
  if (Array.isArray(value)) return value.length > 0
  if (typeof value === 'object') return Object.keys(value as object).length > 0
  return Boolean(value)
}

/** 把值转成模板输出文本；数组与对象防御性输出空串，避免把 JSON 结构吐进 HTML。 */
function asText(value: unknown): string {
  if (value === null || value === undefined) return ''
  if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean') return String(value)
  return ''
}

/** 转义 HTML 特殊字符，供默认变量输出与调用方复用。 */
export function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/** 递归渲染节点列表；depth 限制 include 嵌套层数（最多 8 层）。 */
function renderNodes(
  nodes: Node[],
  model: TemplateModel,
  locals: TemplateModel,
  lookupSource: TemplateLookup,
  out: string[],
  depth: number
): void {
  if (depth > 8) throw new Error('模板 include 层数过深')
  for (const node of nodes) {
    if (node.kind === 'text') {
      out.push(node.value)
    } else if (node.kind === 'var') {
      const text = asText(lookup(model, locals, node.path))
      out.push(node.raw ? text : escapeHtml(text))
    } else if (node.kind === 'if') {
      renderNodes(truthy(lookup(model, locals, node.cond)) ? node.then : node.otherwise, model, locals, lookupSource, out, depth)
    } else if (node.kind === 'for') {
      const list = lookup(model, locals, node.list)
      if (!Array.isArray(list)) continue
      for (let index = 0; index < list.length; index += 1) {
        const scope: TemplateModel = {
          ...locals,
          [node.item]: list[index],
          loop_index: index,
          loop_first: index === 0,
          loop_last: index + 1 === list.length,
          loop_count: list.length
        }
        renderNodes(node.body, model, scope, lookupSource, out, depth)
      }
    } else {
      const source = lookupSource(node.name)
      if (source === undefined) throw new Error(`找不到模板：${node.name}`)
      renderNodes(parseSource(source), model, locals, lookupSource, out, depth + 1)
    }
  }
}

/** 把模板源码解析为节点列表；相同源码命中缓存，避免路由切换时重复解析。 */
const NODE_CACHE = new Map<string, Node[]>()
function parseSource(source: string): Node[] {
  let nodes = NODE_CACHE.get(source)
  if (!nodes) {
    nodes = new Parser(tokenize(source)).parseAll()
    NODE_CACHE.set(source, nodes)
  }
  return nodes
}

/** 直接渲染一段模板源码；语法错误时抛出中文错误。 */
export function renderSource(source: string, model: TemplateModel = {}, lookupSource: TemplateLookup = () => undefined): string {
  const out: string[] = []
  renderNodes(parseSource(source), model, {}, lookupSource, out, 0)
  return out.join('')
}

/** 模板注册表接口：按名渲染、取源码与动态登记。 */
export interface TemplateRegistry {
  /** 登记一个模板源码；重复名字覆盖旧内容。 */
  register(name: string, source: string): void
  /** 按名字取已登记的模板源码。 */
  source(name: string): string | undefined
  /** 按名字渲染模板；语法错误或缺失模板时抛出中文错误。 */
  render(name: string, model?: TemplateModel): string
  /** 渲染任意模板源码，可使用注册表内的 include。 */
  renderSource(source: string, model?: TemplateModel): string
}

/** 根据构建期嵌入的模板源码表创建注册表。 */
export function createRegistry(sources: Record<string, string> = {}): TemplateRegistry {
  const map = new Map<string, string>(Object.entries(sources))
  const lookup: TemplateLookup = (name) => map.get(name)
  return {
    register: (name, source) => { map.set(name, source) },
    source: (name) => map.get(name),
    render: (name, model = {}) => {
      const source = map.get(name)
      if (source === undefined) throw new Error(`找不到模板：${name}`)
      return renderSource(source, model, lookup)
    },
    renderSource: (source, model = {}) => renderSource(source, model, lookup)
  }
}

/** 把 Vite `import.meta.glob` 的「路径 → 模板源码」映射按文件基名登记为注册表。 */
export function createGlobRegistry(sources: Record<string, string>): TemplateRegistry {
  const named: Record<string, string> = {}
  for (const [path, source] of Object.entries(sources)) {
    const file = path.split('/').pop() || ''
    if (file.endsWith('.tmpl')) named[file.slice(0, -'.tmpl'.length)] = source
  }
  return createRegistry(named)
}
