<p align="center">
  <img src="apps/web/public/logo.svg" alt="RSIversi" width="160">
</p>

# RSIversi

[English](README.md) | 简体中文

RSIversi 是基于 Rust 构建的**可塑、自演进智能体运行环境（Malleable, Self-Evolving Agentic Operating Environment）**，
底层采用 **Everything is a plugin（一切皆插件）** 的动态能力内核。

接入模型服务，在工作区中与 Agent（智能体）深度协作，并在**运行过程中实时扩展工具、工作流、运行时组合与定制化 UI 界面**，无需重启会话或受制于静态前端配对锁。你可以直接使用内置的多端应用，也可以用职责独立、边界清晰的 Rust 组件组装自己的智能体产品。

RSIversi 目前处于**预发布阶段**。API、插件契约和保存格式都可能变化，不保证向后兼容性。

## 项目定位与愿景

传统编码代理往往在编译期固化提示词循环、工具集与单一聊天窗口；RSIversi 则面向**运行时动态可塑性与闭环能力自演进（Recursive Self-Improvement）**而设计：

- **可热扩展的插件化能力内核**：模型适配器、Agent 内核、上下文构建器、工具提供方、工作流引擎乃至前端插槽贡献，全部是受 [`rsi-meta`](crates/rsi-meta/README.md) 生命周期代数管理的普通插件。
- 按任务为 Agent 选择沙箱模式和审批策略。开发者预览版中的工具和插件可以访问工作区，接入凭据前请阅读[安全使用说明](SAFETY.md)。
- **面向自演进的闭环工作台**：依托同一常驻 Host 的多端同步与实时插槽（`SlotRegistry`）热插拔能力，人类与 Agent 可以将高频工程摩擦沉淀为经验证的原生工具、技能、工作流与专属交互面板。

## 在工作区中与 Agent 协作

- 通过流式模型调用与原生编码检索工具（`read`、`write`、`edit`、`glob`、`grep`、`apply_patch`、`file_read`、`directory_list`、`present`）以及受限 Shell 和后台任务完成复杂研发工作，行为严格受所选沙箱模式和平台能力约束。
- 用项目指令和可复用的 Skills（技能）指导 Agent，支持多层子 Agent 树并发委派与最多 1,024 个注册工具的动态装配。
- 持久保存对话轨迹，支持从任意轮次分叉（Fork）会话、流式导出 Markdown 或 JSON 记录，并在多端无缝恢复上下文。

