# Shellscape 架构

## 设计原则

1. **核心与界面彻底解耦。** 会话、PTY、命令对象、插件 API 都不依赖窗口或 GPU。界面只通过 `shellscape-core` 里的 trait 和数据类型与核心交互。
2. **本地和 SSH 一视同仁。** 终端引擎只认 `Transport`（一条可读写、可改尺寸的字节流）。本地 PTY 和 SSH 通道都是它的实现，所以命令块、插件、界面在远程主机上表现一致。
3. **只有一种扩展机制。** 静态设置用 TOML；任何需要逻辑的扩展都走 WASM 插件，不在配置里再嵌一门脚本语言。
4. **第三方库被关在各自的 crate 里。** `alacritty_terminal` 只出现在 `shellscape-term`，`wgpu/glyphon` 只出现在 `shellscape-render`，`winit` 只出现在 `shellscape-app`。将来替换任何一个，影响范围只有一个 crate。

## 分层

```
                    ┌────────────────────────────┐
                    │      shellscape-app        │  winit 窗口、键盘/鼠标、事件循环（薄胶水层）
                    └──┬──────────┬──────────┬───┘
                       │          │          │
        ┌──────────────▼──┐  ┌────▼───────┐  ┌▼─────────────────┐
        │ shellscape-render│  │ -config    │  │ shellscape-plugin│
        │ wgpu + glyphon   │  │ TOML       │  │ Plugins（清单）  │
        │ (cosmic-text,    │  └────────────┘  │ → wasmtime 按需  │
        │  swash)          │                  └────────┬─────────┘
        └────────┬─────────┘                           │
                 │ 只读 ScreenSnapshot                  │
        ┌────────▼─────────────────────────────────────▼──┐
        │                 shellscape-core                  │
        │ Session / Transport trait · ScreenSnapshot ·     │
        │ CommandBlock · CoreEvent / EventSink             │
        │ （仅 thiserror、unicode-width，不依赖 UI/PTY/SSH） │
        └────────▲──────────────────────▲──────────────────┘
                 │ 实现 Session          │ 实现 Transport
        ┌────────┴────────┐     ┌───────┴───────┐  ┌───────────────┐
        │ shellscape-term │     │ shellscape-pty│  │ shellscape-ssh│
        │ alacritty_      │     │ portable-pty  │  │ russh         │
        │ terminal + OSC  │     │ (PTY/ConPTY)  │  └───────────────┘
        │ 133 命令块识别   │     └───────────────┘
        └─────────────────┘
```

