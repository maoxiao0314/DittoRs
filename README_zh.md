# DittoRS

[English](README.md) · 简体中文

DittoRS 是一款用于 Windows 11 x64 的本地剪贴板管理器。按 **Ctrl + 反引号** 搜索历史，按 **Enter** 粘贴到原窗口。支持迁入 Ditto 数据库、通过 Windows 离线 OCR 搜索截图文字，以及将多条内容加入队列逐次粘贴。

## 开始使用

- **便携版 ZIP** — 完整解压到可写的本地磁盘，运行 `dittors.exe`。保留程序旁的 `portable.flag`，历史保存在同级 `data\` 目录。
- **安装版 MSI** — 为当前用户安装，从开始菜单启动。历史保存在 `%LOCALAPPDATA%\DittoRS`。
- **设置** — 按 `Ctrl+,` 打开常规、粘贴、隐私和数据四个分区，管理热键、主题、自启、应用规则、凭据策略及备份。偏好写入 [config.toml](docs/windows-config.example.toml) 后立即生效。主热键被占用时，可从托盘菜单打开窗口。

两个程序均支持 `--data-dir`。命令行指定的目录优先于 `DITTORS_DATA_DIR` 和上述默认值。请把 SQLite 数据保存在本地磁盘。若 Windows 提示缺少 `VCRUNTIME140.dll`，请安装 Microsoft Visual C++ x64 可再发行组件。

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

## 从 WSL2 构建

需要 Rust 1.100.1 或更高版本、MSVC x64 目标、cargo-xwin、LLVM 和 Windows SDK。着色器脚本通过 WSL Interop 调用 `fxc.exe`。

```bash
bash scripts/prepare-gpui-shaders.sh
source scripts/release-env.sh
cargo xwin build --locked --release --workspace --target x86_64-pc-windows-msvc
```

两个程序均位于 `target/x86_64-pc-windows-msvc/release/`。Rust 工作区将 GPUI Kit 界面、Win32 系统集成与平台无关的存储、检索和迁移代码分开维护。

[架构](docs/ARCHITECTURE.md) · [测试](docs/TESTING.md) · [参与贡献](CONTRIBUTING.md) · [变更记录](CHANGELOG.md) · [GPL-3.0-only](LICENSE)

<!-- 截图预留目录 assets/screenshots/ -->