你可以选择 [Web 界面](apps/serve/README.md#local-web-launch)、
[全屏 TUI](apps/terminal/README.md) 或
[Linux/Windows 桌面应用](apps/desktop/README.md)。
脚本调用或与其他客户端集成时，可使用[无界面模式（Headless）](apps/terminal/docs/line-application.md)
或 [ACP](apps/acp/README.md)。

可选的[工作流](examples/rsi/workflow/README.md)通过 JavaScript 协调 Agent 任务。
使用前需要在宿主组合配置（Host Profile）中显式启用 Node 运行时，并选择 `workflow` Agent 预设。

## Everything is a plugin

模型适配器、Agent 内核、上下文构建器、会话存储和应用的运行时组件，
都是普通的 `rsi-meta` 插件。Profile 负责组合这些实现，Agent 预设选择 Agent 可用的贡献项。
自定义实现与内置实现使用相同的公开契约。

插件是运行时生命周期与组合的单位。工具、命令和提示词片段是由插件注册的贡献项；
协议定义和纯逻辑仍是普通库。运行时基础层因此独立于模型适配器、Agent 语义和应用策略。
具体契约见[组合基础层](crates/rsi-meta/README.md)。

## 快速开始

请从 Git 工作副本构建。先安装 Git、Rustup，
并按照[源码安装教程](docs/i18n/zh-CN/user/source-install.md)准备所在平台的编译依赖。

<!-- rsi-example id=install-clone platform=all -->
```bash
git clone https://github.com/wowfun/rsiversi.git
cd rsiversi
```

Windows 使用 Windows 11 24H2 或更新版本的 x64 系统，
将仓库放在固定本地 NTFS 磁盘上，然后在 PowerShell 中执行：

<!-- rsi-example id=install-windows platform=windows -->
```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\install.ps1
```

也可以在 Windows Git Bash 中执行：

<!-- rsi-example id=install-git-bash platform=git-bash -->
```bash
bash scripts/install.sh
```

Linux 或 WSL：

<!-- rsi-example id=install-bash platform=linux -->
```bash
bash scripts/install.sh
```

重启终端应用，运行 `rsi` 使用 TUI。Windows 与 Linux/WSL 均默认安装到 `<home>/.local`（Windows 取系统 Known Folder `UserProfile`，Linux/WSL 取 `$HOME`），并将运行目录统一保存在 `<home>/.config/rsiversi`、`<home>/.local/share/rsiversi`、`<home>/.local/state/rsiversi` 与 `<home>/.cache/rsiversi`。

### 安装 Web 界面

Web 界面作为独立包分发，不随核心可执行文件重新编译。

若已在[启动配置](crates/rsi/core/docs/launch.md)中配置受信任的签名包仓库 `[repository]`：

<!-- rsi-example id=install-web-repo platform=all -->
```bash
rsi plugin install web
rsi web
```

或从当前源码仓库本地构建并安装 Web 包（需要 Node.js 22.18+）：

<!-- rsi-example id=install-web-windows platform=windows -->
```powershell
npm ci --ignore-scripts --prefix apps/web
node apps/devtools/build.mjs web "$PWD/.local/packages/web"
rsi plugin install --local "$PWD/.local/packages/web"
rsi web
```

<!-- rsi-example id=install-web-linux platform=linux -->
```bash
npm ci --ignore-scripts --prefix apps/web
node apps/devtools/build.mjs web "$PWD/.local/packages/web"
rsi plugin install --local "$PWD/.local/packages/web"
rsi web
```

浏览器启动器打开一次性登录链接后返回，共享 Host 继续为其他界面服务。
`rsi --help` 显示命令概览，`rsi APPLICATION --help` 显示对应应用的详细参数。
安装时会保存独立卸载脚本，普通卸载保留用户数据；清理可能被多个安装共享的配置、状态和缓存目录 前，
请阅读[卸载与清理运行数据](docs/i18n/zh-CN/user/source-install.md#卸载与清理运行数据)。

在 **Settings → Models & access** 中，先保存凭据，再配置对应的模型服务，最后选择默认模型。
随后新建对话并选择工作目录。[完成第一次对话](docs/i18n/zh-CN/user/first-conversation.md)
会引导你完成配置，并说明如何返回已保存的对话。

Windows 当前支持对话、模型配置、历史记录和原生文件访问。
受限命令执行及浏览器与部署检查功能（Browser/Deploy Check）需要 Linux/WSL。
Windows 和 Linux 上的各界面共享同一个常驻 Host。
详情见[平台限制与排障](docs/i18n/zh-CN/user/troubleshooting.md)。

## 扩展 RSIversi

- 添加项目指令和[技能](crates/rsi-agent/workspace-context/README.md)，让 Agent 遵循可复用的操作流程，无需编写运行时插件。
- 通过可选的 [MCP 集成](crates/rsi-mcp/README.md)接入外部工具和资源。
- 用 [Agent 预设](crates/rsi-agent/presets/README.md)定制 Agent 的贡献项，
  用 [Host 和 Application Profile](crates/rsi/docs/subsystems/composition-and-profiles.md)组合服务与应用。
- 将 Rust 插件作为源码组件静态链接，或编写原生工具扩展（addon）。
  [扩展生成器](crates/tools/rsi-xtask/README.md)可在 Linux/WSL 上为这两种方式创建独立工作空间。
  源码组件重新构建后生效；原生扩展使用显式的 Native ABI 和 Portable 契约。

如果要构建自己的 Rust 应用，可以通过 [Host SDK](crates/rsi-host/README.md)
显式注册所需插件，并用选定的组件启动 Profile。

## 开发

[开发指南（英文）](docs/development.md)介绍了如何在 Windows 或 Linux/WSL 上运行标准产品的 debug 构建，
并使用 Web 热更新。Linux/WSL 还提供显式 fixture 工具，用于无需密钥的检查。仅构建和桌面开发见
[源码安装教程](docs/i18n/zh-CN/user/source-install.md)。

[仓库架构（英文）](docs/architecture.md)定义职责归属和依赖方向。
各产品在自己的目录下维护公开契约、安装、安全和验证文档。
