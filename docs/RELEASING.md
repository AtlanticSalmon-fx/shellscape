# 版本与发布

## 版本号

遵循[语义化版本](https://semver.org/lang/zh-CN/) `主版本.次版本.修订号`，全工作区共用一个版本号（根目录 `Cargo.toml` 的 `[workspace.package] version`）。

1.0 之前：

| 变化 | 改哪一位 | 例子 |
|---|---|---|
| 新功能，或配置文件 / 快捷键有不兼容的改动 | 次版本 | 0.1.3 → 0.2.0 |
| 只修 bug、性能改进 | 修订号 | 0.2.0 → 0.2.1 |
| 预览版 | 加后缀 | 0.3.0-beta.1 |

1.0 之后：配置、快捷键、插件接口出现不兼容改动才升主版本。

带 `-` 后缀的标签（如 `v0.3.0-beta.1`）发布为 GitHub 预发布版本。

## 更新日志

[CHANGELOG.md](../CHANGELOG.md) 记录用户能感知到的变化。每个 PR 把条目写进 `## [Unreleased]` 下的 `新增` / `变更` / `修复` / `移除`。纯内部重构、测试、CI 改动可以不写。

## 发版步骤

1. 确认 `main` 上 CI 全绿，在 Mac 上用 `scripts/bundle-macos.sh --install` 实际用一遍。
2. 开一个发版 PR：
   - 根目录 `Cargo.toml` 的 `version` 改成新版本，运行 `cargo check` 让 `Cargo.lock` 同步；
   - `CHANGELOG.md` 里把 `## [Unreleased]` 改成 `## [0.2.0] - 2027-01-10`，上方再加一个空的 `## [Unreleased]`。
3. 合并后在 `main` 上打标签并推送：

   ```bash
   git pull
   git tag v0.2.0
   git push origin v0.2.0
   ```

4. 标签触发 `.github/workflows/release.yml`：
   - 检查标签和 `Cargo.toml` 的版本一致，不一致直接失败；
   - 四个平台并行打包；
   - 用 `scripts/changelog-section.sh` 取出该版本的更新日志作为发布说明，连同 `SHA256SUMS.txt` 一起发布到 GitHub Releases。

## 安装包

由 [cargo-packager](https://github.com/crabnebula-dev/cargo-packager) 生成，配置在 `crates/shellscape-app/Cargo.toml` 的 `[package.metadata.packager]`。

| 平台 | 文件 |
|---|---|
| macOS Apple 芯片 | `Shellscape-aarch64.dmg` |
| macOS Intel | `Shellscape-x86_64.dmg` |
| Windows | `Shellscape-x86_64.msi`、`Shellscape-x86_64-setup.exe` |
| Linux | `Shellscape-x86_64.deb`、`Shellscape-x86_64.AppImage` |

本地打包：

```bash
cargo install cargo-packager --locked
cargo build --release --locked -p shellscape-app --target <目标三元组>
cd crates/shellscape-app && cargo packager --release --target <目标三元组> --formats dmg
```

改了 `release.yml`、`packaging/`、`.cargo/config.toml` 或打包脚本的 PR 会自动跑一遍打包（不发布）；也可以在 Actions 页面手动运行 Release workflow。安装包在该次运行的 artifacts 里，保留 7 天，可下载试装。

Windows 安装包打好后，`scripts/windows-smoke.ps1` 会在同一台 GitHub Windows 机器上依次用 setup.exe 和 .msi 安装，打开窗口，在 PowerShell 7 和 Windows PowerShell 里输入命令、运行插件、分屏、开新标签，再卸载。它还会：按默认按钮点完安装向导（装到带空格和中文的路径）、覆盖正在运行的旧版、用 .msi 升级、卸载正在运行的程序、用名字带中文和空格的非管理员账号安装，并检查卸载后只留下用户自己的文件。macOS 的 .dmg 由 `scripts/macos-smoke.sh` 做同样的事，并检查签名是否完整，再像从访达那样打开一次，运行中替换成新版。Linux 由 `scripts/linux-smoke.sh` 在 Ubuntu 22.04 和 Debian 12 上安装 .deb、运行 .AppImage，另外检查打包用的环境变量没有漏进 shell（`packaging/linux/AppRun` 就是为此替换了打包工具自带的那个）。任何一步不对就不会发布。日志和截图在 `smoke-*` 这些 artifact 里。

它们代替不了真人试用：没有独立显卡、高分屏、中文输入法，也不会遇到 SmartScreen 和 Gatekeeper 的提示。

Windows 安装包里带着微软的 `conpty.dll` 和 `OpenConsole.exe`（`scripts/fetch-conpty.sh` 下载并核对 SHA-256）：Windows 10 和较早的 Windows 11 自带的 ConPTY 会打乱命令标记的顺序，命令块会错行。升级版本时改脚本里的版本号和校验值。

### 费用

仓库公开时，标准 GitHub 托管机器免费。不要改用 larger runner（公开仓库也收费），也不要在仓库转为私有后继续跑这些 workflow（macOS 和 Windows 会很快用完免费分钟）。每个任务都设了超时，同一分支的新运行会取消旧的。

## 还没做

- **代码签名**：macOS 安装包目前只有临时签名，首次打开需要在"系统设置 → 隐私与安全性"里点"仍要打开"；正式分发需要 Apple Developer ID 签名和公证（notarization），Windows 需要代码签名证书。证书准备好后放进仓库 Secrets，在 `release.yml` 里加签名步骤。
- **应用内自动更新**：cargo-packager 自带更新签名（`cargo packager signer`），等有正式用户后再接。
- 应用图标：`scripts/make-icons.py` 生成 `packaging/icons/` 下的全部文件，改图标就改这个脚本再运行一次。
