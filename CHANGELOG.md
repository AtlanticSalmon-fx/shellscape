# 更新日志

本文件记录每个版本中用户能感知到的变化。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循[语义化版本](https://semver.org/lang/zh-CN/)，规则见 [docs/RELEASING.md](docs/RELEASING.md)。

每个 PR 把自己的变化写进 `Unreleased`；发版时把它改名为新版本号。

## [Unreleased]

- 修复：命令输出超过回滚行数（默认 1 万行，比如 `seq 1 50000`）时整个窗口会崩溃。现在能正常显示，复制输出得到还留在回滚区里的部分。
- 修复：关掉 SSH 标签、资源监控或文件浏览面板后，它们在后台一直运行，占着内存和服务器上的 shell。现在关掉就结束。
- 修复：向远程程序粘贴几 MB 文字时，这个标签可能卡死。
- 远程程序刷屏比终端显示得快时，会让它等一等，不再把来不及显示的输出全堆在内存里。

## [0.1.0] - 2026-12-24

第一个公开版本。Shellscape 是给每天和服务器打交道的人用的终端：命令驱动，图形增强，连上远程也像在本地一样好用。

**安装包还没有签名**，第一次打开时系统会提示“未知开发者”，打开方法见[安装说明](https://github.com/AtlanticSalmon-fx/shellscape/blob/main/docs/INSTALL.md)。Windows 版只在云端机器上自动试过，独立显卡、高分屏和中文输入法还没有在真实的 Windows 电脑上试过，遇到问题请[提 issue](https://github.com/AtlanticSalmon-fx/shellscape/issues)。

### 远程服务器

- 服务器侧边栏：分组列出 SSH 主机（自动带上 `~/.ssh/config`），显示是否在线，双击连接并打开文件浏览和资源监控。
- 远程文件：浏览、预览、改名、删除，上传下载整个目录，拖放上传；显示进度，可以取消。
- 资源监控：CPU、内存、网络、磁盘、进程；支持 Linux 和 macOS 服务器。
- 支持跳板机（ProxyJump），同一台服务器的标签共用一条连接，断线自动重连。
- 服务器上什么都不用装。

### 命令和输出

- 命令卡片：每条命令是一块，可以折叠、复制、重跑；失败的标红并显示退出码。zsh、fish、PowerShell 自动生效，bash 加一行配置。
- 输出变表格：`ls`、`ps`、`docker ps`、`kubectl get`、`df`、`lsof`、JSON、CSV 等可以排序、筛选，直接对某一行操作。
- 预览面板：图片、Markdown、JSON、CSV、日志，本地和远程文件都行。
- 终端里直接显示图片（iTerm2、kitty、sixel 协议）。

### 输入

- 按历史命令和文件路径给出灰字提示，多个匹配时弹出可点击的补全菜单。
- 常用命令向导：ssh、scp、tar、docker run、git、find 填表生成命令，逐段解释参数。
- 所有标签、窗口和 SSH 会话共享命令历史，可模糊搜索。

### 界面

- 多标签、分屏、会话恢复、滚动搜索（支持正则）、命令面板、下拉终端快捷键。
- 可视化设置页；300 多套配色，边选边预览；快捷键都可以改。
- 首次启动自动导入 iTerm2、WezTerm、Alacritty 的设置。
- 插件和主题市场；插件在沙箱里运行，不能读写文件和联网。
- 支持读屏软件（VoiceOver、讲述人 / NVDA、Orca）和高对比度。
- GPU 渲染，支持中文输入法和中文字体自动回退。

### 已知限制

- 没有自动更新。
- Linux 没有原生菜单和右键菜单（右键是粘贴），用命令面板代替；Wayland 下不支持全局快捷键。
- 不能把远程文件直接拖到 Finder 或资源管理器，请用文件面板的下载。
- 没有 Windows ARM 和 Linux ARM 安装包。
