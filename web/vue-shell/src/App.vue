<!-- 应用外壳：未登录时展示登录页，登录后提供侧边导航、顶栏与页面切换。 -->
<script setup lang="ts">
import { computed, ref } from 'vue'
import { clearAuth, getCurrentUser, getToken } from './api'
import { navigate, route } from './main'
import { t } from './i18n'
import type { RoutePath } from './main'
import LoginView from './views/LoginView.vue'
import DashboardView from './views/DashboardView.vue'
import PapersView from './views/PapersView.vue'
import AboutView from './views/AboutView.vue'

/** 示例壳自身的导航项，与后端菜单仅作对照展示。 */
const NAV: { path: RoutePath; label: string }[] = [
  { path: '/dashboard', label: '工作台' },
  { path: '/papers', label: '论文列表' },
  { path: '/about', label: '使用说明' }
]

const user = ref(getCurrentUser())
const theme = ref(localStorage.getItem('ims_theme') === 'dark' ? 'dark' : 'light')

function applyTheme(): void {
  document.documentElement.dataset.theme = theme.value
  localStorage.setItem('ims_theme', theme.value)
}
applyTheme()

function toggleTheme(): void {
  theme.value = theme.value === 'dark' ? 'light' : 'dark'
  applyTheme()
}

const isLogin = computed(() => route.value === '/login' || !getToken())
const title = computed(() => NAV.find((item) => item.path === route.value)?.label ?? t('project.name'))
const displayName = computed(() => user.value?.displayName || user.value?.name || user.value?.username || '当前账号')

function onLogin(): void {
  user.value = getCurrentUser()
}

function logout(): void {
  clearAuth()
  user.value = null
  navigate('/login')
}
</script>

<template>
  <LoginView v-if="isLogin" @logged-in="onLogin" />
  <div v-else class="app-shell">
    <aside class="sidebar">
      <div class="sidebar-brand">{{ t('project.name') }}</div>
      <nav class="sidebar-nav">
        <div class="nav-group">页面示例</div>
        <button
          v-for="item in NAV"
          :key="item.path"
          type="button"
          class="nav-link"
          :class="{ on: route === item.path }"
          @click="navigate(item.path)"
        >
          {{ item.label }}
        </button>
      </nav>
      <div class="sidebar-foot">Vue 页面模板，可按需扩展</div>
    </aside>
    <div class="main-area">
      <header class="topbar">
        <h2>{{ title }}</h2>
        <div class="grow"></div>
        <button class="btn sm ghost" type="button" @click="toggleTheme">
          {{ theme === 'dark' ? '切换浅色' : '切换深色' }}
        </button>
        <div class="avatar">{{ displayName.slice(0, 1) }}</div>
        <span class="small">{{ displayName }}</span>
        <button class="btn sm ghost" type="button" @click="logout">退出</button>
      </header>
      <main class="page-body">
        <DashboardView v-if="route === '/dashboard'" />
        <PapersView v-else-if="route === '/papers'" />
        <AboutView v-else-if="route === '/about'" />
      </main>
    </div>
  </div>
</template>
