# 安装

安装包在 [Releases 页面](https://github.com/AtlanticSalmon-fx/shellscape/releases/latest)。

| 系统 | 下载哪个 | 要求 |
|---|---|---|
| macOS，Apple 芯片（M1 及以后） | `Shellscape-aarch64.dmg` | macOS 11 或更新 |
| macOS，Intel | `Shellscape-x86_64.dmg` | macOS 11 或更新 |
| Windows（推荐） | `Shellscape-x86_64-setup.exe` | 64 位 Windows 10 1809 或更新；只装给当前用户，不需要管理员权限 |
| Windows，统一部署 | `Shellscape-x86_64.msi` | 同上；装给所有用户，需要管理员权限 |
| Ubuntu 22.04+、Debian 12+ | `Shellscape-x86_64.deb` | x86_64，Vulkan 或 OpenGL 驱动 |
| 其他 Linux | `Shellscape-x86_64.AppImage` | x86_64，glibc 2.35 或更新，FUSE 2 |

macOS 上不确定是哪种芯片：点左上角苹果菜单 →“关于本机”。

## 系统提示“未知开发者”

Shellscape 还没有购买苹果和微软的开发者证书，所以第一次打开时系统会拦一下。这不代表文件有问题；想确认文件没被改过，见下面的[核对文件](#核对文件)。请只从上面的 Releases 页面下载。

### macOS

1. 打开 .dmg，把 Shellscape 拖进“应用程序”。
2. 双击打开一次，系统提示无法验证开发者，关掉提示（**不要**点“移到废纸篓”）。
3. 打开“系统设置”→“隐私与安全性”，往下滚动，在 Shellscape 那一条旁边点“仍要打开”。
4. 再次弹出提示时点“打开”，可能需要输入开机密码。

之后双击就能正常打开。步骤和[苹果的说明](https://support.apple.com/zh-cn/102445)一致。

如果提示的是“已损坏”，说明下载不完整或文件被改过：删掉重新下载。

### Windows

1. 运行安装程序时如果出现蓝色窗口“Windows 已保护你的电脑”，点“更多信息”。
2. 点“仍要运行”。

.msi 还会弹出“用户账户控制”，发布者显示为“未知”，点“是”。

如果电脑开着“智能应用控制”（部分 Windows 11 默认开启），没有签名的程序会被直接拦下，而且[不能单独放行某一个程序](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions)。不建议为了 Shellscape 关掉它，可以等有签名的版本，或者[自己编译](../README.md#从源码运行)。

### Linux

```bash
sudo apt install ./Shellscape-x86_64.deb      # Ubuntu / Debian

chmod +x Shellscape-x86_64.AppImage           # 其他发行版
./Shellscape-x86_64.AppImage
```

AppImage 提示缺少 FUSE 时，装 `libfuse2`（Ubuntu 24.04 起叫 `libfuse2t64`），或者加参数运行：`./Shellscape-x86_64.AppImage --appimage-extract-and-run`。

## 核对文件

每个版本都附带 `SHA256SUMS.txt`。算出下载文件的 SHA-256，和里面对应的一行比较：

```bash
shasum -a 256 Shellscape-aarch64.dmg                      # macOS
sha256sum Shellscape-x86_64.deb                           # Linux
```

```powershell
Get-FileHash Shellscape-x86_64-setup.exe                  # Windows（不分大小写）
```

## 更新和卸载

还没有自动更新。装新版本时直接下载安装，覆盖旧的即可，设置会保留。

- **macOS**：把“应用程序”里的 Shellscape 移到废纸篓。
- **Windows**：“设置”→“应用”→“已安装的应用”里卸载。
- **Linux**：`sudo apt remove` 对应的包，或删掉 AppImage 文件。

卸载不会删除设置。想一起清掉，再删这些目录：

| | 设置 | 历史命令、会话 |
|---|---|---|
| macOS | `~/.config/shellscape` | `~/Library/Application Support/shellscape` |
| Windows | `%APPDATA%\shellscape` | `%LOCALAPPDATA%\shellscape` |
| Linux | `~/.config/shellscape` | `~/.local/state/shellscape` |
