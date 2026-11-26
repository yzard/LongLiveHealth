# Web GUI

Web GUI 嵌入 `backend_api` 二进制，随 `longlivehealth-backend-api` 镜像交付。保持现有 Caddy 配置，打开 `https://你的服务器/` 即可；无需前端容器或网页文件挂载。本地直接运行 API 时，也可打开其 HTTP 监听地址。

## 登录和功能

使用服务器管理员创建的同一账户。页面只连接当前服务器，不要求输入另一地址。会话保存在页面内存中；刷新或关闭页面需要重新登录。Settings 显示服务器、账户、过期时间、时区及分析开关。

首次使用管理员账户时，页面要求更改初始密码。更改后请用新密码重新登录。

- Blood Work 显示已归档报告、提交状态、原始数值、标准化数值、参考区间和提取证据。PNG、JPEG 和 PDF 支持预览，HEIC 和 HEIF 支持原件下载。
- Health 显示移动端同步覆盖情况。选择 Browse measurements 打开 Device trends，按来源和分量查看最近 30 天的测量范围。
- Data 支持来源别名、活动文件导入和归档导出。日志、睡眠和复核页面支持编辑个人记录。
- Insights 支持运行血脂分析、查看输入快照和重试失败的分析。服务器关闭分析时，用户仍可浏览历史结果。

报告导入、化验结果审核以及 Apple Health 和 Health Connect 同步由移动端完成。

浏览器请求不经过官方服务器、CDN 或第三方网页服务。AI 请求由 API 使用管理员配置的服务处理。浏览器页面范围不构成新的只读账户权限。

## 构建和验证

`./build_docker.sh` 需要 Docker、Python 及 Node.js 22+。网页为原生 ES modules，无 npm 运行依赖或打包步骤。脚本执行网页客户端测试与语法检查，Docker builder 执行 Rust 格式、Clippy、全部测试和 release 构建。

```bash
node --test tests/frontend/*.mjs
./build_docker.sh refactor-web
LONGLIVEHEALTH_API_IMAGE=longlivehealth-backend-api:refactor-web python3 tests/docker/deployment.py
```

浏览器回归测试使用 Playwright 和已有 Chromium。可将工具安装到忽略的构建目录，然后运行独立合成部署测试；测试不会使用现有 playground 数据或用户账户。

```bash
npm install --prefix build/webgui/tooling --no-save --package-lock=false playwright@1.58.2
node build/webgui/tooling/node_modules/playwright/cli.js install chromium
LONGLIVEHEALTH_API_IMAGE=longlivehealth-backend-api:refactor-web python3 tests/docker/deployment.py --webgui build/webgui/tooling/node_modules/playwright/index.mjs
```

浏览器测试的报告、原件、认证和健康读取通过真实独立 API/Caddy。AI 排队、成功、失败和失效显示使用合成 HTTP 回复；真实后端分析的快照、模型调用与引用校验由 Rust 测试覆盖。截图保存到 `build/webgui/screenshots/`，部署证据保存到 `build/deployment-check/result.json`。
