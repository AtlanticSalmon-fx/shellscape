# 开发指南

写给接手 Shellscape 代码的人：怎么搭环境、怎么加一个功能、改动怎么进 `main`。架构本身见 [ARCHITECTURE.md](ARCHITECTURE.md)，发版见 [RELEASING.md](RELEASING.md)。

## 环境

- Rust：最新 stable。`Cargo.toml` 里的 `rust-version` 是最低支持版本，CI 会单独用它编译一遍。
- macOS：装好 Xcode Command Line Tools 即可。
- Windows：MSVC 工具链（Visual Studio Build Tools，勾选"使用 C++ 的桌面开发"）。
- Linux：编译不需要额外的系统库；运行窗口需要 Vulkan 或 OpenGL 驱动和 X11/Wayland。

## 常用命令

```bash
cargo run -p shellscape-app                                   # 打开窗口
cargo test --workspace                                        # 全部测试（含真实 PTY 的无界面测试）
cargo clippy --workspace --all-targets -- -D warnings         # 必须零警告
cargo fmt --all                                               # 提交前格式化
cargo run -p shellscape-term --example headless -- "ls -la"   # 不开窗口看引擎解析结果
RUST_LOG=debug cargo run -p shellscape-app                    # 打开调试日志
scripts/bundle-macos.sh --install                             # 打成 .app 装到 ~/Applications
```

## 模糊测试

解析外部输入的代码（表格识别、图片协议）有 cargo-fuzz 目标，见 [fuzz/README.md](../fuzz/README.md)。改了这些解析器，就把相应目标跑一分钟；发现的崩溃修好后加进 `tests/malformed.rs`。解析器都有上限：表格最多 8 MiB 输入、10 万行、512 列；图片最多 1600 万像素，kitty 暂存 256 MiB，每个会话 384 MiB，GPU 纹理缓存 256 MiB。

## 加一个功能：放在哪一层

先判断功能属于哪一层，再动手。规则只有一条：**依赖只能向下指**，`shellscape-core` 不依赖任何 UI、PTY、SSH 库。

| 功能涉及 | 放在 | 例子 |
|---|---|---|
| 前后端都要认识的数据或接口 | `shellscape-core` | 新的 `CoreEvent`、`ScreenSnapshot` 字段、`CommandBlock` 状态 |
| 解析终端输出、维护屏幕/回滚区/命令块 | `shellscape-term` | 新的 OSC 序列、搜索、折叠排版 |
| 本地 shell 进程、shell 集成脚本 | `shellscape-pty` | 新 shell 的集成脚本、环境变量注入 |
| 远程连接 | `shellscape-ssh` | 认证、SFTP、远程资源监控 |
| 识别和处理表格型输出（与界面无关） | `shellscape-table` | 新命令的输出解析、排序/筛选规则 |
| 配置项 | `shellscape-config` | 新的 TOML 键（必须有默认值） |
| 怎么画 | `shellscape-render` | 新的矩形图层、字体回退 |
| 键盘鼠标、窗口、把各层连起来 | `shellscape-app` | 快捷键、右键菜单、标签页布局 |

第三方库被关在各自的 crate 里：`alacritty_terminal` 的类型不能出 `shellscape-term`，`wgpu`/`glyphon` 只在 `shellscape-render`，`winit` 只在 `shellscape-app`。需要跨层传递时，在 core 里定义自己的类型。

### 步骤

