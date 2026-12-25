# CopperCore agent 指南

## Agent 调试入口

优先使用 `cglctl schema --json` 发现命令，不要为了查看宿主状态、日志或实例而截屏。Windows 找不到命令时，查询 HKCU / HKLM 的 `Software\Microsoft\Windows\CurrentVersion\App Paths\cglctl.exe` 默认值，或从 CopperGolem 安装目录运行 `cglctl.exe`。开发构建可用 `target/release/cglctl.exe --launcher <启动器绝对路径> --profile <隔离目录>`。

先运行 `host status`；使用 `instance list` 返回的稳定 ID 调用 `game launch --instance <ID> --arg=<单个参数>`。每个参数单独传入；`accepted` 只表示宿主接受启动，请再查 `game status`。超时后用 `request get <原请求 ID>` 查询，不要盲目重复启动。开发模块用 `module deploy windows <包> --data-dir <隔离目录>` 或 `module deploy android <包> --serial <设备>`，在 CopperCore 源码目录运行。
