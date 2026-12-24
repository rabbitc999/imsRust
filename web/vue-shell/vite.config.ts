/** Vue 示例壳构建配置：相对路径产物便于由现有服务直接托管。 */
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

/** 开发期将 /api 代理到本地 8080 后端，产物使用相对路径便于静态托管。 */
export default defineConfig({
  base: './',
  plugins: [vue()],
  server: {
    port: 8083,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:8080',
        changeOrigin: true
      }
    }
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false
  }
})
