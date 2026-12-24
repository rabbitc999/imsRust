/** 教师端入口：先恢复主题，再启动 Hash 路由；路由层负责加载文案、登录守卫与视图挂载。 */
import './styles/main.css'
import { initShell } from './ui/shell'
import { startRouter } from './router'

initShell()
startRouter()
