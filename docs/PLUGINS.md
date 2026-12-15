# 插件

插件给 Shellscape 加三样东西：

- **命令面板里的命令**（Cmd+Shift+P / Ctrl+Shift+P 里搜得到）；
- **表格解析器**：把某个程序的输出变成可排序、可筛选的表格；
- **配色方案**：在 `config.toml` 里用 `[colors] scheme = "名字"` 选用。

命令和解析器是 WebAssembly 模块，配色只是一个 TOML 文件，不需要写代码。

完整例子在 [`examples/plugins/hello`](../examples/plugins/hello)。

## 安装

插件放在配置文件旁边的 `plugins` 目录里，每个插件一个文件夹：

```
~/.config/shellscape/
├── config.toml
└── plugins/
    └── hello/
        ├── plugin.toml
        ├── plugin.wasm
        └── dusk.toml
```

（Windows 是 `%APPDATA%\shellscape\plugins\`；用 `SHELLSCAPE_CONFIG` 指定配置文件时，就是那个文件旁边的 `plugins`。）

启动时读取，保存 `config.toml` 时也会重新扫描。删掉文件夹即卸载。

## 不用不花钱，用了也关在笼子里

- 启动时只读 `plugin.toml`。WASM 引擎和插件模块要等第一次真的用到（运行命令、或输出了插件认领的程序）时才启动和编译，没装插件或没用到时没有任何开销。
- 模块拿不到 WASI，也没有除 `log` 以外的任何宿主函数：不能读写文件、不能联网、没有时钟、不能起进程。导入了别的东西的模块直接加载失败。
- 每次调用都新建一个实例，用完就扔，插件不能在调用之间保存状态。
- 每次调用有指令预算（死循环会被停掉，界面不会卡住）和 64 MB 内存上限。
- 插件能对终端做的事只有下面列出的几种"动作"。往命令行里输入文字时会去掉所有控制字符（包括回车），所以插件只能把命令填好，**按不按回车由你决定**。

## plugin.toml

```toml
id = "hello"                 # 字母、数字、- _ .
name = "Hello"               # 显示名，命令面板里会出现
version = "0.1.0"
description = "示例插件"
wasm = "plugin.wasm"         # 默认就是这个，可省略；必须在插件文件夹内

[[commands]]
id = "count-output"
title = "统计上一条输出的行数和词数"
keywords = "count lines words wc"   # 额外的搜索词

[[parsers]]
id = "env"
programs = ["env", "printenv"]      # 命令的第一个词（去掉路径、sudo、VAR=x）

[[themes]]
name = "Hello Dusk"
file = "dusk.toml"
```

## 配色文件

和 `config.toml` 的 `[colors]` 一样的键，可以直接写在顶层，也可以放在 `[colors]` 下：

```toml
foreground = "#e0def4"
background = "#232136"
cursor = "#ea9a97"
selection = "#44415a"

[normal]
black = "#393552"
red = "#eb6f92"
# …

[bright]
# …
```

## WASM 接口

插件是普通的 WASM 模块（不是 Component），用 JSON 交换数据，所以 Rust、C、Zig、TinyGo、AssemblyScript 等能编译到 `wasm32` 的语言都可以写。

模块需要导出：

| 导出 | 签名 | 说明 |
|---|---|---|
| `memory` | 线性内存 | |
| `ss_alloc` | `(len: i32) -> i32` | 分配 `len` 字节，宿主把输入 JSON 写到这里 |
| `ss_command` | `(ptr: i32, len: i32) -> i64` | 有 `[[commands]]` 时需要 |
| `ss_parse` | `(ptr: i32, len: i32) -> i64` | 有 `[[parsers]]` 时需要 |

返回值把结果的位置打包成 `ptr << 32 | len`，返回 `0` 表示"没有结果"。

可以导入的只有一个：`shellscape.log(ptr: i32, len: i32)`，把一行 UTF-8 文字写进 Shellscape 的日志，调试用。

### ss_command

输入：

```json
{
  "command": "count-output",
  "cwd": "/home/me/project",
  "selection": "选中的文字",
  "last_command": "ls -l",
  "last_output": "…上一条已结束命令的输出…"
}
```

除 `command` 外都可能是 `null`。

输出：动作数组。

```json
[
  { "type": "notify", "text": "右下角显示一条消息" },
  { "type": "copy",   "text": "放进剪贴板" },
  { "type": "write",  "text": "填进命令行（不含回车）" }
]
```

### ss_parse

输入：

```json
{ "parser": "env", "command": "env -0", "output": "A=1\nB=2\n" }
```

输出：表格，或 `null` 表示"这段输出我不处理"（会交给内置识别）。

```json
{ "columns": ["变量", "值"], "rows": [["A", "1"], ["B", "2"]] }
```

列的类型（数字、大小、时间）会自动推断，排序和筛选与内置表格一致。插件解析器优先于内置识别。

## 用 Rust 写

```bash
cd examples/plugins/hello
./build.sh                       # 需要 rustup；会自动装 wasm32-unknown-unknown
mkdir -p ~/.config/shellscape/plugins/hello
cp plugin.toml plugin.wasm dusk.toml ~/.config/shellscape/plugins/hello/
```

关键的几行胶水（完整代码见示例的 `src/lib.rs`）：

```rust
#[unsafe(no_mangle)]
pub extern "C" fn ss_alloc(len: usize) -> *mut u8 {
    Vec::<u8>::with_capacity(len).leak().as_mut_ptr()   // 每次调用都是新实例，泄漏无妨
}

fn output(value: &impl serde::Serialize) -> u64 {
    let bytes = serde_json::to_vec(value).unwrap().leak();
    ((bytes.as_ptr() as u64) << 32) | bytes.len() as u64
}
```

## 出错时

- `plugin.toml` 写错：启动或重新加载配置时右下角提示，这个插件被跳过。
- 命令出错（模块缺导出、跑太久、返回的 JSON 不对）：右下角提示"插件出错"。
- 解析器出错：只写日志，输出照常显示（或交给内置识别）。