| crate | 职责 | 关键依赖 |
|---|---|---|
| `shellscape-core` | 前后端之间的契约：`Session`、`Transport`、`ScreenSnapshot`、`CommandBlock`、`CoreEvent` | 无（仅 thiserror、unicode-width） |
| `shellscape-term` | 终端引擎：把字节流喂给 VT 状态机，产出屏幕快照与命令块，处理终端回复（DSR/DA 等） | alacritty_terminal |
| `shellscape-pty` | 本地 shell 传输层（Unix PTY / Windows ConPTY） | portable-pty |
| `shellscape-ssh` | SSH：解析 `~/.ssh/config`、连接与认证（agent/密钥/密码，known_hosts 校验）、远程 shell 作为 `Transport`、exec 通道；SFTP 远程文件（列目录、预览、上传下载整个目录，带进度和取消）；远程资源监控（每次采样一条 exec 读 /proc 和 df，算 CPU/内存/网络/磁盘/进程） | russh（ring 后端）, russh-sftp, tokio |
| `shellscape-plugin` | 插件：读 `plugin.toml` 清单，命令面板条目、表格解析器、配色；用到时才启动 wasmtime 编译模块，每次调用新建沙箱实例（无 WASI、限燃料和内存）。见 [PLUGINS.md](PLUGINS.md) | wasmtime 47 |
| `shellscape-table` | 把命令块输出识别成表格（ls、ps、docker ps、kubectl、df、JSON、CSV），排序、筛选、行操作；纯数据，不依赖界面 | serde_json |
| `shellscape-market` | 插件市场：读 JSON 索引（https / 本地路径），下载到隐藏临时目录、核对 SHA-256 和清单后整体换入插件目录；卸载、版本比较。界面在 app 的 `market_page.rs` | ureq（rustls + ring，系统证书）, sha2 |
| `shellscape-preview` | 预览面板：图片、Markdown、JSON、CSV、日志画成一个终端窗格（ANSI 文字 + kitty 图形），文件来源是 `Source`（本地或 SFTP），状态和绘制与线程分开可直接测试 | pulldown-cmark, image, regex, shellscape-table |
| `shellscape-graphics` | 终端图片协议的解析和解码：kitty 图形协议（分块、压缩、文件传输）、iTerm2 内联图片、sixel；输出 RGBA 位图，不依赖界面 | image, base64, flate2 |
| `shellscape-bench` | 无界面的性能基准：启动、引擎吞吐、`yes`/`cat` 大输出经 PTY 的吞吐、截屏快照耗时、峰值内存；`--check benches/thresholds.toml` 查绝对上限，`--baseline` 和基准分支比（CI 的 bench.yml 在 PR 上同机先跑 base 再跑 PR，慢 35% 以上即失败） | shellscape-term, shellscape-pty |
| `shellscape-config` | 配置加载，缺项自动用默认值 | serde, toml, dirs |
| `shellscape-render` | GPU 渲染：单元格背景/光标（自写实例化矩形管线）+ 内联图片（贴图管线，按图片 id 缓存纹理）+ 文字（glyphon） | wgpu 30, glyphon 0.12 |
| `shellscape-app` | 桌面前端：窗口、输入编码、把一切连起来 | winit 0.30 |

## 数据流

```
键盘 ──► app::input::encode ──► Session::write ──► Transport(写) ──► shell
shell ──► Transport(读) ──► term 读线程 ──► OSC133 扫描 + VT 解析 ──► 内部网格
                                     └──► CoreEvent（Wakeup / Block* / Title / Exited）──► EventSink
app 收到 Wakeup ──► Session::snapshot() ──► render 绘制
```

- 引擎在自己的读线程里解析输出，界面线程只在重绘时取一份 `ScreenSnapshot`（已解析好颜色的纯数据）。
- `EventSink` 由前端实现。桌面版把它桥接到 winit 的 `EventLoopProxy`；测试里直接是一个 channel。

## 标签页和分屏

`shellscape_core::Workspace` 是纯数据：标签页列表，每个标签页是一棵分屏二叉树，叶子是会话 id。它负责分屏、关闭（兄弟节点顶替父节点）、按方向移动焦点，以及给出各窗格的矩形，不依赖任何窗口或 GPU，可单独测试。前端按矩形把每个会话画进窗口，并把网格尺寸同步给对应会话；渲染器按会话 id 分别缓存已排版的行。

### 脚本化界面测试

设置环境变量 `SHELLSCAPE_SCRIPT` 启动时，程序会按顺序执行其中的步骤（每步间隔 0.7 秒），效果等同于按下快捷键，不需要系统的辅助功能权限。例如 `split-right; type:cd /tmp\n; split-down; new-tab; tab:1; resize:1000x700; dump; quit`。`dump` 会在日志里输出标签页、窗格矩形、网格尺寸和目录，配合截图即可检查界面。可用步骤见 `crates/shellscape-app/src/script.rs`。

## 命令对象（Command Block）

shell 集成脚本（bash/zsh/fish/pwsh 均有现成实现）会输出 OSC 133 标记：

| 标记 | 含义 | 引擎动作 |
|---|---|---|
| `133;A` | 提示符开始 | 新建 block，状态 `Prompt` |
| `133;B` | 用户开始输入命令 | 暂不处理 |
| `133;C` | 命令开始执行 | 状态 `Running`，记录输出起始行 |
| `133;D;<code>` | 命令结束 | 状态 `Finished{exit_code}`，记录结束行 |

