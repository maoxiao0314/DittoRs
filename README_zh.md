# DittoRs

[![CI](https://github.com/maoxiao0314/DittoRs/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/maoxiao0314/DittoRs/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/maoxiao0314/DittoRs?label=release)](https://github.com/maoxiao0314/DittoRs/releases/latest)
[![License](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows_10_%26_11-x64_%7C_ARM64-0078D4)
![Linux x86_64](https://img.shields.io/badge/Linux_x86__64-X11_%7C_Wayland-555555)
![macOS 13+](https://img.shields.io/badge/macOS_13%2B-Apple_Silicon_%7C_Intel-333333)

[English](README.md) · [简体中文](README_zh.md) · [版本下载](https://github.com/maoxiao0314/DittoRs/releases) · [参与贡献](CONTRIBUTING.md)

**Windows 10 22H2 / 11（x64、ARM64）· Linux（x86_64，X11、Wayland）· macOS 13+（Apple 芯片、Intel）**

DittoRs 是用 Rust 和 GPUI Kit 编写的原生剪贴板管理器。可从 [Ditto](https://github.com/sabrogden/Ditto) 迁入分组、置顶与别名，搜索历史、批量粘贴或按顺序使用队列。界面跟随系统语言，也可手动选择简体中文或英文。

**v0.11.10** 改进了 Windows 长截图和表格识别。重压缩可回收删除记录留下的空间，检查更新时可直接阅读新版说明。[MSI 升级失败后的恢复方法](docs/SIGNING.md#windows-upgrade-recovery) · [小窗截图](assets/screenshots/compact-dark.png) · [更新记录](CHANGELOG.md) · [性能实测](docs/benchmarks/v0.11.0.md) · [五款工具对比](#剪贴板工具对比)

升级前请先[备份当前数据](docs/MIGRATION.md#upgrading-dittors)。第一次以可写方式打开时会更新索引，回退时请用旧版恢复原备份。

**Windows** · [**x64 快速安装 EXE**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-x64-setup.exe) · [**ARM64 快速安装 EXE**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-arm64-setup.exe) · [x64 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors-v0.11.10-x86_64-pc-windows-msvc.zip) · [ARM64 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors-v0.11.10-aarch64-pc-windows-msvc.zip) · [x64 MSI](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-x64.msi) · [ARM64 MSI](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-arm64.msi) · [Scoop](#scoop)

**Linux** · [Debian / Ubuntu .deb](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors_0.11.10_amd64.deb) · [便携版 .tar.gz](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors-v0.11.10-x86_64-unknown-linux-gnu.tar.gz) · [安装与快捷键](#linux)

**macOS** · [Apple 芯片 DMG](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-macos-arm64.dmg) · [Intel DMG](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-macos-x86_64.dmg) · [Homebrew](#macos)

[SHA-256](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/SHA256SUMS.txt) · [核验构建来源](docs/SIGNING.md)

![搜索 ditto、筛选代码、预览图片并将色值粘贴到空白输入框](assets/screenshots/demo-zh.gif)

*Windows 11，150% 缩放。演示使用独立合成历史，最后将色值 `#D97757` 复制并粘贴到测试窗口。*

<details>
<summary>简体中文截图 · 快速粘贴、图片预览与设置</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/quick-paste-dark.png">
  <img src="assets/screenshots/quick-paste-light.png" alt="快速粘贴窗口中置顶的 JSON 条目、别名与右侧语法高亮预览">
</picture>

*置顶 JSON 条目的别名为 `lookup`。[浅色](assets/screenshots/quick-paste-light.png) · [深色](assets/screenshots/quick-paste-dark.png)*

[单栏悬浮预览](assets/screenshots/floating-dark.png) · [侧栏图片预览](assets/screenshots/image-dark.png) · [快捷键](assets/screenshots/shortcuts-light.png) · [隐私](assets/screenshots/privacy-dark.png) · [窄窗数据页](assets/screenshots/data-dark.png) · [150% 缩放下的窗口边角](assets/screenshots/corners-150.png)。演示配置中的热键与默认值不同。

</details>

## 快速上手

### Windows

1. 使用快速安装 EXE、[Scoop](#scoop) 或 MSI 安装，从开始菜单启动 **DittoRs**。如果选择便携版，将整个 ZIP 解压到可写目录，运行 `dittors.exe`。GitHub 的 Source code 压缩包只包含源码。
2. 复制一段文字，回到编辑器按 **Ctrl + 反引号** 呼出历史，输入关键词，按 **Enter** 粘贴。单击托盘图标也可显示或隐藏窗口，右键打开菜单。
3. 按 **Ctrl+,** 打开设置，按 **Ctrl+O** [从 Ditto 迁入](#从-ditto-迁入)。若快捷键已被占用，可右键单击托盘图标，选择**设置**修改。选择**打开日志目录**可进入当前数据目录，查看 `capture.log`。

在 **设置 → 常规 → 语言** 中切换，立即生效。也可以编辑 `config.toml`。默认的 `language = "auto"` 会在 Windows 显示语言为中文时使用简体中文，其他语言使用英文。手动指定时填 `"en"` 或 `"zh-CN"`。

| 版本 | 配置与历史保存位置 |
| --- | --- |
| 安装版 | `%LOCALAPPDATA%\DittoRS` |
| 便携版 | 保留 `portable.flag` 时，存放于 `dittors.exe` 同级的 `data` 目录 |
| Scoop | 默认保存在 `%USERPROFILE%\scoop\persist\dittors\data` |

两个程序均支持 `--data-dir`，优先级高于环境变量 `DITTORS_DATA_DIR` 和默认目录。请把历史库存放在本机磁盘。[配置示例](docs/windows-config.example.toml)

**快速安装 EXE**　选择与系统匹配的 `DittoRs-0.11.10-windows-x64-setup.exe` 或 `DittoRs-0.11.10-windows-arm64-setup.exe`。确认选项后点击**安装**，程序会安装到 `%LOCALAPPDATA%\Programs\DittoRs-Quick`。旧版若没有**更新并重启**按钮，先从托盘退出，再运行一次新版快速安装 EXE。已有 MSI 用户可继续用 MSI。若要切换，请先从托盘退出，在 Windows「已安装的应用」中卸载旧版，保留原数据目录，再运行 EXE。两种安装方式共用当前账户的历史、设置和保险库。

**MSI 安装向导**会显示许可协议，默认安装到 `%LOCALAPPDATA%\Programs\DittoRS`。可更改路径、勾选桌面快捷方式、登录自启和安装完成后启动。升级时 Windows Restart Manager 会请求关闭正在运行的安装版，请先保存编辑内容。静默安装可用 `msiexec /i DittoRs-0.11.10-windows-x64.msi /qn /norestart`，按需追加 `INSTALLDIR="D:\Apps\DittoRs"`、`DESKTOPSHORTCUT=1` 或 `AUTOSTART=1`。

**更新提示文件占用或错误 1926？** 先保存编辑并从托盘退出。若之前的升级失败，且 Windows「已安装的应用」中已没有 DittoRs，请安装到默认目录，沿用原账户的数据。不要修改 `Config.Msi` 的权限。[查看恢复步骤](docs/SIGNING.md#windows-upgrade-recovery)

**安装停在原地？** Windows Installer 的系统策略检查有时会耗时约两分钟。如果 v0.11.6 完成页移出了屏幕，用 Alt+Tab 选中安装向导，按 Alt+空格选“移动”，用方向键移回后点 **Finish**，无需再点“修复”。请勿重复启动安装。若希望沿用安装版历史又不经过 MSI，请先退出旧版，将**新下载**的 ZIP 解压到独立目录，在首次启动前把其中的 `portable.flag` 改名为 `portable.flag.off`，再运行 `dittors.exe`。已有 `data` 的便携版请保留原标记。[检查安装日志与数据路径](docs/SIGNING.md#offline-windows-installation)

在“已安装的应用”或开始菜单的 **Uninstall DittoRs** 中卸载。程序文件、快捷方式和自启项会移除，历史、配置和保险库仍在上表的数据目录中。升级便携版时先退出程序，再替换可执行文件，保留 `data` 目录。

x64 和 ARM64 版均静态链接 Visual C++ 运行库，支持 Windows 10 22H2（19045）及以上版本。已在 Windows 11 x64 实测，Windows 10 完成了[兼容性审查与模拟测试](docs/WINDOWS_PITFALLS.md)，ARM64 已交叉编译并检查 PE 和安装包。尚未在 Windows 10 或 ARM64 设备上实测。

Windows 安装包和可执行文件目前没有 Authenticode 签名。下载后请[核验哈希和构建来源](docs/SIGNING.md)。

### Scoop

已安装 [Scoop](https://scoop.sh/) 和 Git 后，在 PowerShell 中添加项目维护的 bucket，再安装便携版。

```powershell
scoop bucket add dittors https://github.com/maoxiao0314/DittoRs
scoop install dittors/dittors
```

从开始菜单打开 **DittoRs**。更新前先从托盘退出，再运行 `scoop update dittors`。Scoop 保留整个 `data` 目录，包括历史、设置和保险库。安装版和 Scoop 使用独立目录，切换前请先备份。

### Linux

发布包在 Ubuntu 22.04（glibc 2.35）上构建。图形界面需要可用的图形驱动，隔离桌面测试使用 Mesa Lavapipe。下载上方对应文件后，从下载目录运行以下命令。

**Debian / Ubuntu** 安装后可从应用菜单打开 DittoRs。

```sh
sudo apt install ./dittors_0.11.10_amd64.deb
dittors-cli doctor
dittors --show
```

**便携版** 请解压到可写目录。保留 `portable.flag`，升级时保留同目录的 `data/`。

```sh
tar -xzf dittors-v0.11.10-x86_64-unknown-linux-gnu.tar.gz
./DittoRs/dittors-cli doctor
./DittoRs/dittors --show
```

安装版默认保存到 `$XDG_DATA_HOME/dittors`，未设置时使用 `~/.local/share/dittors`。托盘需要桌面提供 StatusNotifierWatcher。没有托盘时，运行 `dittors --show` 也能打开历史。再次唤起不会恢复已暂停的监听。

| [桌面能力](docs/ARCHITECTURE.md#linux-desktop-preview) | 打开与粘贴 |
| --- | --- |
| X11 | 按 **Ctrl + 反引号** 呼出，按 **Enter** 返回原窗口并通过 XTest 自动粘贴。缺少 XTest 时需手动粘贴。 |
| Wayland | 在合成器中绑定 `dittors --toggle`。按 **Enter** 将选中内容写入剪贴板，再到目标应用手动粘贴。后台捕获和写回需要 `ext-data-control-v1` 或 `zwlr-data-control-v1`。两者均不可用时仍可浏览历史。 |

**Wayland 快捷键** 示例使用 Super+V。若已占用，请更换按键。便携版请将命令中的 `dittors` 换为可执行文件的绝对路径。

- [Sway](https://man.archlinux.org/man/sway.5.en) 配置中添加 `bindsym Mod4+v exec dittors --toggle`。
- [Hyprland](https://wiki.hypr.land/configuring/core/binds/) 的 Lua 配置中添加 `hl.bind("SUPER + V", hl.dsp.exec_cmd("dittors --toggle"))`。
- KDE Plasma 在系统设置的快捷键中为 `dittors --toggle` 添加自定义快捷键。

**Linux 离线识别（v0.11.10 之后的源码版）**。Debian 或 Ubuntu 用户可运行 `sudo apt install tesseract-ocr tesseract-ocr-eng tesseract-ocr-chi-sim` 安装英文和简体中文识别包，繁体中文另装 `tesseract-ocr-chi-tra`。重启 DittoRs 后，用 `dittors-cli doctor` 查看 `ocr_available` 和 `ocr_languages`。不安装 Tesseract 也可正常使用 X11 和 Wayland 的剪贴板功能。

Wayland 下不提供桌面贴图和按前景进程定制粘贴。用 `dittors-cli doctor` 查看会话、剪贴板协议和托盘状态。欢迎通过 [Issues](https://github.com/maoxiao0314/DittoRs/issues) 反馈 GNOME 或 KDE 的显示问题，请注明桌面版本、会话类型和缩放比例，截图仅使用合成内容。

### macOS

**DMG 安装** · 下载与 Mac 芯片对应的镜像，打开后将 **DittoRs.app** 拖入“应用程序”。推出镜像，从“应用程序”启动 DittoRs。随附的命令行工具位于 `/Applications/DittoRs.app/Contents/MacOS/dittors-cli`。

**Homebrew 安装** · 使用项目维护的 [Tap](https://docs.brew.sh/Taps) 安装后，终端可直接运行 `dittors-cli`。

```sh
brew tap maoxiao0314/dittors https://github.com/maoxiao0314/DittoRs.git
brew install --cask maoxiao0314/dittors/dittors
```

**首次启动** · DittoRs 使用 ad-hoc 签名，未经 Apple 公证。如果 Gatekeeper 提示无法验证开发者，请先[核验下载文件及构建来源](docs/SIGNING.md)。确认可信后，前往[系统设置 → 隐私与安全性](https://support.apple.com/zh-cn/102445)，点按“仍要打开”并确认。

单击菜单栏图标或按 **Control + 反引号** 呼出历史。右键菜单可打开设置、暂停监听或退出。需要自动粘贴时，在[系统设置 → 隐私与安全性 → 辅助功能](https://support.apple.com/zh-cn/guide/mac-help/mh43185/mac)中启用 **DittoRs**，若列表中没有该应用，点 **+** 添加。未授权时，按 **Return** 只会复制所选内容，再到目标应用按 **⌘V** 粘贴。

数据默认保存在 `~/Library/Application Support/DittoRs`。Homebrew 卸载时加上 `--zap` 还会移除默认配置文件和登录自启项，请先备份设置。

CI 在 [Mac 上运行原生测试并挂载校验两种架构的镜像](docs/ARCHITECTURE.md#macos-backend)。欢迎 Mac 用户通过 [Issues](https://github.com/maoxiao0314/DittoRs/issues) 反馈菜单栏、多屏和跨应用粘贴体验，请注明 macOS 版本和芯片型号，示例仅使用合成内容。

### 首次使用与更新

新建的空库会显示呼出快捷键，并提供 Ditto、CopyQ、EcoPaste 和 ClipboardX 的导入入口。点击**跳过**即可从空库开始。暂停监听时，托盘或菜单栏图标会显示暂停符号。

在 Windows 上再次启动 DittoRs 会唤起已有窗口。已暂停的监听在唤起、锁屏和解锁后仍保持暂停。

在 **设置 → 关于** 中查看版本和后端，点击**复制诊断信息**可获取不含路径和历史的简短摘要。可在该页或托盘菜单里**检查更新**。程序用系统 `curl` 查询 GitHub 最新版本，默认不自动联网。开启 `check_for_updates = true` 后每天最多自动检查一次。点击更新提示条的**更新日志**可先查看新版改动。关于页还可离线查看当前版本说明。Windows 和 macOS 用户也可以复制升级命令自行执行。

Windows 安装版检测到较新的稳定版后，可点击**更新并重启**。快速安装版会下载同架构的 EXE 并静默升级，MSI 版继续使用 Windows Installer。程序先校验安装包，再退出、升级并用原配置重新启动。请先保存编辑、完成数据任务、关闭贴图并清空粘贴队列。v0.11.8 及更早的快速安装版、早于 v0.11.5 的 MSI 版需要先手动升级一次。便携版请从发布页下载，包管理器安装的版本请通过原渠道更新。

## 搜索与粘贴

每个数据目录由一个桌面实例负责监听。再次启动 DittoRs 会打开已有窗口，暂停中的监听会保持暂停。

想让窗口更小，可按 **F3** 收起预览，再拖动边缘或四角。列表窗口最小为 **336 × 256** 逻辑像素，默认记住上次尺寸。小窗下可从 **…** 菜单打开队列、保险库或选择粘贴操作。

Windows、X11 和 macOS 在**设置 → 常规**中提供两个独立开关。

- **单栏悬浮预览**默认开启。按 **F3** 收起侧栏，在一条记录上悬停，或在搜索框为空时按空格。浮窗跟随当前行，大小随内容调整。移入浮窗后，滚轮可滚动长文或缩放图片。悬停不会改变待粘贴的选中项。
- **失焦收起为桌面悬浮胶囊**默认关闭。配合**失去焦点时隐藏**使用，切到其他应用时会在屏幕边缘保留一个小按钮。点击它重新打开历史，点击 × 收起胶囊。胶囊不显示剪贴板内容。

开启同页的**记住上次浏览位置**后，再次呼出会恢复分组、选中行、滚动位置和普通搜索词。该选项默认关闭，记录只保留在内存中，锁屏或退出即清除。

普通文本可搜索前 **131,072 个 Unicode 字符**，列表摘要最多 2,000 个字符，粘贴仍使用完整原文。新导入的 Ditto 记录即使标题与短正文不同，也能分别检索。一两个汉字也能直接查找。命中短词索引时可按字段筛选，索引不可用时会回退到数据库查询。

点击**链接**或**代码**可添加 `type:link` 或 `type:code`。选择**全部**只清除类型，其余条件保留。悬停在条目上可置顶、复制、编辑、贴图或删除。选中色值后，可在预览里直接复制 HEX、RGB 或 HSL。

点击搜索框旁的图钉，选择**隐藏置顶**。图标会变成带斜线的眼睛，编号快捷键从最近复制的未置顶记录开始。这个偏好（`hide_pinned = true`）在重启后保留，也可以在**设置 → 常规**中调整。选择**显示全部记录**即可恢复原有置顶顺序。手动输入 `pin:true` 或 `pin:false` 只覆盖本次搜索。

用 `app:code pin:true` 查找指定应用的置顶内容，`type:img ocr:发票` 查找带“发票”字样的截图，`file:.rs` 搜索复制的文件路径。点击搜索框下方的标签可以单独移除一项筛选条件。文件条目引用原文件，移动或删除原文件后可能无法粘贴。

截图的**来源**指把图片写入剪贴板的应用，可能是截图工具，和画面中的应用不同。Wayland 和部分截图工具不提供来源。预览会区分采集时未获取到应用和导入记录缺少应用名两种情况。这些提示不会写入应用名，也不会参与 `app:` 检索。

用 `note:"会议 纪要"` 在备注中查找完整短语，`alias:签名` 按别名片段查找，`keep:true` 筛选已设为禁止自动删除的条目。多个条件用空格分隔。要查找字面文本，可把整个表达式加上引号，如 `"keep:true"`。

下表列出 Windows 和 Linux 默认快捷键。Windows、X11 和 macOS 支持全局热键和桌面贴图。离线识别使用 Windows OCR、Apple Vision 或 Linux 上可选的本机 Tesseract。

[macOS](docs/macos-config.example.toml) 下按 **⌘Return** 仅复制，**⌘1–9** 按编号粘贴，**⌘E** 编辑文本，**⌘,** 打开设置。Alt 对应 Option。呼出历史和粘贴队列下一条的全局快捷键仍使用 Control。

| 快捷键 | 操作 |
| --- | --- |
| Ctrl + 反引号 / Esc | 呼出历史 / 返回上层或隐藏 |
| Ctrl+Shift+K | 固定窗口，切换应用时保持显示 |
| ↑ ↓ 或 Ctrl+P / Ctrl+N | 选择上一条、下一条 |
| Page Up / Page Down · Ctrl+Home / Ctrl+End | 按页移动、跳到首条或末条，按住 Shift 可连续扩选 |
| Ctrl+Shift+P / Ctrl+D | 在当前搜索中切换只看置顶、切换禁止自动删除 |
| Enter / Shift+Enter / Ctrl+Enter | 默认粘贴、临时切换另一种粘贴模式、仅复制 |
| Alt+Enter / Ctrl+1–9 | 粘贴所有格式、按序号直接粘贴 |
| Ctrl+单击 / Shift+单击 | 按点选顺序多选、连续选择 |
| Ctrl+Shift+Enter / Ctrl+Shift+V | 逆序粘贴、文本变换 |
| Ctrl+G / Ctrl+M / Ctrl+T | 浏览分组、移动条目、切换置顶 |
| F2 / Shift+F2 | 编辑文本条目、重命名当前分组 |
| F4 / Alt+Q / F6 | 设置别名、查找别名、绑定单条全局热键 |
| F3 / Ctrl+I / Ctrl+R | 预览、贴图到桌面、重新识别图片文字 |
| Ctrl+0 / Ctrl+滚轮 | 切换适应窗口和原图、在原图模式下缩放 |
| Ctrl+Q / Ctrl+Shift+Q / Ctrl+Shift+G | 加入队列、调整队列、在目标应用粘贴下一条 |
| Ctrl+Shift+L / Ctrl+L | 打开保险库、在库内锁定 |
| Ctrl+O / Ctrl+, | 从 Ditto 导入、打开设置 |

按 Ctrl+End 或 Ctrl+Shift+End 后，Enter 和 Ctrl+Q 会等待末条记录或整个选区加载完毕。等待期间如果两个键都按过，只执行最后一个命令。置顶或编辑请等选区显示后再操作。

队列会记住选中时的内容版本。若内容已变更或被删除，DittoRs 会移除队列中的旧版本并提示。再次按 Ctrl+Shift+G 才会粘贴下一条。临时读取失败时，原条目仍保留在队首。

拖动顶栏标题或空白处可移动窗口。切换应用时，设置、编辑器、表单和菜单保持打开，保险库会自动上锁。

默认单击选中、双击粘贴。可在设置中启用单击粘贴，指定中键动作和列表密度。在历史、设置、文本编辑和保险库视图中均可拖动四边或四角调整窗口大小。在常规设置中开启尺寸记忆可保留调整结果。纯文本模式仍保留图片和文件的原始格式。

在 Windows 上可从历史行或悬浮预览拖出图片，按 Esc 取消。拖放不会改写系统剪贴板，普通截图还会提供[临时 PNG 文件](PRIVACY.md#what-stays-on-disk)。有些终端只插入路径，请在临时文件过期前发送或另存。超宽图片缩小后不足一行且有识别文字时，悬浮窗优先展示可滚动的文字，按 F3 可查看原图。

在 **设置 → 快捷键** 中点击按键组合，再按下新组合。Esc 取消录制，Backspace 解除可选的全局绑定。纯文本粘贴最近一条、暂停或恢复监听默认未绑定。编号粘贴可选 Ctrl、Alt 或 Command（仅 macOS），也可关闭。[配置示例](docs/windows-config.example.toml)

隐藏窗口会将编辑草稿保留在内存中，退出程序后清除。连续按两次 Esc 可放弃修改。编辑文本时按 Ctrl+S 以纯文本替换原条目，按 Ctrl+Shift+S 另存为新条目。macOS 也支持 ⌘S 和 ⇧⌘S。右键菜单和预览栏的“图片另存为…”支持按原始分辨率导出 PNG 或 WebP。

Windows 可自定义 38 个窗口内动作和 4 个全局动作。全局热键使用系统 `RegisterHotKey`，不安装底层键盘钩子。

在**设置 → 隐私**选择自动识别或已安装的语言。三端共用对比度调整、透明背景处理和长图分段。自动模式下，Windows 按行合并中英文结果，macOS 由 Vision 检测语言，Linux 优先使用已安装的简体或繁体中文模型，并在有英文模型时同时识别英文。手动指定的语言不可用时，不会静默换用其他模型。

**使用自己的 OCR 模型（v0.11.10 之后的源码版）**。Windows 请将 [Tesseract 5](https://github.com/tesseract-ocr/tesseract/releases) 安装到默认位置，Apple Silicon 可运行 `brew install tesseract`，Intel Mac 可使用安装在 `/usr/local/bin` 或 `/opt/local/bin` 下的 Tesseract，Debian 或 Ubuntu 可安装 `tesseract-ocr`。重启 DittoRs，进入**设置 → 隐私 → 图片识别 → 选择模型…**，选择一份来源可信的 [`.traineddata` 文件](https://github.com/tesseract-ocr/tessdata_fast)，例如简体中文的 `chi_sim.traineddata`。验证通过后才会保存。点**恢复默认**可切回原来的识别引擎和语言。

也可在 `config.toml` 顶层填写绝对路径，例如 `ocr_model = 'C:\OCR\eng.traineddata'`，清空为 `""` 即恢复默认。DittoRs 只保存路径，不下载或复制模型，请保留原文件。运行 `dittors-cli doctor` 可检查 `ocr_available=true` 和 `ocr_model=custom`。切换模型不会批量改写旧图的识别文字。

选中图片按 **Ctrl+R** 可重新识别。预览中的识别文字可以单独滚动和更正，不会改变原图。没识别出文字时会保留原有校正。细小汉字、标点和数字仍建议对照原图核实。

### 空闲时卸载弹窗

要在弹窗隐藏后释放渲染资源，在 `config.toml` 顶层设置 `idle_unload_ui_secs = 60` 并重启 DittoRs。后台进程继续监听剪贴板和快捷键。下次呼出时需要重建界面，可能明显变慢。[查看驻留与卸载的实测差异](docs/benchmarks/v0.11.0.md#desktop-and-binary-sizes)。尚有编辑草稿、贴图或排队待粘贴的内容时，界面会继续驻留。

默认值 `0` 保留预加载弹窗。也可以用 `dittors --daemon` 仅为本次启动开启双进程模式，此时配置值为零则使用 60 秒超时。

## 从 Ditto 迁入

请使用数据已完整写入的离线 `Ditto.db` 备份。历史为空时，若检测到本机数据库，可点击“只读导入”。也可按 `Ctrl+O` 选择文件，或在程序目录中用 PowerShell 执行以下命令。第一条抽样导入最新的 1,000 条，第二条从同一份未改动的快照继续导入。

```powershell
.\dittors-cli.exe import-ditto .\Ditto.db --limit 1000
.\dittors-cli.exe import-ditto .\Ditto.db
.\dittors-cli.exe search "type:img" --count-only
.\dittors-cli.exe search "keep:true" --offset 20 --limit 20
```

迁移器以只读方式分批读取，保留分组、置顶顺序、备注、别名、格式名和原始载荷字节。请核对 `skipped` 和 `skipped_groups` 中跳过的损坏记录数，确认结果前保留源备份。

最后一条搜索跳过前 20 条匹配记录，再显示 20 条。加上 `--count-only` 可只统计这一页的记录数，隐藏剪贴板正文。默认每页最多 20 条。

### 从其他工具迁入与 JSONL 交换

在 **设置 → 数据 → 迁移历史** 中选择 CopyQ 导出文件、EcoPaste 或 ClipboardX 离线数据库，也可以导入 JSONL。请保留数据库旁的原始资源目录。[迁移指南](docs/MIGRATION.md) 列出了支持的版本和命令示例。

短文本可以直接保存在 SQLite 中，较大载荷按内容去重并写入打包文件。迁移整份档案时，请使用[完整备份](#隐私与恢复)，单独复制 `history.db` 可能缺少图片等原始载荷。

便携版请先启动一次 DittoRs，初始化 `data`，再从解压目录打开 PowerShell，执行 `.\dittors-cli.exe export-jsonl history.jsonl`。请将 JSONL 与配套的 `.assets` 目录一起保存。两者均未加密，导出不包含保险库。

CopyQ、EcoPaste、ClipboardX 和 JSONL 导入使用目标配置的隐私规则，JSONL 导出使用源配置。Ditto 导入保留全部历史。连续批量写入剪贴板可能覆盖尚未读取的内容，建议用 [CLI 文件导入](docs/MIGRATION.md)。

## 隐私与恢复

打开**设置 → 数据 → 无损重压缩**可查看**历史库总占用**，导入和重压缩结束后自动刷新。运行 `dittors-cli stats --disk` 可查看字节数。统计包含数据库、日志、搜索索引和历史载荷，不含保险库与备份。

在**设置 → 数据**中点击**开始重压缩**，或运行 `dittors-cli recompress`，可比较无损编码并回收已删除记录留下的空隙。已压缩的图片可能只缩小很少。期间仍可复制粘贴，停止后保留已完成的批次。[空间要求与统计口径](docs/MIGRATION.md#recompressing-history)

[隐私政策](PRIVACY.md)

**普通历史、截图和备份中的普通内容均未加密。** 默认策略跳过实时文本中识别出的凭据。可切换到 `ephemeral` 在内存中限时暂存，或先创建保险库，再选择 `vault`。检测可能漏判。已有历史和导入记录仍保存在普通历史中。

在 **设置 → 隐私** 中可查看并切换各类检测规则。用虚构样本**测试已保存的规则**，再按需添加区分大小写的关键词、Rust 正则表达式或白名单。白名单会放行整段命中的文本，建议精确限定范围。请保留系统隐私标记保护，避免误存密码管理器中的内容。可选的跳过提示只显示规则类别。配置示例见 [Windows](docs/windows-config.example.toml)、[Linux](docs/linux-config.example.toml) 和 [macOS](docs/macos-config.example.toml)。

在 **设置 → 数据** 卡片中直接填写限制，按 Enter 保存或点击撤销。保留条数和天数默认不限，启用后也会清理超限的导入记录。置顶和永不清理条目不占额度。载荷体积上限只影响新捕获。**隐私** 页可以忽略指定进程或无法识别的来源。若某次复制没有出现，可查看数据目录中的 `capture.log`。日志只记录跳过原因，不含剪贴板正文。

在设置页可以导出快照，或从可信归档恢复到新目录。恢复后程序重启并保留原目录。备份包含配置、一致的数据库快照、引用的载荷以及已有保险库的密文。请妥善保存主口令，备份无法找回遗失的口令。

命令行导出时需指定新文件名，恢复时仅接受新目录或空目录。DittoRs 运行期间也可使用 `doctor` 检查存储与桌面服务。检测到同一数据目录已有实例时，诊断会跳过热键注册。如需单独验证热键，请先退出 DittoRs。

```powershell
.\dittors-cli.exe backup .\history.tar
.\dittors-cli.exe --data-dir .\restored restore .\history.tar
.\dittors-cli.exe --data-dir .\restored doctor
```

若发现隐私问题，请参阅[私密报告指南](SECURITY.md)。[性能测试说明](docs/PERFORMANCE.md)介绍了如何用合成数据比较两个版本。

## 剪贴板工具对比

2026 年 12 月 26 日，在 Windows 11 x64 上分两轮测试，每轮使用全新的离线 Windows Sandbox。五款工具按表中顺序运行，各使用 9,000 条中英混合文本和 1,000 张合成 PNG。体积单位为 MiB，两轮完全一致。时间按**第一轮 / 第二轮**列出，单位为 ms。

| 工具 | 下载 | 解压 | 万条历史 | 空库启动 | 带库重启 | 呼出 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| DittoRs v0.11.0 | 6.89 | 14.77 | 4.40 | 211.64 / 187.90 | 30.31 / 29.81 | 19.31 / 21.37 |
| Ditto 3.25.113.0 | 4.88 | 12.95 | 4.43 | 109.40 / 95.40 | 33.91 / 15.77 | 119.95 / 104.01 |
| CopyQ v17.0.0 | 23.97 | 64.10 | 0.78 | 1923.80 / 1554.48 | 1130.40 / 960.01 | 153.06 / 136.10 |
| EcoPaste v2.3.0 | 14.10 | 26.37 | 4.76 | 1214.07 / 782.96 | 568.42 / 429.01 | 24.92 / 17.72 |
| ClipboardX v0.8.24 | 15.97 | 42.47 | 7.11 | 626.76 / 608.59 | 44.67 / 39.74 | 2.91 / 3.49 |

启动和重启计到输入队列空闲。呼出从带库运行稳定后触发，计到窗口可见，CopyQ 包含命令行往返，其余四款使用快捷键。v0.11.0 的两轮空库检查都需要再次启动才能显示窗口。v0.11.1 修复了 Windows 暂无前台窗口时首次热键失效的问题。[呼出复测、进程树与原始数据](docs/BENCHMARKS.md)

DittoRs 空闲私有内存为 **48.85 / 48.75 MiB**，搜索并隐藏后为 **50.75 / 50.59 MiB**。CLI 搜索 `09999` 和 `剪贴` 的中位耗时分别为 **0.385 / 0.426 ms** 和 **0.198 / 0.186 ms**。每轮各预热一次、计时九次，不含进程启动和界面绘制。

在另一组 Linux 百万条记录测试中，v0.10.0 与 v0.11.0 的 33 项结果一致。`ocr:编译` 全量计数从 72.702 ms 降到 1.748 ms，`中文` 首页查询从 0.280 ms 增至 0.291 ms。[版本对比与复现步骤](docs/benchmarks/v0.11.0.md)

## 在 Linux 上构建

安装 [rustup](https://rustup.rs/) 后，在仓库根目录执行以下命令。依赖包名称以 Debian / Ubuntu 为例。

```sh
sudo apt install build-essential pkg-config libfontconfig1-dev libwayland-dev libxcb1-dev libxkbcommon-x11-dev
bash scripts/build-linux-release.sh
./target/release/dittors --show
```

两个程序均在 `target/release/`。参阅 [Xvfb 与 Sway 隔离测试](docs/TESTING.md#isolated-linux-desktop-tests)。

## 在 macOS 上构建

安装含 Metal 工具链的 Xcode 及稳定版 Rust。自动化测试使用独立粘贴板，桌面实测请使用测试账户。

```sh
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo test --locked --workspace
cargo build --locked --release --workspace
./target/release/dittors --data-dir target/mac-profile --show
```

## 在 Windows 上构建

通过 [rustup](https://rustup.rs/) 安装 Rust。安装 Visual Studio Build Tools 时勾选“使用 C++ 的桌面开发”、MSVC x64 和 Windows 11 SDK。在仓库根目录打开 PowerShell。

```powershell
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
cargo test --locked --workspace
cargo build --locked --release
```

先从托盘退出调试实例，再执行后续命令。两个可执行文件均位于 `target\release`。首次贡献可查阅[贡献指南](CONTRIBUTING.md)，按模块选取对应的测试命令。

[架构](docs/ARCHITECTURE.md) · [测试](docs/TESTING.md) · [变更记录](CHANGELOG.md) · [GPL-3.0-only](LICENSE)
