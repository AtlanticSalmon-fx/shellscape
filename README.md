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

架构说明见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。