行号是含回滚区的绝对行号，界面据此可以做折叠、复制输出、重跑、在块上挂富视图（表格、图片、图表）。这是"命令驱动、图形增强"的核心抓手。

绝对行号 = 已离开回滚区顶部的行数（`evicted`）+ 在回滚区里的位置，所以回滚区写满或被清空后，旧块的行号依然准确。为此引擎自己裁剪回滚区：模拟器的上限设为配置值再加 64K 行余量，每喂一段输出就把超出配置的部分裁掉并计数；`clear` 发出的 `CSI 3 J`（以及 `ESC c`）在生效前由扫描器拦下，先把整段回滚区计入 `evicted`。窗口改变宽度时行会重新折行（reflow），绝对行号随之变化：重排前把每个块标记记成“逻辑行（不计自动折行）序号 + 行内偏移”，重排后再换算回绝对行号。全屏程序占着备用屏时主屏照样重排却读不到，所以在进入备用屏（`CSI ? 1049 h` 等，同样由扫描器在生效前拦下）时先记下，回到主屏后若期间改过宽度再换算。

### 折叠

折叠状态存在 block 上（`CommandBlock::folded`），由引擎负责排版：`ScreenSnapshot::sources` 说明视图里每一行来自哪一个绝对行，被折叠的输出 `start..end` 合成一行 `RowSource::Fold`（单元格留空，由前端画摘要）。视图以底部为锚点向上取行，跳过折叠区；滚动、`scroll_to_line`、选区坐标都按视图行计算，所以一个折叠区只算一行。折叠只作用于主屏，全屏程序（备用屏）不受影响。鼠标上报仍按程序看到的真实屏幕坐标换算。

## 命令输出变表格

`shellscape-table::detect(command, output)` 拿命令块的命令行（作提示）和输出文本，认出来就返回 `Table`（列、列类型、行），认不出返回 `None`，界面就不打扰。识别顺序：先按命令名（`ls`、`ps`、`lsof`、`netstat`、`ss`、`docker`/`podman`、`kubectl`、`df`/`free`），再按内容（JSON / JSON Lines、`ls -l` 形状、CSV/TSV）。经过 `grep` 等会丢表头的管道时不按命令名识别；`head`/`sort`/`less` 不影响。

- 列类型（数字、大小 `1.2G`、`ls` 时间、文本）自动推断，排序按类型比较，空值总在最后；文本按"自然顺序"（`file2` < `file10`）。
- `TableView` 保存排序和筛选，不改动原表。筛选语法：`nginx`、`user:root`、`%cpu>5`、`size>=1G`、`-idle`、`"两个 词"`。
- `row_actions` 给出每行可做的事：进程结束/强制结束、文件打开/进入目录、容器日志/进入/重启/停止、镜像运行/删除、kubectl 详情/日志、复制。动作是数据，带 `destructive` 标记，由界面决定是否二次确认；命令里的参数都经过 shell 引号处理。
- 原始输出始终留在终端里，表格只是它的另一种视图。
- 界面（`shellscape-app/src/table.rs`）：命令块结束后（重绘时按块懒计算一次并缓存）识别输出，提示符行右侧空着时画"⊞ 表格"标记；表格视图像查找栏一样直接画进快照的单元格，盖住整个窗格（标题栏 + 表头 + 行 + 操作栏）。行操作里的命令写回 shell（先 Ctrl+U 清掉半截输入），只在提示符状态下执行；打开文件用系统默认程序，路径相对 `ls` 列出的目录和 shell 当前目录。
- 脚本测试步骤：`table`、`table-filter:<文字>`、`table-key:<down|tab|enter|esc…>`、`click:<列>x<行>`、`hover:<列>x<行>`（鼠标移到某格，命令卡片出现按钮），`dump` 会打印表格状态和卡片按钮位置。

