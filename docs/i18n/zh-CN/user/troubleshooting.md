# 故障排查

[English](../../../user/troubleshooting.md)

本页涵盖源码安装和本地 Web/TUI/Desktop。先查看启动终端中的完整错误。
反馈问题时提供系统、Shell、源码版本和执行命令，
并移除 API 密钥、启动票据和设备令牌。

| 现象 | 下一步 |
| --- | --- |
| 缺少可选包 | 使用 `rsi plugin install NAME` 或显式本地包安装，详见[安装说明](source-install.md)。 |
| 缺少源码构建依赖 | 按[安装说明](source-install.md)安装对应产物的构建依赖，再次运行构建。 |
| PowerShell 拒绝脚本 | 使用[安装说明](source-install.md)中的进程级命令；组织策略可能需要管理员处理。 |
| Node 或 pnpm 版本不对 | 构建 Web 前选择 Web 包及锁文件声明的版本。 |
| 路径过长 | 把 Git 仓库放到本地 NTFS 的较短路径，检查 Git 长路径配置与系统策略。脚本不会修改它们。 |
| 构建失败 | 查看构建工具输出或源码构建的有界诊断。watch 构建失败会保留上一份已准入的包。 |
| 端口占用或访问被拒绝 | 停止之前的实例，或给 Web 传入 `--port 0` 自动选择空闲端口，再使用新打印的地址。 |
| 浏览器没有打开 | 复制完整启动链接，也可以使用 `--no-open`。首次登录不能只复制域名和端口。 |
| 登录链接失效 | 再次运行 `rsi web` 获取新链接。票据只能使用一次，十分钟后过期，详见 [Web 启动契约](../../../../apps/serve/README.md)。 |
| 配置界面只读 | 通过当前本机启动链接重新进入；远程设备需要明确的配置授权。 |
| 没有默认模型 | 在**设置 → 模型**中选择**新建会话默认模型**，然后新建会话。列表为空时先[配置服务商](model-setup.md)。 |
| 认证被拒绝 | 核对 API 地址和**密钥名称**，确认服务商是否接受该密钥。 |
| 未知模型或协议错误 | 向服务商核对准确的模型标识、接口地址和协议。 |
| Host 已被占用 | 普通应用共享常驻 Host；维护前使用相同 home 选项运行 `rsi host stop`。不要删除所有者锁，详见 [Host 所有权](../../../../crates/rsi/service-host/README.md)。 |
| TUI 拒绝 mintty/conhost | 在 Windows Terminal 中打开 PowerShell 或 Git Bash，不要套用 winpty，详见[终端要求](../../../../apps/terminal/README.md)。 |
| 工作目录被拒绝 | 在 Windows 上，选择固定本地磁盘中的文件夹，避开网络路径和目录联接。私有状态所在的卷须支持持久访问控制列表（ACL）。详见[平台支持](../../../../crates/rsi/README.md)。 |

## Windows 能力限制

Web、TUI、Desktop 和 ACP 共享常驻 [Service Host](../../../../crates/rsi/core/README.md)。

标准 Agent 可以通过管道运行受限 PowerShell 命令。工作区可写模式允许在选定目录中写入，
仍受该目录已有 ACL 约束；只读模式禁止这类写入。两种模式均使用受限令牌，并沿用宿主网络。
受限模式暂不提供交互式 PTY。[工作区审阅](../../../../crates/rsi/workspace-review/README.md)
以只读权限运行 Git 来列出本地文件。请检查 Git 是否可用，以及所选目录是否位于仓库中。

Web 手动终端通过 ConPTY 运行原生 PowerShell，使用当前用户的操作系统权限，
并在终端底部显示。Agent 权限不变。支持交互输入、调整尺寸和进程树清理。

Windows 和 Linux 的本地命令完整输出使用同一套尽力而为的 Spill 缓存。
缓存可能过期；locator 可用时，可通过输出卡片或 `output_read` 取回内容。

Linux SSH 目标、Browser/Automation 和 MCP Profile 管理仍不在本轮 Windows 支持范围内。
界面上的部分操作可能返回明确的不可用提示。
需要这些 Linux 工作流时请使用 Linux/WSL，不要把 Windows 构建成功理解为全部能力都已对齐。
