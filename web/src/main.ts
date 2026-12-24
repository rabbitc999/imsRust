/** 应用入口：先恢复主题并挂载全局提示容器，再启动 hash 路由与登录守卫。 */
import './styles/main.css'
import { initShell } from './ui/shell'
import { startRouter } from './router'

initShell()
startRouter()
