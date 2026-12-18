# 更新日志

本文件记录每个版本中用户能感知到的变化。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循[语义化版本](https://semver.org/lang/zh-CN/)，规则见 [docs/RELEASING.md](docs/RELEASING.md)。

每个 PR 把自己的变化写进 `Unreleased`；发版时把它改名为新版本号。

## [Unreleased]

### 新增

- 服务器侧边栏：保存的 SSH 主机按分组列在窗口左侧（自动带上 `~/.ssh/config` 里的主机），绿点 / 红点显示在线状态；双击连接，登录后自动打开文件浏览和资源监控；右键可改分组、移除、添加服务器。Cmd+B（其他系统 Ctrl+Shift+B）显示 / 隐藏。
- 常用命令向导：ssh、scp、tar、docker run、git、find 填表生成命令，逐段解释参数，回车放到提示符（Cmd+Shift+E / Ctrl+Shift+E）。
- 开源：以 GPL-3.0-or-later 许可证发布。
- 修复：zsh 提示符在显示后又被重绘（如 oh-my-zsh 稍后补上 git 分支）时，输入提示把提示符的一部分当成已输入的内容。
- 修复：设置页改某项后，配置模板里同名的注释示例行一并去掉，不再和新值重复。
- 输入提示也补全文件路径：历史里没有匹配时，灰字提示正在输入的文件或目录名，按 → 接受。
- 修复：zsh 没有 .zshrc（或 .zshrc 里没有绑定按键）时，输入提示不出现。
- 配色画廊：在命令面板里浏览 300 多套内置配色和插件配色，上下键实时预览，回车保存。
- 无障碍：读屏软件（VoiceOver、讲述人 / NVDA、Orca）可读终端文字、光标行、命令列表、表格和命令面板，命令结束时朗读结果；高对比度配色跟随系统或手动开关。
- 窗口程序：GPU 渲染（Metal / Vulkan / DX12）、HiDPI、中文字体自动回退、输入法（IME）、粘贴；打包成 macOS 应用。
- 选区与复制：拖选、双击选词、三击选行、Alt 矩形选择；鼠标上报；同步更新超时保护。
- 命令块：zsh / fish / PowerShell 自动注入 shell 集成，状态竖条，点击选中输出，复制上一条输出，在提示符间跳转；折叠命令输出；窗口改宽度后命令块仍在原位。
- 多标签和分屏；重开后恢复标签、分屏、目录和 SSH 窗格。
- 回滚区搜索：Cmd+F，高亮，上一个 / 下一个，正则。
- 命令面板；菜单显示快捷键，右键菜单，拖放文件。
- 配置：TOML 设置颜色主题、字体、快捷键，修改后立即生效；内置配色方案；首次启动可导入 iTerm2、WezTerm、Alacritty 的设置。
- 命令输出变表格：识别 ls、ps、docker ps、lsof、netstat、ss、JSON、CSV 等输出，支持排序、筛选和行操作。
- SSH：读取 `~/.ssh/config` 列出连接，`shellscape ssh <host>` 打开远程标签，ProxyJump，同一目标复用一条连接，连接菜单。
- 远程文件：SFTP 浏览、预览、上传下载目录，拖放上传；远程文件浏览窗格；表格里直接打开远程文件。
- 远程资源监控：在 SSH 窗格旁显示服务器 CPU、内存等，服务器上不用装任何东西。
- Cmd+点击打开链接：网址、OSC 8 超链接和文件路径。
- 所有窗格、标签、窗口和 SSH 会话共享命令历史。
- Windows 和 Linux：PowerShell 集成，各平台默认字体，Wayland 剪贴板。
- WASM 插件：给命令面板加命令、把输出解析成表格、提供配色；沙箱运行，用到时才加载；附示例插件和文档。
- 工程：macOS / Windows / Linux 三端 CI，Dependabot 依赖更新，开发和发版文档。