1. **先写 core 里的类型或 trait**（如果需要）。它就是前后端的契约，保持纯数据、不带行为依赖。
2. **在引擎层实现并写测试。** 能不开窗口验证的逻辑都放在 `shellscape-term` / `shellscape-pty` 里，用 `tests/headless.rs` 那样的真实 PTY 测试或单元测试覆盖。
3. **最后接界面。** `shellscape-app` 只做胶水：把输入翻译成对 `Session` 的调用，把快照交给 render。`main.rs` 只保留事件分发，具体逻辑放到独立模块（参考 `blocks.rs`、`mouse.rs`、`clipboard.rs`）。
4. **新增配置项** 写进 `shellscape-config` 并给默认值，缺项时程序照常启动；README 的配置示例同步更新。
5. **新的界面元素**（面板、列表、对话框）要在 `shellscape-app/src/a11y.rs` 的模型里加上，读屏软件才能读到；颜色要在高对比度配色下也看得清。
6. **用户能看到的变化** 写进 [CHANGELOG.md](../CHANGELOG.md) 的 `Unreleased` 部分，快捷键写进 README 的表格（macOS 和其他系统各一列）。
7. **跨平台**：快捷键在 macOS 用 Cmd，其他系统用 Ctrl+Shift；路径、换行、shell 默认值不要写死成 Unix 的。

### 测试约定

- 引擎行为（解析、命令块、折叠、选区坐标）必须有自动测试；界面效果在真机上手动确认。
- 涉及真实 shell 的测试用 `/bin/sh` 并设置超时，不依赖用户的 shell 配置。
- 修 bug 先写一个能复现它的测试。

### 在 Linux 上检查 Windows 版

没有 Windows 机器时，可以交叉编译并用 Wine 跑单元测试（Ubuntu：`apt install mingw-w64 wine64`，`rustup target add x86_64-pc-windows-gnu`）：

```bash
cargo clippy --all-targets --target x86_64-pc-windows-gnu
cargo test --no-run --target x86_64-pc-windows-gnu
# 某些环境变量会让 Wine 9 启动即崩溃（free(): invalid pointer），用干净环境运行：
for t in target/x86_64-pc-windows-gnu/debug/deps/*.exe; do
  env -i HOME=$HOME PATH=/usr/bin:/bin WINEPREFIX=/tmp/wp WINEDEBUG=-all wine64 "$t"
done
```

Wine 的局限：它的 ConPTY 不完整（`ResizePseudoConsole` 未实现，conhost 不认 `--inheritcursor`），所以 `tests/conpty.rs` 和窗口版里的 shell 在 Wine 下跑不起来；这两项只能在真 Windows 上验证。窗口、GPU（`WGPU_BACKEND=vulkan` 走 lavapipe）、字体和插件在 Wine 下可以检查，前提是把字体拷进 `$WINEPREFIX/drive_c/windows/Fonts`。

## 提交和合并

- 一个功能一个分支、一个 PR，PR 里写清楚改了什么、怎么验证的。
- 每个 PR 和每次推送到 `main` 都会跑 CI（`.github/workflows/ci.yml`）：
  - `rustfmt` 格式检查
  - `clippy -D warnings` 和 `cargo test`：PR 上只跑 Linux；推送到 `main`、每晚 02:00（北京时间）、手动触发时跑 macOS、Windows、Linux 三端。macOS 按 10 倍、Windows 按 2 倍计费，所以 PR 默认不跑。
  - 改动涉及平台相关代码（快捷键、路径、PTY、剪贴板、字体）时，给 PR 加上 `full-ci` 标签，就会在 PR 上跑三端。Dependabot 的 PR 总是跑三端。
  - 用最低 Rust 版本（MSRV）`cargo check`
- CI 全绿、真机验证过之后 squash 合并，合并后删除分支。
- 合并前先 rebase 到最新的 `main`，避免和其他 PR 冲突。

## 依赖更新

Dependabot（`.github/dependabot.yml`）每周一提依赖升级 PR：

- Rust 依赖的小版本和补丁合成一个 PR；CI 全过后自动合并。
- `wgpu`、`glyphon`、`cosmic-text` 互相锁定版本，总在同一个 PR 里升级。
- 大版本升级（如 `alacritty_terminal`、`winit`）不会自动合并，需要人看过 changelog、在真机上测过再合并。
- GitHub Actions 的版本也每周检查一次。
