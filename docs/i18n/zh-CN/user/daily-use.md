# 日常使用

[English](../../../user/daily-use.md)

每个对话属于选定的工作区，并保存自己的历史记录。
选择已有对话可以继续交流，点击**新会话**可以开始一段独立的对话。
修改默认模型只影响新对话。

使用停止按钮取消正在生成的回复，等状态稳定后再重试。
只关闭标签页不会取消工作。取消前可能已经发生文件修改，
重复任务前请先检查工作目录。

登录同一 Host 的浏览器共享工作台。可以在一个窗口开始草稿，在另一个窗口批准工具调用。
刷新页面和新开标签页会使用当前浏览器的 Cookie。
如果清除了 Cookie 或丢失了链接，运行 `rsi web` 获取新链接。
每个链接只能使用一次，十分钟后过期。

如果已撤销本地浏览器设备且希望恢复访问，请先结束所有连接到该 Host 的客户端中的工作。
运行 `rsi host stop` 会断开这些客户端。随后运行 `rsi web`，重新启动 Host 并授权新凭据。
仅停止 Web 监听器会保留设备的撤销状态。
详见 [Web 启动契约](../../../../apps/serve/README.md)。

## 停止与切换界面

Windows 和 Linux 上使用同一组配置、状态目录的应用共享常驻 Host。
TUI、Web 和 Desktop 可以同时运行。关闭界面只断开该客户端，
不会停止 Host，也不会取消其他客户端的回复。
退出终端界面时请按 Ctrl+C，并等待清理完成。

`rsi web` 打开新的启动链接后返回。`rsi web status` 查看浏览器 listener，
`rsi web stop` 停止该 listener。`rsi host stop` 停止共享 Host，
并断开它的所有客户端。
详见 [Host 所有权契约](../../../../crates/rsi/core/README.md)。

设备管理同样连接共享 Host。例如在 PowerShell 中执行：

<!-- rsi-example id=devices-windows platform=windows -->
```powershell
rsi devices list
```

随后把列出的设备 ID 传给 `rsi devices revoke DEVICE_ID`。
不要把设备注册回执贴到公开问题中，它可能包含令牌。

## 查找数据

运行 `rsi config paths` 可查看最终选中的配置、数据、状态、缓存和临时目录，
不会创建这些目录。加上 `--legacy` 可报告已知旧凭据路径是否存在，
不会读取或导入其内容。

所有平台都在对应 XDG 根目录下使用 `rsiversi`，默认位置位于用户主目录内。
绝对路径形式的 `XDG_CONFIG_HOME`、`XDG_DATA_HOME`、`XDG_STATE_HOME`
和 `XDG_CACHE_HOME` 覆盖各自的父目录；空值使用默认位置，相对值被忽略并报告。
`--config-home`、`--data-home`、`--state-home`、`--cache-home` 和 `--tmp-home`
直接选择最终路径，不追加目录名；相对命令行路径按调用者工作目录解析。
备份配置、数据和状态前先停止 Host，并妥善保管凭据。
旧 `rsi` 目录不会被自动导入或删除。不要为修复构建失败而删除这些目录，
构建产物位于仓库的 `target` 下。

精确的路径解析规则由 [Host 路径契约](../../../../crates/rsi/core/docs/launch.md)定义。
