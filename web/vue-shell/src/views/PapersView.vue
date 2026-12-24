<!-- 论文列表：展示分页请求、表格渲染以及加载态与空态的处理方式。 -->
<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { errorText, getPapers, textOf } from '../api'

interface PaperDisplay {
  title: string
  studentName: string
  studentNo: string
  cohort: string
  departmentName: string
  currentStageName: string
  teacherName: string
  comprehensiveScore: string
  grade: string
}

const loading = ref(true)
const error = ref('')
const rows = ref<PaperDisplay[]>([])
const page = ref(1)
const size = 10
const total = ref(0)
const pages = ref(0)

async function load(targetPage: number): Promise<void> {
  loading.value = true
  error.value = ''
  try {
    const result = await getPapers(targetPage, size)
    rows.value = result.rows.map((item) => ({
      title: textOf(item, '—', 'title'),
      studentName: textOf(item, '—', 'studentName'),
      studentNo: textOf(item, '—', 'studentNo'),
      cohort: textOf(item, '—', 'cohort'),
      departmentName: textOf(item, '—', 'departmentName'),
      currentStageName: textOf(item, '—', 'currentStageName'),
      teacherName: textOf(item, '—', 'teacherName'),
      comprehensiveScore: textOf(item, '—', 'comprehensiveScore'),
      grade: textOf(item, '—', 'grade')
    }))
    page.value = result.page || targetPage
    total.value = result.total || 0
    pages.value = result.pages || 0
  } catch (cause) {
    error.value = errorText(cause)
    rows.value = []
  } finally {
    loading.value = false
  }
}

onMounted(() => { void load(1) })
</script>

<template>
  <div>
    <div class="page-title">
      <h1>论文列表</h1>
      <button class="btn sm" type="button" :disabled="loading" @click="load(page)">刷新</button>
    </div>

    <div class="card">
      <div v-if="error" class="card-pad">
        <div class="error-box" role="alert">{{ error }}</div>
      </div>
      <div v-else-if="loading" class="empty">正在加载论文清单…</div>
      <div v-else-if="!rows.length" class="empty">暂无可展示的论文记录。</div>
      <template v-else>
        <div class="table-wrap">
          <table class="data">
            <thead>
              <tr>
                <th>论文题目</th>
                <th>学生</th>
                <th>学号</th>
                <th>届别</th>
                <th>院系</th>
                <th>当前阶段</th>
                <th>指导教师</th>
                <th>综合成绩</th>
                <th>等级</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(row, index) in rows" :key="index">
                <td>{{ row.title }}</td>
                <td>{{ row.studentName }}</td>
                <td>{{ row.studentNo }}</td>
                <td>{{ row.cohort }}</td>
                <td>{{ row.departmentName }}</td>
                <td>{{ row.currentStageName }}</td>
                <td>{{ row.teacherName }}</td>
                <td>{{ row.comprehensiveScore }}</td>
                <td>{{ row.grade }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="pagination">
          <span class="small muted">共 {{ total }} 条，第 {{ page }} / {{ pages || 1 }} 页</span>
          <div class="row">
            <button class="btn sm" type="button" :disabled="loading || page <= 1" @click="load(page - 1)">
              上一页
            </button>
            <button class="btn sm" type="button" :disabled="loading || page >= pages" @click="load(page + 1)">
              下一页
            </button>
          </div>
        </div>
      </template>
    </div>
  </div>
</template>
