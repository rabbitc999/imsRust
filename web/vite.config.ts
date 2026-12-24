import { defineConfig, loadEnv } from 'vite'

/** 开发期把接口代理到本机后端；生产构建产物由 Rust 服务直接托管。 */
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, '.', '')
  return {
    base: env.IMS_PORTAL_MOUNT === 'admin' ? '/admin/' : '/',
    server: {
      port: 5173,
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
  }
})
