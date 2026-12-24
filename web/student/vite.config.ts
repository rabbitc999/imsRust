/** 学生端 Vite 构建配置：按环境决定挂载基路径，独立开发端口 8082。 */
import { defineConfig, loadEnv } from 'vite'

/** 学生端页面；合并端口模式下通过 IMS_PORTAL_MOUNT=student 挂载在 /student/ 下。 */
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, '.', '')
  return {
    base: env.IMS_PORTAL_MOUNT === 'student' ? '/student/' : '/',
    server: {
      port: 8082,
      fs: { allow: ['..'] }
    },
    build: {
      outDir: 'dist',
      emptyOutDir: true,
      sourcemap: false
    }
  }
})