## 终端内图片

VT 解析器会丢掉图片序列，所以 `shellscape-term` 的扫描器（`osc133.rs`，和 OSC 133 同一个）顺带收集 `APC G`、`OSC 1337;File=`、`DCS … q`，图片序列的缓冲上限是 64 MiB（其他 OSC 仍是 4 KiB）。读线程在加锁之前解码（`images.rs` 调 `shellscape-graphics`），所以大图不会卡住绘制；kitty 的回复直接写回程序。

放置时按光标所在的绝对行和列记下图片，按单元格大小（来自窗口的 `WindowSize.cell_width/height`）算出占几行几列，再喂给解析器相应的换行让出位置（iTerm2、sixel：光标到图片下一行行首；kitty：图片最后一行的右边，`C=1` 不动）。绝对行在滚动时不变，所以图片自然跟着文字走；换行重排时和命令块一样用逻辑行锚点重新定位；滚出回滚区或 `clear` 时丢掉；备用屏幕上的图片退出时丢掉。快照里的 `images` 给出每张图在视口里的行列（顶边可以是负数，只露出下半截），渲染器在单元格背景之上、文字之下画出来，按窗格裁剪。打开表格视图时不画图片。

## 已验证

- `cargo build` / `cargo clippy --all-targets` 零警告。
- `shellscape-term/tests/headless.rs`：无界面启动真实 PTY 与 `/bin/sh`，断言屏幕文本、命令块和退出码 3 被正确识别。
- `examples/headless`：彩色输出、中文宽字符解析正确。
- 窗口程序已编译通过；开发环境没有显示器/GPU，**窗口实际运行需在桌面机器上验证**。

## 下一步（建议顺序）

1. 在真机上跑窗口版，修正字体度量、HiDPI、输入法（IME）问题。
2. 选区、复制粘贴（arboard）、同步更新（DEC 2026）超时处理、鼠标上报。
3. 附带 shell 集成脚本，自动注入 OSC 133；界面上画出命令块边界。
4. 多标签/分屏：`SessionManager` 放进 core，界面只做布局。
5. ~~命令面板~~（已完成）：内置命令 + 插件的 `Plugins::commands()`。
6. ~~`shellscape-ssh` 接入 russh~~（已完成）；~~SFTP 通道为文件管理器打底~~（已完成）；~~exec 通道读 /proc 做资源监控~~（已完成）；`shellscape ssh <主机>` 打开远程标签（主机密钥确认、密码、密钥口令都在终端里问，见 `connect_in_terminal`）；菜单栏"连接"列出 `~/.ssh/config` 的主机，点一下开远程标签，从远程窗格新开的标签/分屏仍连同一台（共用连接）；拖文件到远程窗格经 SFTP 上传；"当前服务器的资源监控"把监控画成终端窗格（`MonitorPane` 是一个输出 ANSI 的 Transport，不需要额外 UI）。远程文件浏览面板（`FileBrowserPane`）：预览、下载（进度、速度、剩余时间，`x` 取消，`o` 在 Finder 中显示）；断线后同一窗格自动重连；所有传输登记在 `shellscape_ssh::transfers`，可一键取消。
7. ~~`shellscape-plugin` 接入 wasmtime~~（已完成）。没有用 Component Model + WIT，而是普通 WASM 模块 + JSON 进出：任何能编译到 wasm32 的语言都能写插件，不需要 wit-bindgen；以后需要更丰富的接口时可以再加组件版本，两种并存。
8. 自研轻量 UI 层（面板、列表、表格），挂在 render 之上，仍只读 core 数据。

## 版本锁定说明

- `glyphon 0.12` 绑定 `wgpu 30` 与 `cosmic-text 0.19`，三者需一起升级。
- `winit` 使用 0.30 稳定版；0.31 目前仍是 beta，等正式版再迁移。
