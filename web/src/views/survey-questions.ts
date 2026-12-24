/** 问卷题目配置（/#/survey-questions）：维护单选、多选与主观题及选项分值；选择题至少两个选项，主观题可设字数范围。 */
import { api } from '../api/http'
import { toastError, toastSuccess } from '../api/toast'
import { esc, errorText, qs } from '../ui/dom'

// ---- 数据结构 ----
/** 选择题选项及其分值。 */
interface SurveyOption {
  id: string
  label: string
  score: string | number
  sortNo: number
}

/** 完整题目定义，含题型、必答、启用状态与选项。 */
interface SurveyQuestion {
  id: string
  title: string
  kind: 'SINGLE' | 'MULTI' | 'TEXT'
  required: boolean
  sortNo: number
  enabled: boolean
  createdAt: string
  minLength: number
  maxLength: number
  options: SurveyOption[]
}

/** /admin/survey/questions 响应。 */
interface QuestionsResponse {
  questions: SurveyQuestion[]
}

/** 表单编辑中的选项草稿，分值暂以字符串保存。 */
interface DraftOption {
  label: string
  score: string
}

const KIND_LABEL: Record<string, string> = {
  SINGLE: '单选',
  MULTI: '多选',
  TEXT: '主观题'
}

/** 渲染题目列表与新增/编辑表单；支持启停与删除，删除正在编辑的题目会重置表单，返回空清理函数。 */
export default function render(root: HTMLElement): () => void {
  let questions: SurveyQuestion[] = []
  let editingId = ''
  let draftOptions: DraftOption[] = [
    { label: '', score: '5' },
    { label: '', score: '3' }
  ]

  // ---- 状态与页面骨架 ----
  root.innerHTML = `<div class="page-title"><h1>问卷题目配置</h1><button class="btn ghost sm" type="button" data-refresh>刷新</button></div>
    <div class="split">
      <section class="card panel">
        <div class="panel-head"><h3>题目列表</h3><span class="muted small" data-count></span></div>
        <div data-list><div class="empty">加载中…</div></div>
      </section>
      <section class="card panel">
        <div class="panel-head"><h3 data-form-title>新增题目</h3></div>
        <form data-form>
          <div class="field"><label for="sq-title">题目标题</label>
            <input id="sq-title" class="input" name="title" required maxlength="255" placeholder="例如：你对指导老师的指导是否满意？" />
          </div>
          <div class="field"><label for="sq-kind">题型</label>
            <select id="sq-kind" class="select" name="kind">
              <option value="SINGLE">单选</option>
              <option value="MULTI">多选</option>
              <option value="TEXT">主观题</option>
            </select>
          </div>
          <div class="field"><label for="sq-sort">排序号</label>
            <input id="sq-sort" class="input" name="sortNo" type="number" min="0" max="100000" value="0" />
          </div>
          <div class="field row">
            <label class="check-line"><input type="checkbox" name="required" checked /> 必答</label>
            <label class="check-line"><input type="checkbox" name="enabled" checked /> 启用</label>
          </div>
          <div data-length-area class="hidden">
            <div class="row" style="gap:10px">
              <div class="field grow"><label for="sq-min">最少字数（0 为不限）</label>
                <input id="sq-min" class="input" name="minLength" type="number" min="0" max="255" value="0" />
              </div>
              <div class="field grow"><label for="sq-max">最多字数（0 为默认 255）</label>
                <input id="sq-max" class="input" name="maxLength" type="number" min="0" max="255" value="255" />
              </div>
            </div>
          </div>
          <div data-options-area></div>
          <div class="error-box hidden" data-error></div>
          <div class="row">
            <button class="btn primary" type="submit" data-submit>保存题目</button>
            <button class="btn ghost" type="button" data-cancel>清空重填</button>
          </div>
        </form>
      </section>
    </div>`

  const list = qs<HTMLElement>(root, '[data-list]')
  const count = qs<HTMLElement>(root, '[data-count]')
  const form = qs<HTMLFormElement>(root, '[data-form]')
  const kind = qs<HTMLSelectElement>(root, '[name="kind"]')
  const optionsArea = qs<HTMLElement>(root, '[data-options-area]')
  const lengthArea = qs<HTMLElement>(root, '[data-length-area]')
  const formTitle = qs<HTMLElement>(root, '[data-form-title]')
  const errorBox = qs<HTMLElement>(root, '[data-error]')

  // ---- 选项与题目列表渲染 ----
  /** 按题型切换字数限制区与选项区，并绑定选项内容、分值的增删事件；选项最多 20 个。 */
  function drawOptions(): void {
    lengthArea.classList.toggle('hidden', kind.value !== 'TEXT')
    if (kind.value === 'TEXT') {
      optionsArea.innerHTML = ''
      return
    }
    optionsArea.innerHTML = `<div class="field"><label>选项与分值（0~10 分）</label>
        <div data-option-rows>
          ${draftOptions.map((opt, index) => `<div class="row" style="margin-bottom:8px">
            <input class="input grow" data-option-label="${index}" maxlength="255" placeholder="选项内容" value="${esc(opt.label)}" />
            <input class="input" style="width:90px" data-option-score="${index}" type="number" min="0" max="10" step="0.5" value="${esc(opt.score)}" />
            <button class="btn ghost sm" type="button" data-remove-option="${index}">删除</button>
          </div>`).join('')}
        </div>
        <button class="btn ghost sm" type="button" data-add-option>添加选项</button>
      </div>`
    // 选项文本变更时同步回草稿数组。
    optionsArea.querySelectorAll<HTMLInputElement>('[data-option-label]').forEach((el) => {
      el.addEventListener('input', () => {
        const index = Number(el.dataset.optionLabel || '0')
        if (draftOptions[index]) draftOptions[index].label = el.value
      })
    })
    // 选项分值变更时同步回草稿数组。
    optionsArea.querySelectorAll<HTMLInputElement>('[data-option-score]').forEach((el) => {
      el.addEventListener('input', () => {
        const index = Number(el.dataset.optionScore || '0')
        if (draftOptions[index]) draftOptions[index].score = el.value
      })
    })
    // 删除选项后重绘选项区。
    optionsArea.querySelectorAll<HTMLButtonElement>('[data-remove-option]').forEach((el) => {
      el.addEventListener('click', () => {
        const index = Number(el.dataset.removeOption || '0')
        draftOptions = draftOptions.filter((_, i) => i !== index)
        drawOptions()
      })
    })
    // 添加选项达到 20 个上限后忽略。
    const add = optionsArea.querySelector<HTMLButtonElement>('[data-add-option]')
    if (add) add.addEventListener('click', () => {
      if (draftOptions.length >= 20) return
      draftOptions.push({ label: '', score: '5' })
      drawOptions()
    })
  }

  /** 渲染题目列表并绑定编辑、启停与删除按钮；编辑时把题目字段回填至右侧表单。 */
  function drawList(): void {
    count.textContent = `共 ${questions.length} 道题目`
    if (!questions.length) {
      list.innerHTML = '<div class="empty">暂无题目，请在右侧新增单选、多选或主观题</div>'
      return
    }
    list.innerHTML = questions.map((q) => `<div class="card card-pad" style="margin-bottom:10px">
      <div class="row" style="justify-content:space-between;align-items:center">
        <strong>${esc(q.title)}</strong>
        <span class="badge">${esc(KIND_LABEL[q.kind] || q.kind)}</span>
      </div>
      <div class="muted small" style="margin-top:6px">
        排序 ${esc(String(q.sortNo))} · ${q.required ? '必答' : '选答'} · ${q.enabled ? '启用' : '停用'}${q.kind === 'TEXT' ? ` · 字数 ${esc(String(q.minLength || 0))}~${esc(String(q.maxLength || 255))}` : ''}
      </div>
      ${q.options.length ? `<div class="muted small" style="margin-top:6px">${q.options
        .map((opt) => `${esc(opt.label)}（${esc(String(opt.score))} 分）`)
        .join(' · ')}</div>` : '<div class="muted small" style="margin-top:6px">主观题，不计分</div>'}
      <div class="row" style="margin-top:10px;gap:8px">
        <button class="btn ghost sm" type="button" data-edit="${esc(q.id)}">编辑</button>
        <button class="btn ghost sm" type="button" data-toggle="${esc(q.id)}">${q.enabled ? '停用' : '启用'}</button>
        <button class="btn ghost sm" type="button" data-delete="${esc(q.id)}">删除</button>
      </div>
    </div>`).join('')
    // 点击编辑载入题目字段与选项草稿，切换表单为编辑态。
    list.querySelectorAll<HTMLButtonElement>('[data-edit]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const q = questions.find((item) => item.id === btn.dataset.edit)
        if (!q) return
        editingId = q.id
        formTitle.textContent = '编辑题目'
        qs<HTMLInputElement>(form, '[name="title"]').value = q.title
        kind.value = q.kind
        qs<HTMLInputElement>(form, '[name="sortNo"]').value = String(q.sortNo)
        qs<HTMLInputElement>(form, '[name="required"]').checked = q.required
        qs<HTMLInputElement>(form, '[name="enabled"]').checked = q.enabled
        qs<HTMLInputElement>(form, '[name="minLength"]').value = String(q.minLength || 0)
        qs<HTMLInputElement>(form, '[name="maxLength"]').value = String(q.maxLength || 255)
        draftOptions = q.options.length
          ? q.options.map((opt) => ({ label: opt.label, score: String(opt.score) }))
          : [{ label: '', score: '5' }, { label: '', score: '3' }]
        drawOptions()
        errorBox.classList.add('hidden')
      })
    })
    // 点击启停调用 toggle 并重新加载列表。
    list.querySelectorAll<HTMLButtonElement>('[data-toggle]').forEach((btn) => {
      btn.addEventListener('click', () => void toggle(btn.dataset.toggle || ''))
    })
    // 点击删除调用 remove 并重新加载列表。
    list.querySelectorAll<HTMLButtonElement>('[data-delete]').forEach((btn) => {
      btn.addEventListener('click', () => void remove(btn.dataset.delete || ''))
    })
  }

  // ---- 数据加载、启停与删除 ----
  /** 拉取 /admin/survey/questions 并重绘列表；失败在列表区展示错误。 */
  async function load(): Promise<void> {
    try {
      const data = await api<QuestionsResponse>('/admin/survey/questions')
      questions = Array.isArray(data.questions) ? data.questions : []
      drawList()
    } catch (err) {
      list.innerHTML = `<div class="empty">${esc(errorText(err))}</div>`
    }
  }

  /** 以原字段加取反的 enabled 整体 PUT 更新题目启停状态，成功后重载。 */
  async function toggle(id: string): Promise<void> {
    const q = questions.find((item) => item.id === id)
    if (!q) return
    try {
      await api('/admin/survey/questions/' + encodeURIComponent(id), {
        method: 'PUT',
        body: {
          title: q.title,
          kind: q.kind,
          required: q.required,
          sortNo: q.sortNo,
          minLength: q.minLength || 0,
          maxLength: q.maxLength || 0,
          enabled: !q.enabled,
          options: q.options.map((opt) => ({ label: opt.label, score: opt.score }))
        }
      })
      toastSuccess(q.enabled ? '题目已停用' : '题目已启用')
      await load()
    } catch (err) {
      toastError(err)
    }
  }

  /** 删除题目；若正在编辑该题则先重置表单，再重载列表。 */
  async function remove(id: string): Promise<void> {
    try {
      await api('/admin/survey/questions/' + encodeURIComponent(id), { method: 'DELETE' })
      toastSuccess('题目已删除')
      if (editingId === id) resetForm()
      await load()
    } catch (err) {
      toastError(err)
    }
  }

  // ---- 表单重置与提交 ----
  /** 清空编辑状态与表单内容，恢复默认的两个选项草稿。 */
  function resetForm(): void {
    editingId = ''
    formTitle.textContent = '新增题目'
    form.reset()
    kind.value = 'SINGLE'
    draftOptions = [{ label: '', score: '5' }, { label: '', score: '3' }]
    errorBox.classList.add('hidden')
    drawOptions()
  }

  // 题型切换时重绘字数限制区与选项区。
  kind.addEventListener('change', drawOptions)
  qs<HTMLButtonElement>(root, '[data-cancel]').addEventListener('click', resetForm)
  qs<HTMLButtonElement>(root, '[data-refresh]').addEventListener('click', () => void load())
  // 提交时校验主观题字数范围或选择题至少两个完整选项，再按编辑态 PUT 或新增 POST。
  form.addEventListener('submit', async (event) => {
    event.preventDefault()
    errorBox.classList.add('hidden')
    const data = new FormData(form)
    const title = String(data.get('title') || '').trim()
    const selectedKind = String(data.get('kind') || 'SINGLE')
    const options = selectedKind === 'TEXT'
      ? []
      : draftOptions.map((opt) => ({ label: opt.label.trim(), score: Number(opt.score) }))
    const minLength = Math.max(0, Math.min(255, Number(data.get('minLength') || 0)))
    const maxLength = Math.max(0, Math.min(255, Number(data.get('maxLength') || 0)))
    if (selectedKind === 'TEXT' && maxLength > 0 && minLength > maxLength) {
      errorBox.textContent = '最少字数不能大于最多字数'
      errorBox.classList.remove('hidden')
      return
    }
    if (selectedKind !== 'TEXT' && (options.length < 2 || options.some((opt) => !opt.label || Number.isNaN(opt.score)))) {
      errorBox.textContent = '选择题至少需要两个选项，且每项都要填写内容与分值'
      errorBox.classList.remove('hidden')
      return
    }
    const payload = {
      title,
      kind: selectedKind,
      required: data.get('required') === 'on',
      enabled: data.get('enabled') === 'on',
      sortNo: Number(data.get('sortNo') || 0),
      minLength: selectedKind === 'TEXT' ? minLength : 0,
      maxLength: selectedKind === 'TEXT' ? maxLength : 0,
      options
    }
    try {
      await api(editingId ? '/admin/survey/questions/' + encodeURIComponent(editingId) : '/admin/survey/questions', {
        method: editingId ? 'PUT' : 'POST',
        body: payload
      })
      toastSuccess('题目已保存')
      resetForm()
      await load()
    } catch (err) {
      errorBox.textContent = errorText(err)
      errorBox.classList.remove('hidden')
    }
  })

  drawOptions()
  void load()
  return () => {}
}
