/** 教师端 Vite 构建配置：按环境决定挂载基路径，独立开发端口 8081。 */
import { defineConfig, loadEnv } from 'vite'

/** 教师端页面；合并端口模式下通过 IMS_PORTAL_MOUNT=teacher 挂载在 /teacher/ 下。 */
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, '.', '')
  return {
    base: env.IMS_PORTAL_MOUNT === 'teacher' ? '/teacher/' : '/',
    server: {
      port: 8081,
      fs: { allow: ['..'] }
    },
    build: {
      outDir: 'dist',
      emptyOutDir: true,
      sourcemap: false
    }
  }
})
