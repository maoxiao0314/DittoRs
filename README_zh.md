# DittoRs

[English](README.md) · [简体中文](README_zh.md) · [版本下载](https://github.com/maoxiao0314/DittoRs/releases) · [参与贡献](CONTRIBUTING.md)

DittoRs 是面向 **Windows 11 x64** 的原生剪贴板管理器，用 Rust 重新实现了 [Ditto](https://github.com/sabrogden/Ditto) 的分组、置顶、别名和多选粘贴，并提供离线截图搜索、桌面贴图和顺序粘贴队列。项目独立维护。

[**下载安装版**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.3.0/DittoRs-0.3.0-windows-x64.msi) · [便携版 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.3.0/dittors-v0.3.0-x86_64-pc-windows-msvc.zip) · [SHA-256 校验值](https://github.com/maoxiao0314/DittoRs/releases/download/v0.3.0/SHA256SUMS.txt)

从 v0.2.0 升级前，请先从托盘退出 DittoRs。安装版可直接运行新版 MSI，便携版请保留 `dittors.exe` 同级的 `data` 目录。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/quick-paste-dark.png">
  <img src="assets/screenshots/quick-paste-light.png" alt="快速粘贴窗口中置顶的 JSON 条目、别名与右侧语法高亮预览">
</picture>

*Windows 11、150% 缩放下的主窗口，选中一条置顶的 JSON 记录。[浅色](assets/screenshots/quick-paste-light.png) · [深色](assets/screenshots/quick-paste-dark.png)。截图使用独立的合成数据。*

## 快速上手

1. 在当前用户下安装 MSI，从开始菜单启动 **DittoRs**。如果选择便携版，将整个 ZIP 解压到可写目录，运行 `dittors.exe`。GitHub 的 Source code 压缩包只包含源码。
2. 复制一段文字，回到编辑器按 **Ctrl + 反引号** 呼出历史，输入关键词，按 **Enter** 粘贴。隐藏后程序常驻系统托盘。
3. 按 **Ctrl+,** 打开设置，按 **Ctrl+O** [从 Ditto 迁入](#从-ditto-迁入)。若快捷键已被占用，可从托盘菜单进入设置修改。

在 **设置 → 常规 → 语言** 中切换，立即生效。也可以编辑 `config.toml`。默认的 `language = "auto"` 会在 Windows 显示语言为中文时使用简体中文，其他语言使用英文。手动指定时填 `"en"` 或 `"zh-CN"`。

| 版本 | 配置与历史保存位置 |
| --- | --- |
| 安装版 | `%LOCALAPPDATA%\DittoRS` |
| 便携版 | 保留 `portable.flag` 时，存放于 `dittors.exe` 同级的 `data` 目录 |

两个程序均支持 `--data-dir`，优先级高于环境变量 `DITTORS_DATA_DIR` 和默认目录。请把历史库存放在本机磁盘。[配置示例](docs/windows-config.example.toml)

当前安装包和程序未签名。在 PowerShell 中执行 `Get-FileHash -LiteralPath (Read-Host '文件路径')`，输入下载文件的路径，将哈希值与 `SHA256SUMS.txt` 的同名记录核对。如提示缺少 `VCRUNTIME140.dll`，请安装 [Microsoft Visual C++ x64 运行库](https://aka.ms/vs/17/release/vc_redist.x64.exe)。

## 搜索与粘贴

用 `app:code pin:true` 查找指定应用的置顶内容，`type:img ocr:发票` 查找带“发票”字样的截图，`file:.rs` 搜索复制的文件路径。点击搜索框下方的标签可以单独移除一项筛选条件。文件条目引用原文件，移动或删除原文件后可能无法粘贴。

用 `note:"会议 纪要"` 在备注中查找完整短语，`alias:签名` 按别名片段查找，`keep:true` 筛选已设为禁止自动删除的条目。多个条件用空格分隔。要查找字面文本，可把整个表达式加上引号，如 `"keep:true"`。

| 快捷键 | 操作 |
| --- | --- |
| Ctrl + 反引号 / Esc | 呼出历史 / 返回上层或隐藏 |
| ↑ ↓ 或 Ctrl+P / Ctrl+N | 选择上一条、下一条 |
| Page Up / Page Down · Ctrl+Home / Ctrl+End | 按页移动、跳到首条或末条，按住 Shift 可连续扩选 |
| Ctrl+Shift+P / Ctrl+D | 在当前搜索中切换只看置顶、切换禁止自动删除 |
| Enter / Shift+Enter / Ctrl+Enter | 默认粘贴、纯文本粘贴、仅复制 |
| Alt+Enter / Ctrl+1–9 | 粘贴所有格式、按序号直接粘贴 |
| Ctrl+单击 / Shift+单击 | 按点选顺序多选、连续选择 |
| Ctrl+Shift+Enter / Ctrl+Shift+V | 逆序粘贴、文本变换 |
| Ctrl+G / Ctrl+M / Ctrl+T | 浏览分组、移动条目、切换置顶 |
| F4 / Alt+Q / F6 | 设置别名、查找别名、绑定单条全局热键 |
| F3 / Ctrl+I / Ctrl+R | 预览、贴图到桌面、重新识别图片文字 |
| Ctrl+0 / Ctrl+滚轮 | 切换适应窗口和原图、在原图模式下缩放 |
| Ctrl+Q / Ctrl+Shift+Q / Ctrl+Shift+G | 加入队列、调整队列、在目标应用粘贴下一条 |
| Ctrl+Shift+L / Ctrl+L | 打开保险库、在库内锁定 |
| Ctrl+O / Ctrl+, | 从 Ditto 导入、打开设置 |

纯文本模式仍保留图片和文件的原始格式。复制保密内容前，可从托盘菜单暂停监听。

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

一次 25.43 GB 离线快照实测中，完整迁入了 38,088 条记录、90,234 个格式载荷。去重与无损压缩后载荷占 1.78 GB，源快照保持不变。详见[实测数据与适用范围](docs/PERFORMANCE.md)。

## 隐私与恢复

**普通历史、截图和备份中的普通内容均未加密。** 默认策略跳过实时文本中识别出的凭据。可切换到 `ephemeral` 在内存中限时暂存，或先创建保险库，再选择 `vault`。检测可能漏判。已有历史和导入记录仍保存在普通历史中。

在设置页可以导出快照，或从可信归档恢复到新目录。恢复后程序重启并保留原目录。备份包含配置、一致的数据库快照、引用的载荷以及已有保险库的密文。请妥善保存主口令，备份无法找回遗失的口令。

命令行导出时需指定新文件名，恢复时仅接受新目录或空目录。运行 `doctor` 前先退出托盘程序，以便检查两个热键。

```powershell
.\dittors-cli.exe backup .\history.tar
.\dittors-cli.exe --data-dir .\restored restore .\history.tar
.\dittors-cli.exe --data-dir .\restored doctor
```

若发现隐私问题，请参阅[私密报告指南](SECURITY.md)。[性能测试说明](docs/PERFORMANCE.md)介绍了如何用合成数据比较两个版本。

## 在 Windows 上构建

通过 [rustup](https://rustup.rs/) 安装 Rust。安装 Visual Studio Build Tools 时勾选“使用 C++ 的桌面开发”、MSVC x64 和 Windows 11 SDK。在仓库根目录打开 PowerShell。

```powershell
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
cargo test --locked --workspace
cargo build --locked --release
```

先从托盘退出调试实例，再执行后续命令。两个可执行文件均位于 `target\release`。首次贡献可查阅[贡献指南](CONTRIBUTING.md)，按模块选取对应的测试命令。

[架构](docs/ARCHITECTURE.md) · [测试](docs/TESTING.md) · [变更记录](CHANGELOG.md) · [GPL-3.0-only](LICENSE)
