<!-- 登录页：演示账号密码提交、令牌保存与错误提示。 -->
<script setup lang="ts">
import { ref } from 'vue'
import { errorText, login, saveAuth } from '../api'
import { navigate } from '../main'

const emit = defineEmits<{ 'logged-in': [] }>()

const username = ref('')
const password = ref('')
const error = ref('')
const loading = ref(false)

async function submit(): Promise<void> {
  error.value = ''
  loading.value = true
  try {
    const result = await login(username.value.trim(), password.value)
    saveAuth(result.token, result.user)
    emit('logged-in')
    navigate('/dashboard')
  } catch (cause) {
    error.value = errorText(cause)
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <div class="login-page">
    <div class="card login-card">
      <h1>信息管理系统</h1>
      <p class="sub">请使用账号登录，进入页面模板示例</p>
      <div v-if="error" class="error-box" role="alert">{{ error }}</div>
      <form @submit.prevent="submit">
        <div class="field">
          <label for="login-username">账号</label>
          <input
            id="login-username"
            v-model="username"
            class="input"
            name="username"
            autocomplete="username"
            maxlength="64"
            placeholder="请输入账号"
            required
          />
        </div>
        <div class="field">
          <label for="login-password">密码</label>
          <input
            id="login-password"
            v-model="password"
            class="input"
            type="password"
            name="password"
            autocomplete="current-password"
            placeholder="请输入密码"
            required
          />
        </div>
        <button class="btn primary" type="submit" style="width: 100%" :disabled="loading">
          {{ loading ? '登录中…' : '登录' }}
        </button>
      </form>
    </div>
  </div>
</template>
