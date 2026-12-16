# 参与贡献

感谢你愿意帮忙！Issue 和 PR 用中文或英文都可以。*Issues and pull requests in English are welcome too.*

## 报告问题

- 先搜一下有没有相同的 issue。
- 写清楚系统和版本（macOS / Windows / Linux 发行版）、Shellscape 版本或提交、复现步骤、期望结果和实际结果。
- 菜单「帮助 → 导出诊断日志」会在下载文件夹生成一份报告（含系统信息、配置文件和日志），附上它能帮很大的忙；发出前可以先看一眼有没有不想公开的内容。

## 提交代码

1. Fork 仓库，从 `main` 拉一个分支。
2. 开发环境、测试方法和代码约定见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)，整体结构见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。
3. 提交前在本地跑一遍：

   ```bash
   cargo fmt --all
   cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   ```

4. 用户能感知到的改动，在 [CHANGELOG.md](CHANGELOG.md) 的 `Unreleased` 下加一行。
5. 开 PR，说明改了什么、怎么验证的。CI 会在 macOS、Windows、Linux 上跑格式检查、clippy 和测试。

一个 PR 只做一件事，比较大的改动建议先开 issue 讨论方向。

## 许可证

提交到本仓库的代码以 [GPL-3.0-or-later](LICENSE) 发布（`examples/plugins/` 下的示例除外，它们以 MIT OR Apache-2.0 发布）。提交 PR 即表示你有权按这些条款贡献这段代码。
