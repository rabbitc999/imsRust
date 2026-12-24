<!-- 工作台：汇总概览统计、后端导航菜单与毕业论文概况。 -->
<script setup lang="ts">
import { onMounted, ref } from 'vue'
import {
  asRecord,
  errorText,
  getDissertationStats,
  getNav,
  getStats,
  numberOf,
  textOf
} from '../api'
import type { DissertationStatsResult, NavItem, StatCard } from '../api'
import { navigate } from '../main'

const loading = ref(true)
const error = ref('')
const cards = ref<StatCard[]>([])
const navItems = ref<NavItem[]>([])
const dissertation = ref<DissertationStatsResult | null>(null)
const stageRows = ref<{ name: string; count: number }[]>([])

onMounted(async () => {
  loading.value = true
  error.value = ''
  const [statsResult, navResult, dissertationResult] = await Promise.allSettled([
    getStats(),
    getNav(),
    getDissertationStats()
  ])
  if (statsResult.status === 'fulfilled') {
    const raw = Array.isArray(statsResult.value.cards) ? statsResult.value.cards : []
    cards.value = raw.map((item) => {
      const row = asRecord(item)
      return {
        key: textOf(row, '', 'key'),
        name: textOf(row, '未命名统计', 'name'),
        icon: textOf(row, '', 'icon'),
        count: numberOf(row, 'count')
      }
    })
  } else if (statsResult.reason instanceof Error && statsResult.reason.message) {
    error.value = errorText(statsResult.reason)
  }
  if (navResult.status === 'fulfilled') navItems.value = navResult.value
  if (dissertationResult.status === 'fulfilled') {
    dissertation.value = dissertationResult.value
    const stages = Array.isArray(dissertationResult.value.byStage) ? dissertationResult.value.byStage : []
    stageRows.value = stages.map((item) => {
      const row = asRecord(item)
      return {
        name: textOf(row, '未命名阶段', 'stageName', 'name'),
        count: numberOf(row, 'count')
      }
    })
  }
  loading.value = false
})

function scoreAverage(): string {
  const value = dissertation.value?.score?.average
  return value === undefined || value === null || value === '' ? '—' : String(value)
}
</script>

<template>
  <div>
    <div class="page-title">
      <h1>工作台</h1>
      <button class="btn sm" type="button" @click="navigate('/papers')">查看论文列表</button>
    </div>

    <div v-if="error" class="error-box" role="alert">{{ error }}</div>
    <div v-if="loading" class="card card-pad empty">正在加载概览数据…</div>

    <template v-else>
      <div class="stat-grid">
        <div v-for="card in cards" :key="card.key || card.name" class="card stat-card">
          <div class="label">{{ card.name }}</div>
          <div class="value">{{ card.count }}</div>
        </div>
        <div v-if="!cards.length" class="card card-pad muted">当前账号暂无可展示的统计卡片。</div>
      </div>

      <div class="dash-grid">
        <section class="card panel">
          <div class="panel-head">
            <h2>导航示例</h2>
            <span class="small muted">来自 /api/nav</span>
          </div>
          <div v-if="navItems.length">
            <div v-for="item in navItems" :key="item.key" class="nav-example">
              <span>{{ item.name }}</span>
              <span class="key">{{ item.key }}</span>
            </div>
          </div>
          <div v-else class="empty">当前账号暂无可见菜单。</div>
        </section>

        <section class="card panel">
          <div class="panel-head">
            <h2>毕业论文概况</h2>
            <span class="small muted">来自 /api/admin/dissertation/stats</span>
          </div>
          <template v-if="dissertation">
            <div class="stat-grid" style="margin-bottom: 12px">
              <div class="stat-card" style="padding: 12px 14px">
                <div class="label">论文总数</div>
                <div class="value">{{ dissertation.total ?? 0 }}</div>
              </div>
              <div class="stat-card" style="padding: 12px 14px">
                <div class="label">已评成绩</div>
                <div class="value">{{ dissertation.score?.count ?? 0 }}</div>
              </div>
              <div class="stat-card" style="padding: 12px 14px">
                <div class="label">平均成绩</div>
                <div class="value">{{ scoreAverage() }}</div>
              </div>
              <div class="stat-card" style="padding: 12px 14px">
                <div class="label">逾期数量</div>
                <div class="value">{{ dissertation.overdue ?? 0 }}</div>
              </div>
            </div>
            <div v-if="stageRows.length" class="row wrap">
              <span v-for="row in stageRows" :key="row.name" class="badge grey">
                {{ row.name }} {{ row.count }}
              </span>
            </div>
          </template>
          <div v-else class="empty">没有管理端统计权限，或统计加载失败。</div>
        </section>
      </div>
    </template>
  </div>
</template>
