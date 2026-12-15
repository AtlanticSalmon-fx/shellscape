# Shellscape

跨平台终端，融合终端与桌面的长处：**命令驱动，图形增强**。

> 状态：项目骨架。已能打开窗口、运行本机 shell、渲染彩色输出、识别命令块（OSC 133）。

## 运行

需要 Rust 1.88+（推荐最新 stable）。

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

配置文件：`<系统配置目录>/shellscape/config.toml`，例如

```toml
scrollback = 20000
[font]
family = "JetBrains Mono"
cjk_family = "PingFang SC"   # 可选，不填会自动挑一个已安装的中文字体
size = 15
[shell]
program = "/bin/zsh"
```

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

## 搜索

| 操作 | macOS | 其他系统 |
|---|---|---|
| 打开查找栏（有单行选区时自动填入） | Cmd+F | Ctrl+Shift+F |
| 上一个（更早）/ 下一个（更新）匹配 | Enter / Shift+Enter，或 Cmd+G / Cmd+Shift+G | Enter / Shift+Enter，或 Ctrl+Shift+G / Ctrl+Shift+Alt+G |
| 切换正则模式 | Option+R | Alt+R |
| 关闭查找栏 | Esc | Esc |

搜索覆盖整个回滚区，所有匹配都会高亮，当前匹配用橙色标出，右上角显示"第几个/共几个"。默认智能大小写：查找词里没有大写字母时不区分大小写。正则模式下 `^`、`$` 表示一行输出的开头和结尾（自动换行的长行算一行）。匹配在折叠的输出里时会自动展开。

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

bash 需要手动启用：在 `~/.bashrc` 里加一行 `[[ -n "$SHELLSCAPE_SHELL_DIR" ]] && source "$SHELLSCAPE_SHELL_DIR/shellscape.bash"`。

架构说明见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。
