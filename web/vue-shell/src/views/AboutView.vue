<!-- 使用说明：介绍示例壳的定位、扩展新页面的方式与接口复用方法。 -->
<script setup lang="ts">
import { navigate } from '../main'
</script>

<template>
  <div class="prose">
    <div class="page-title">
      <h1>使用说明</h1>
      <button class="btn sm" type="button" @click="navigate('/dashboard')">返回工作台</button>
    </div>

    <div class="card card-pad">
      <p>
        这里是一套可供毕业设计演示的 Vue 页面模板，用来展示如何在现有系统上补充 Vue 页面。
        它保留了自己的入口与构建配置，可以单独启动调试，也可以把做好的页面逐步并入日常使用；
        原有前端不受影响，两边共用同一套登录状态与业务接口。
      </p>

      <h2>扩展一个新页面</h2>
      <ul>
        <li>在 <span class="code-line">src/views</span> 下新建 <span class="code-line">.vue</span> 文件，用 <span class="code-line">&lt;script setup lang="ts"&gt;</span> 编写页面逻辑与数据请求。</li>
        <li>在 <span class="code-line">src/main.ts</span> 的路由表中登记路径，例如 <span class="code-line">#/reports</span>，再在 <span class="code-line">src/App.vue</span> 的侧边栏与页面区域补上入口。</li>
        <li>样式沿用 <span class="code-line">src/styles.css</span> 里的颜色变量、卡片和按钮类，顶栏切换深浅色时新页面会自动跟随。</li>
      </ul>

      <h2>复用现有接口</h2>
      <p>
        <span class="code-line">src/api.ts</span> 已经把常用的请求集中封装好：登录令牌保存在本地存储中，
        每次请求自动附带，遇到登录失效会清除令牌并回到登录页；服务端返回的 <span class="code-line">message</span>
        字段会直接转成页面上的错误提示。工作台和论文列表分别使用了概览统计、导航菜单、论文统计与论文分页接口，
        需要接入其他功能时，照着同一种写法补充请求函数即可。
      </p>

      <h2>展示内容的安全约定</h2>
      <p>
        页面上的数据统一通过模板插值输出，例如 <code class="code-line" v-pre>{{ title }}</code>，
        由 Vue 自动完成转义；这里不直接插入原始页面结构，
        避免把接口返回的文字当成标签来执行。
      </p>
    </div>
  </div>
</template>
