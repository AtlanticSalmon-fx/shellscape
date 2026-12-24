# Shellscape

[![CI](https://github.com/AtlanticSalmon-fx/shellscape/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/AtlanticSalmon-fx/shellscape/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)

跨平台终端（macOS、Windows、Linux），融合终端与桌面的长处：**命令驱动，图形增强**。连上远程服务器也像在本地一样好用：文件管理、拖拽上传下载、预览、系统监控，服务器上什么都不用装；命令输出可以直接变成能排序、筛选的表格。

*A cross-platform terminal where remote servers feel local: SSH file manager, drag-and-drop transfers, previews and monitoring with nothing installed on the server, plus command output as interactive tables. Written in Rust.*

> 状态：早期版本，最新是 0.1.1；还在用 0.1.0 的请尽快升级，它有已知的安全漏洞。安装包还没有签名，Windows 版还没有经过日常使用。

## 安装

从 [Releases](https://github.com/AtlanticSalmon-fx/shellscape/releases/latest) 下载 macOS（.dmg）、Windows（setup.exe / .msi）或 Linux（.deb / .AppImage）安装包。第一次打开时系统会提示“未知开发者”，怎么打开、怎么核对文件见[安装说明](docs/INSTALL.md)。

## 从源码运行

需要 Rust 1.95+（推荐最新 stable）。

```bash
cargo run -p shellscape-app            # 打开窗口，启动默认 shell
cargo test                             # 含一个真实 PTY 的无界面集成测试
cargo run -p shellscape-term --example headless -- "ls --color=always"
```

### 打包成 macOS 应用

```bash
scripts/bundle-macos.sh            # 生成 target/release/Shellscape.app
scripts/bundle-macos.sh --install  # 同时安装到 ~/Applications，可从启动台 / Spotlight 打开
```

应用的 bundle id 固定为 `dev.shellscape.Shellscape`，系统权限和 Dock 条目都对应同一个应用。

Linux 额外依赖：一个可用的 Vulkan 或 OpenGL 驱动，以及 X11/Wayland 开发库（多数桌面发行版已自带）。

### Windows 和 Linux

- **Windows**：默认 shell 是 PowerShell 7（`pwsh.exe`），没装就用系统自带的 Windows PowerShell；通过 ConPTY 运行。命令块、当前目录、退出码同样可用（自动加载 PowerShell 集成脚本）。`Ctrl+C` 有选中文字时复制、否则中断命令，`Ctrl+V` 粘贴。默认字体依次尝试 Cascadia Mono、Consolas。Release 版不弹出控制台窗口。
- **Linux**：默认字体依次尝试 DejaVu Sans Mono、Noto Sans Mono、Liberation Mono；剪贴板在 X11 和 Wayland 下都能用。
- **桌面图标（Linux）**：把 `packaging/linux/shellscape.desktop` 复制到 `~/.local/share/applications/`，把 `packaging/icons/shellscape-256.png` 复制为 `~/.local/share/icons/hicolor/256x256/apps/shellscape.png`。

应用图标由 `scripts/make-icons.py`（需要 Pillow）生成到 `packaging/icons/`（安装包用）、`packaging/macos/`（`bundle-macos.sh` 用）和窗口标题栏图标。

## 配置

配置文件在 `~/.config/shellscape/config.toml`（Windows 是 `%APPDATA%\shellscape\config.toml`；也可以用环境变量 `SHELLSCAPE_CONFIG` 指定）。保存后立即生效，不用重启：颜色、字体、边距、快捷键马上变；shell 和回滚行数对新开的标签页生效。写错了会在右下角提示，并继续用上一份正确的设置。

```toml
scrollback = 20000

[font]
family = "JetBrains Mono"
cjk_family = "PingFang SC"   # 可选，不填会自动挑一个已安装的中文字体
size = 15
line_height = 1.25

[window]
padding = 8

[shell]
program = "/bin/zsh"

[colors]                     # 没写的颜色用默认主题
scheme = "Tokyo Night"       # 可选：先套用内置配色方案（300 多个，如 Dracula、Catppuccin Mocha、Gruvbox Dark、Solarized Dark），下面写的颜色再覆盖它
foreground = "#d8dbe0"
background = "#16181d"
cursor = "#e0e0e0"
selection = "#4a7ac0"
[colors.normal]              # black red green yellow blue magenta cyan white
red = "#cc6666"
[colors.bright]
red = "#d54e53"

[keybindings]
"cmd+shift+t" = "new-tab"           # 加一个
"cmd+d" = "none"                    # 去掉一个默认快捷键
"cmd+k" = { send = "\u000c" }       # 发送文字或控制字符给程序
```

不想记名字的话，在命令面板里搜"配色"，选"浏览配色方案（实时预览）"：上下键移动时整个窗口立刻换成那套配色，回车保存到配置文件，Esc 恢复原样。插件提供的配色也在列表里（排在最前面）。

### 从其他终端迁移

第一次启动时，如果还没有配置文件，Shellscape 会找你正在用的终端（iTerm2、WezTerm、Alacritty，几个都有时取最近改过配置的那个），把字体、配色、边距、shell、回滚行数和快捷键导入到 `config.toml`，右下角会提示导入了什么；文件开头会注明哪些设置没能导入（比如 Vi 模式快捷键）；WezTerm 的 `color_scheme` 会换成同名的内置配色方案。一个都没找到时，会写一份所有选项都注释掉的模板。

之后想重新导入：

```bash
shellscape --import iterm2      # 或 wezterm、alacritty；原文件备份为 config.toml.bak
```

快捷键写法：修饰键 `cmd`、`ctrl`、`alt`（`option`）、`shift`，加上一个键（`a`–`z`、`0`–`9`、`f1`–`f12`、`up`、`down`、`left`、`right`、`enter`、`tab`、`space`、`esc`、`backspace`、`[`、`]` 等），用 `+` 连起来。可绑定的动作：`copy` `paste` `copy-last-output` `quit` `new-tab` `close` `split-right` `split-down` `focus-left/right/up/down` `prev-tab` `next-tab` `tab-1`…`tab-9` `prompt-up` `prompt-down` `fold-last` `fold-all` `find` `find-next` `find-prev` `clear` `font-bigger` `font-smaller` `font-reset`。

其他默认快捷键（和常见终端一致）：Cmd+K 清屏并清空回滚区（保留正在输入的那一行），Cmd+= / Cmd+- / Cmd+0 放大、缩小、还原字体；其他系统是 Ctrl+Shift+K、Ctrl+= / Ctrl+- / Ctrl+0。

## 服务器侧边栏

窗口左侧列出常用服务器，按分组显示，每台前面的圆点表示在线状态（绿色能连上、红色连不上、灰色未知，比如经 ProxyJump 的主机），每分钟检测一次（只连一下 SSH 端口，不登录）。

- **双击**主机：在新标签页里连接；登录后右边自动打开文件浏览，下面是资源监控。只想要终端，右键选"只打开终端"，或在设置里关掉"双击服务器时同时打开文件和资源监控"。
- **右键**主机：连接、移到分组（可以直接输入新分组名）、从侧边栏移除；点标题栏的 **+** 添加服务器（填 `user@host:port` 或 `~/.ssh/config` 里的别名）。
- 列表存在配置目录的 `hosts.toml` 里，也可以直接编辑；`~/.ssh/config` 里的主机会自动出现在"未分组"下（移除只是隐藏，不会改你的 ssh 配置）。
- Cmd+B（其他系统 Ctrl+Shift+B）显示 / 隐藏；配置项 `[sidebar]` 里有 `show`（`auto` 有主机时显示 / `on` / `off`）、`open_tools`、`width`（字符数）。

## 标签页和分屏

| 操作 | macOS | 其他系统 |
|---|---|---|
| 新标签页 | Cmd+T | Ctrl+Shift+T |
| 左右分屏 / 上下分屏 | Cmd+D / Cmd+Shift+D | Ctrl+Shift+D / Ctrl+Shift+Alt+D |
| 关闭当前窗格（最后一个窗格会关闭标签页） | Cmd+W | Ctrl+Shift+W |
| 切到相邻窗格 | Cmd+Option+方向键（或直接点击） | Ctrl+Shift+Alt+方向键 |
| 上一个 / 下一个标签页 | Cmd+Shift+[ / ] | Ctrl+Shift+[ / ] |
| 第 N 个标签页 | Cmd+1…9（或点击标签） | Ctrl+Shift+1…9 |

新标签页和新窗格会沿用当前窗格的目录（shell 集成通过 OSC 7 上报目录）。有两个以上标签页时，顶部会出现标签栏；没有焦点的窗格，光标显示为空心框。

## 会话恢复

退出时会记下所有标签页、分屏布局、每个窗格的目录和 SSH 连接，以及窗口大小；下次打开时原样恢复（目录里重新启动 shell，SSH 窗格重新连接）。屏幕上的内容不保存。
- 关掉所有窗格再退出，下次就是一个全新的窗口。
- 用 `shellscape ssh 主机` 打开的窗口不会覆盖保存的布局。
- 不想要这个功能：配置里写 `[window]` `restore_session = false`。
- 保存位置：macOS `~/Library/Application Support/shellscape/session.json`，Linux `~/.local/state/shellscape/session.json`，Windows `%LOCALAPPDATA%\shellscape\session.json`（可用环境变量 `SHELLSCAPE_STATE_DIR` 改）。

## 链接和文件路径

按住 Cmd（其他系统按 Ctrl），鼠标移到网址或文件路径上，它会加下划线、指针变成手形，点一下就用系统默认程序打开：
- 网址：`https://`、`http://`、`ftp://`、`file://`，以及程序用 OSC 8 写出的超链接（如 `ls --hyperlink`、`gcc`、`delta`）。
- 文件路径：相对路径按当前目录解析，支持 `~`，带 `:行:列` 也能识别（如编译器报错 `src/main.rs:12:5`），`git diff` 里的 `a/`、`b/` 前缀会自动去掉。只有确实存在的文件才会变成链接。
- 跨行折断的长网址按一条处理；中文标点（，。：）不会被当成网址的一部分。
- 右键点在链接上，菜单最上面会多出"打开"和"复制链接"。
- SSH 窗格里只认网址（路径在服务器上，暂不打开）。
## 历史命令

所有标签页、分屏、窗口（包括 SSH 窗格）里跑过的命令都记在同一份历史里。按 Cmd+R（其他系统 Ctrl+Shift+R）打开历史面板，输入几个字模糊搜索，回车把命令填到当前提示符（不会直接执行，可以先改）。
- 没输入时，当前目录（同一台服务器）跑过的命令排在最前，其余按时间从新到旧。
- 每条显示目录、多久之前、失败的标 ✗。
- 以空格开头的命令不记录。
- 存放在会话恢复同一个目录的 `history.jsonl`。

## 常用命令向导

记不住 `tar`、`docker run` 的参数？按 Cmd+Shift+E（其他系统 Ctrl+Shift+E），或菜单 Shell → 常用命令向导，选一个命令，填几个空，Shellscape 拼好命令并逐段解释每个参数的作用，回车把它放到提示符（不会直接执行，可以先看再改）。
- 目前有：ssh 登录、scp 传文件、tar 打包、tar 解压、docker run、git clone、git commit、新建分支、find 找文件。
- 已经在提示符上敲了 `docker run` 或 `tar xf` 再按快捷键，会直接打开对应的表单，生成的命令替换掉敲了一半的内容。
- ↑ ↓ 或 Tab 在各项之间移动，空格或 ← → 切换开关和选项；路径里有空格、引号会自动加引号。
- 最后一行可以只复制命令。

## 全局快捷键（下拉终端）

在配置里设一个全局快捷键，在任何程序里按它都能呼出或藏起 Shellscape：

```toml
[window]
hotkey = "ctrl+`"   # 例如 "cmd+shift+space"、"f12"
dropdown = true     # 可选：从屏幕顶部落下，铺满宽度、约占 45% 高度，置顶
```

- 窗口在最前面时按一下就藏起来，回到刚才的程序；否则把它叫到最前面。
- 用系统的全局热键接口注册，macOS 不需要辅助功能权限；被别的程序占用时会提示。Wayland 下暂不支持。
- 默认不开启；改配置后立即生效。

## 输入提示

在提示符后打字时，如果历史里有以它开头的命令，后半截会以灰字显示在光标后面，按 → 一次补全（不会执行）。当前目录跑过的命令优先，其次是同一台机器上最近的。
- 历史里没有时，提示正在输入的文件或目录名（像 fish 那样）：只有一个匹配时补全整个名字，目录带上 `/`；多个匹配时补到它们共同的部分。`cd` 只提示目录，空格等特殊字符自动转义。只补参数，不补命令名；SSH 窗格里不提示路径。
- 需要 shell 标出"从哪里开始输入"（OSC 133 B）：zsh 和 bash 的集成脚本已经带上，PowerShell 本来就有。
- 已经装了 zsh-autosuggestions 之类插件时，光标后面有它的灰字，我们的提示就不出现，不会叠在一起。
- 补全菜单：有好几个文件或目录都能接上时，光标下面弹出一个小列表。鼠标点一下就补上那个名字；也可以按 ↓ 进入列表，↑↓ 挑选（灰字预览），回车或 Tab 补上，Esc 关掉（没进入列表时按 Esc 也会关掉，同时照常交给 shell）。目录排在前面并带 `/`，补上目录后接着列出它里面的内容。列表没激活时 ↑↓、回车、Tab 照常交给 shell。
- 不想要：配置里 `[shell]` `suggestions = false`；只关补全菜单：`completion_menu = false`。

## 搜索

| 操作 | macOS | 其他系统 |
|---|---|---|
| 打开查找栏（有单行选区时自动填入） | Cmd+F | Ctrl+Shift+F |
| 上一个（更早）/ 下一个（更新）匹配 | Enter / Shift+Enter，或 Cmd+G / Cmd+Shift+G | Enter / Shift+Enter，或 Ctrl+Shift+G / Ctrl+Shift+Alt+G |
| 切换正则模式 | Option+R | Alt+R |
| 关闭查找栏 | Esc | Esc |

搜索覆盖整个回滚区，所有匹配都会高亮，当前匹配用橙色标出，右上角显示"第几个/共几个"。默认智能大小写：查找词里没有大写字母时不区分大小写。正则模式下 `^`、`$` 表示一行输出的开头和结尾（自动换行的长行算一行）。匹配在折叠的输出里时会自动展开。

## 设置

按 Cmd+,（其他系统 Ctrl+Shift+,）或在命令面板里搜“设置”，打开设置页。设置分成外观、字体、窗口、输入、快捷键五类，全部用鼠标点选，不用编辑配置文件：开关点“开 / 关”，字号、行高、边距点 − / +，配色和字体点 ◀ ▶ 逐个切换（配色旁边有色块预览），“全部配色… / 全部字体…”打开可搜索的完整列表。快捷键一栏点一下某个命令的按钮，再按下新的组合键就改好了，原来的组合键随之失效，“恢复默认”一键改回。键盘也能操作：↑↓ 选择，←→ 调整，回车打开，Tab 切换分类，Esc 关闭。改动立即生效，写进 config.toml 时保留你原来的注释和格式；其余设置点右上角“打开配置文件”。

## 命令面板

按 Cmd+Shift+P（其他系统 Ctrl+Shift+P）打开命令面板，可以搜到所有命令和标签页，每一项都标出快捷键。

- 支持中文、英文和缩写搜索，例如"分屏"、`split down`、`spr`。
- ↑ / ↓ 选择，回车执行，Esc 关闭。
- 输入法可以直接在面板里输入中文。

## 新手引导

第一次启动时会弹出一个简短的引导，样式和命令面板一样：上下选择、回车直接试（运行 `ls -la` 看表格、分屏、打开历史命令、连接服务器、打开配置文件），Esc 关闭。只出现一次，之后可以从 显示 > 新手引导… 或命令面板里搜“欢迎”再打开。

## 菜单、右键和拖拽

- macOS 菜单栏里有"编辑""Shell""显示""窗口"四个菜单，每一项都标出了快捷键，不记得快捷键时可以直接点菜单。在配置文件 `[keybindings]` 里改了快捷键，菜单上显示的也会跟着变。
- 在终端里点右键，会弹出菜单：复制、粘贴、复制这条命令的输出、折叠/展开这条命令的输出、重新运行这条命令、分屏、新标签页、关闭窗格。菜单内容跟着点到的位置变（例如点在某条命令的输出上）。
  - macOS 和 Windows 用系统原生菜单；Linux 暂时还是右键粘贴。
  - 中键粘贴。
- 把文件从访达拖进窗口，会把路径（必要时加上引号）填到当前窗格的命令行里。

## 命令块

Shellscape 会自动给 zsh 和 fish 注入 shell 集成，不需要改任何配置文件。每条命令都会变成一个"块"，左边缘的竖条显示它的状态：蓝色表示运行中，绿色表示成功，红色表示失败。

| 操作 | macOS | 其他系统 |
|---|---|---|
| 选中某条命令的输出 | 点击输出旁的竖条 | 同左 |
| 折叠 / 展开某条命令的输出 | 点击提示符那一行的竖条；点"⋯ 已折叠 N 行"展开 | 同左 |
| 折叠 / 展开上一条命令的输出 | Cmd+Option+F | Ctrl+Shift+Alt+F |
| 全部折叠 / 全部展开 | Cmd+Option+Shift+F | 暂无（快捷键配置上线后可自定义） |
| 复制选中内容 | Cmd+C | Ctrl+Shift+C |
| 复制上一条命令的输出 | Cmd+Option+C | Ctrl+Shift+Alt+C |
| 跳到上一个 / 下一个提示符 | Cmd+↑ / Cmd+↓ | Ctrl+Shift+↑ / ↓ |

折叠后的输出只占一行，滚动时整体跳过；选中跨过折叠行时，复制出来的文字仍包含被折叠的内容。

## 命令输出变表格

`ls -l`、`ls`、`ps`、`lsof`、`netstat`、`ss`、`docker ps`、`docker images`、`kubectl get`、`df`、`free`、JSON、CSV 的输出会被自动识别，提示符那一行右侧出现一个淡淡的"⊞ 表格"。点它（或按快捷键打开最近一条）就能把输出当表格用；原始文本一直在，Esc 就回去。

| 操作 | macOS | 其他系统 |
|---|---|---|
| 打开 / 关闭最近一条命令的表格 | Cmd+Option+T，或点"⊞ 表格"，或"显示"菜单 | Ctrl+Shift+Alt+T |
| 以表格查看某条命令 | 右键这条命令 →"以表格查看" | 同左 |
| 排序（再点反向，第三次恢复原序） | 点表头；或 ←/→ 选列后按 Tab | 同左 |
| 筛选 | 直接打字：`nginx`、`user:root`、`%cpu>5`、`size>=1G`、`-idle`、`"两个 词"` | 同左 |
| 选行 | ↑/↓、PageUp/PageDown、Home/End，或点击 | 同左 |
| 行操作 | 点底栏按钮；Enter 执行第一个 | 同左 |
| 复制当前单元格 | Cmd+C | Ctrl+Shift+C |
| 回到原文 | Esc 或点右上角"原文" | 同左 |

行操作按类型给出：进程（`ps`、`lsof`，以及 `netstat -p`、`ss -p` 里带 PID 的连接）可以结束 / 强制结束，文件可以打开 / 进入目录，容器可以看日志 / 进入 / 重启 / 停止，镜像可以运行 / 删除，kubectl 资源可以看详情 / 日志，所有表格都能复制。在 SSH 窗格里点"打开"，会通过已有连接把文件下载到临时目录再用系统默认程序打开。结束、停止、删除这类操作要再按一次确认，确认后命令会在当前 shell 里执行，你能在终端里看到它。

bash 需要手动启用：在 `~/.bashrc` 里加一行 `[[ -n "$SHELLSCAPE_SHELL_DIR" ]] && source "$SHELLSCAPE_SHELL_DIR/shellscape.bash"`。

## 终端里显示图片

支持三种常见的图片协议，`imgcat`、`kitten icat`、`viu`、`chafa`、`timg`、`img2sixel`、yazi 之类会输出图片的工具可以直接用：

- **iTerm2 内联图片**（`OSC 1337;File=…`，`inline=1`）：支持 `width`/`height`（单元格、`px`、`%`、`auto`）和 `preserveAspectRatio`。
- **kitty 图形协议**（`APC G …`）：传输（可分块、zlib 压缩）、显示、按 id 重复显示、删除、查询；PNG、RGB、RGBA。直接传数据最通用；传文件路径（`t=f`/`t=t`）只对本机会话开放，SSH 里的程序读不到你电脑上的文件。动画和共享内存暂不支持（会回 `ENOTSUP`）。
- **sixel**（`DCS … q … ST`）：含颜色定义、透明背景、尺寸声明。

图片跟着文字一起滚动、随窗口变宽变窄重新排版，`clear` 后消失；全屏程序（vim、yazi）里显示的图片在退出后清掉。SSH 远程窗格同样能显示，服务器上不需要装任何东西。

## 无障碍

- **读屏软件**：支持 macOS 旁白（VoiceOver）、Windows 讲述人 / NVDA、Linux Orca。读屏软件能读到每个窗格的屏幕文字和光标所在行、命令列表（每条命令及成功/失败，激活某条会选中它的输出，方便复制）、打开的表格（表头、行、当前选中行）、命令面板（输入内容和当前选项）。命令结束时会自动朗读"某某 完成"或"失败，退出码 N"，输出很短时连同输出一起读出。
- **高对比度**：默认跟随系统设置（macOS"增强对比度"、Windows 高对比度主题、GNOME 高对比度），开启后使用白字黑底、所有颜色对比度不低于 7:1 的配色。也可以在设置面板里或配置文件中强制开关：

```toml
[accessibility]
high_contrast = "auto"   # "auto" 跟随系统，"on" 总是开，"off" 总是关
```

- **减少动态效果**：Shellscape 目前没有任何动画或闪烁效果，开启系统的"减少动态效果"后无需额外设置。

## 插件

插件可以往命令面板里加命令、把某个程序的输出解析成表格、提供配色方案。命令和解析器是 WebAssembly 模块，在沙箱里运行（不能读写文件、不能联网），用到时才加载。插件往命令行里填的文字不会自动回车。写法和安装见 [docs/PLUGINS.md](docs/PLUGINS.md)，示例在 `examples/plugins/hello`。

**插件和主题市场**：命令面板里搜「市场」（或菜单 显示 → 插件和主题市场…），在一个页面里浏览、搜索、安装、更新、卸载插件和配色包，装好的配色点「使用」即可换上，全部即时生效。列表来自本仓库的 `market/index.json`，下载的每个文件都核对 SHA-256；可以用 `[market] index = "…"` 换成自己的列表。

架构说明见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)，开发指南见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)，发版流程见 [docs/RELEASING.md](docs/RELEASING.md)，更新日志见 [CHANGELOG.md](CHANGELOG.md)。

## 参与贡献

欢迎提 issue 和 PR，流程见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 许可证

Shellscape 以 [GNU 通用公共许可证 第 3 版或更高版本](LICENSE)（GPL-3.0-or-later）发布。插件示例 `examples/plugins/hello` 单独以 MIT OR Apache-2.0 发布，可以随意拿来改成你自己的插件。第三方数据的许可证见 [THIRD_PARTY.md](THIRD_PARTY.md)。
