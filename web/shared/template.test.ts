/**
 * HTML 模板引擎单元测试，直接使用 Node 内置测试运行器执行。
 * 覆盖变量转义、原文输出、条件、循环、include、注释与错误边界。
 */
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import { createGlobRegistry, createRegistry, escapeHtml, renderSource } from './template.ts'

/** 验证变量替换默认转义，原始变量不转义，缺失与数组对象安全输出空串。 */
test('变量替换默认转义，原始变量输出可信片段', () => {
  const src = '{{ name }}|{{{ html }}}|{{ missing }}|{{ list }}|{{ obj }}'
  const out = renderSource(src, {
    name: '<script>alert("x")</script>',
    html: '<b>安全片段</b>',
    list: [1, 2],
    obj: { a: 1 }
  })
  assert.equal(out, '&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;|<b>安全片段</b>|||')
})

/** 验证条件分支、注释丢弃与嵌套点路径查找。 */
test('条件分支与注释', () => {
  const src = '{# 忽略 #}{{ user.name }}{% if user.vip %}尊贵{% else %}普通{% endif %}'
  assert.equal(renderSource(src, { user: { name: '小李', vip: true } }), '小李尊贵')
  assert.equal(renderSource(src, { user: { name: '小王', vip: false } }), '小王普通')
  assert.equal(renderSource(src, {}), '普通')
})

/** 验证循环与 loop_index / loop_first / loop_last / loop_count 内置变量。 */
test('循环与内置循环变量', () => {
  const src = '{% for group in groups %}{{ group.name }}:{% for link in group.links %}{{ loop_index }}{{ link.label }}{% if loop_first %}(首){% endif %}{% if loop_last %}(末){% endif %}/{{ loop_count }};{% endfor %}{% endfor %}'
  const out = renderSource(src, {
    groups: [
      { name: '学习', links: [{ label: '工作台' }, { label: '成绩' }] },
      { name: '服务', links: [{ label: '助手' }] }
    ]
  })
  assert.equal(out, '学习:0工作台(首)/2;1成绩(末)/2;服务:0助手(首)(末)/1;')
})

/** 验证 include 展开、嵌套限制与未闭合分隔符报错。 */
test('include 展开与错误边界', () => {
  const registry = createRegistry({
    a: 'A{% include "b" %}',
    b: 'B{% include "c" %}',
    c: 'C{{ x }}',
    loop: '{% include "loop" %}'
  })
  assert.equal(registry.render('a', { x: '!' }), 'ABC!')
  assert.throws(() => registry.render('loop'), /include 层数过深/)
  assert.throws(() => renderSource('未闭合 {{ name'), /没闭合的 \{\{/)
  assert.throws(() => renderSource('未闭合 {% if x'), /没闭合的 \{%/)
  assert.throws(() => renderSource('未闭合 {# note'), /没闭合的 \{#/)
  assert.throws(() => renderSource('{% if x %}无结尾'), /if 没有对应的 endif/)
  assert.throws(() => renderSource('{% for a in b %}无结尾'), /for 没有对应的 endfor/)
  assert.throws(() => renderSource('{% unknown x %}'), /未知模板标签/)
})

/** 验证 HTML 转义函数对五个特殊字符的处理。 */
test('HTML 转义', () => {
  assert.equal(escapeHtml(`&<>"'`), '&amp;&lt;&gt;&quot;&#39;')
})

/** 校验全部 .tmpl 页面模板语法合法，且渲染后无残留占位符。 */
test('页面模板可正确渲染', () => {
  const dir = fileURLToPath(new URL('./templates/', import.meta.url))
  const sources: Record<string, string> = {}
  for (const file of readdirSync(dir)) {
    if (file.endsWith('.tmpl')) sources[`templates/${file}`] = readFileSync(`${dir}${file}`, 'utf8')
  }
  const registry = createGlobRegistry(sources)
  const model = {
    brand: '面向多角色协同的 Rust 信息管理系统',
    name: '示例学生<script>',
    account: '2242151202',
    themeLabel: '浅色',
    logoutLabel: '退出',
    logoUrl: '',
    userName: '管理员',
    username: 'admin',
    avatar: '<b>管</b>',
    items: [{ type: 'success', message: '保存成功' }],
    groups: [{ name: '学习', links: [{ label: '工作台', href: '#/dashboard', active: true }] }],
    title: '毕业论文全过程管理',
    subtitle: '学生端',
    notice: '<b>注意</b>',
    errorClass: 'hidden',
    accountLabel: '学号',
    accountPlaceholder: '请输入学号',
    passwordLabel: '登录密码',
    passwordPlaceholder: '请输入登录密码',
    submitLabel: '登录',
    registerLabel: '学生注册',
    newPasswordLabel: '新密码',
    newPasswordPlaceholder: '请输入新密码',
    confirmPasswordLabel: '确认新密码',
    confirmPasswordPlaceholder: '请再次输入新密码',
    nameLabel: '姓名',
    namePlaceholder: '请输入姓名',
    genderLabel: '性别',
    cohortLabel: '届别',
    defaultCohort: '2027',
    emailLabel: '邮箱',
    emailPlaceholder: '请输入邮箱',
    codeLabel: '验证码',
    codePlaceholder: '请输入验证码',
    sendCodeLabel: '获取验证码',
    passwordPlaceholderReg: '请设置登录密码',
    confirmPasswordPlaceholderReg: '请再次输入密码',
    submitRegLabel: '注册并进入',
    backLoginLabel: '返回登录'
  }
  for (const name of Object.keys(sources).map((p) => p.split('/').pop()!.slice(0, -5))) {
    const html = registry.render(name, model)
    assert.ok(html.length > 0, `${name} 渲染结果为空`)
    assert.ok(!html.includes('{{') && !html.includes('{%'), `${name} 存在未渲染占位符`)
  }
  const shell = registry.render('portal_shell', model)
  assert.ok(shell.includes('示例学生&lt;script&gt;'))
  assert.ok(shell.includes('2242151202'))
  assert.ok(!shell.includes('<script>'))
})
