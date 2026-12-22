# DittoRS 1.0

Windows 11 x64 本地剪贴板管理器。主程序常驻托盘，按 **Ctrl + 反引号** 呼出已预热的搜索窗口。右键托盘可暂停监听、导入 Ditto 数据或退出。若系统提示缺少 `VCRUNTIME140.dll`，请安装 Microsoft Visual C++ x64 可再发行组件。

## 安装与数据

- **便携版**　将 ZIP 完整解压到可写的本地磁盘，运行 `clip-app.exe`。保留 `portable.flag`，数据写在同级 `data\`。移动目录前先关闭开机自启，移动后重新启用。
- **安装版**　MSI 按当前用户安装到 `%LOCALAPPDATA%\Programs\DittoRS`，从开始菜单启动。数据保存在 `%LOCALAPPDATA%\DittoRS`。
- **指定目录**　应用和 CLI 均支持 `--data-dir <目录>`，优先于 `DITTORS_DATA_DIR` 和上述默认值。请把 WAL 数据库存放在 Windows 本地磁盘。Linux CLI 默认使用 `.dittors/`。
- **设置**　打开齿轮或按 `Ctrl+,`，可以开关当前用户自启、定位 `config.toml`、导出和恢复备份。自启只使用 HKCU Run 下的 `DittoRS` 值。主题支持 `system`、`light`、`dark`。在[示例配置](docs/windows-config.example.toml)里取消 `[colors]` 及所需颜色行的注释，即可用 `#RRGGBB` 覆盖配色。保存后自动重载。

## 从 Ditto 迁入

| 工作场景 | 沿用的 Ditto 操作 | DittoRS 的扩展 |
| --- | --- | --- |
| 查找 | 文本检索、嵌套分组、置顶、快捷别名 | 中文短词、文件路径、离线 OCR 和组合条件 |
| 粘贴 | 原格式、纯文本、多选合并、独立热键 | 按应用配置按键和延时、顺序队列、JSON 与 Markdown 变换 |
| 保存 | 多格式二进制载荷、备注、置顶顺序 | 按内容去重、自动压缩、独立加密保险库 |

先在 Ditto 中生成离线备份。按 `Ctrl+O` 选择 `Ditto.db`，或在发行包目录用 PowerShell 执行以下命令。首次可加 `--limit 1000` 按最新条目抽样，去掉限制后对同一份未改动的快照补全导入。

```powershell
.\clip-cli.exe import-ditto D:\Backup\Ditto.db --limit 1000
.\clip-cli.exe import-ditto D:\Backup\Ditto.db
.\clip-cli.exe search "中文" --count-only
.\clip-cli.exe search "type:img" --count-only
```

迁移器只读打开源库，流式分页，分批提交。保留分组层级、时间、权重、别名、备注及各格式的原始字节，包括 Office 私有格式。超长字段单独保留原始载荷，检索索引使用截断文本。损坏记录计入 `skipped` 或 `skipped_groups`，已提交的记录计入 `existing`。请核对这些计数并保留源备份。离线导入不会自动把旧凭据移入保险库。

## 常用快捷键

| 按键 | 操作 |
| --- | --- |
| Ctrl + 反引号 / Esc | 呼出 / 返回上层或隐藏并归还焦点 |
| ↑ ↓ / Ctrl+P、Ctrl+N | 上一条、下一条 |
| Enter / Shift+Enter / Ctrl+Enter | 默认粘贴、纯文本、仅复制。图片和文件保留原格式 |
| Alt+Enter / Ctrl 或 Alt 加 1–9 | 强制所有格式 / 直接粘贴前九条 |
| Ctrl 点选、Shift 连选 / Ctrl+Shift+Enter | 按选择顺序多选 / 逆序合并粘贴 |
| Ctrl+G / Alt+↑ / Alt+← | 分组树、上级、上一组 |
| Ctrl+F7 / F2 / Ctrl+M | 新建组、重命名组、移动条目 |
| Ctrl+T / Ctrl+Shift+↑ ↓ / Ctrl+D | 置顶、调整权重、切换永不清理 |
| F4 / Alt+Q / F6 | 设置别名、搜索别名、绑定条目全局热键 |
| Shift+F10 / Ctrl+Shift+V | 操作菜单、特殊粘贴 |
| F3 / Ctrl+0 / Ctrl+I | 预览、原图比例、桌面贴图 |
| Ctrl+R / Ctrl+Shift+C | 重新 OCR、复制识别文字 |
| Ctrl+Q / Ctrl+Shift+Q / Ctrl+Shift+G | 入队、查看队列、在目标程序粘贴下一条 |
| Ctrl+Shift+L / Ctrl+L | 打开保险库 / 在保险库内锁定 |
| Ctrl+O / Ctrl+, | 导入 Ditto.db / 设置与备份 |

搜索示例包括 `app:code pin:true`、`type:img ocr:报错`、`file:.rs`。主热键和队列热键通过 `RegisterHotKey` 注册，Windows 可能保留 Win+V。热键冲突时可从托盘打开并调整配置。

## 备份、恢复与诊断

设置页按 B 导出，按 R 再按 Enter 选择可信的 `.tar` 并恢复。恢复会先在新目录校验，再重启切换。根目录 `.active-profile` 记录生效的 `restored-*` 子目录，之前的数据会保留。需回退到初始数据时，退出应用，再将该指针文件改名。多次恢复前记录旧指针值，便于回到指定版本。

```powershell
.\clip-cli.exe backup D:\Backup\DittoRS.tar
.\clip-cli.exe --data-dir D:\Restored restore D:\Backup\DittoRS.tar
.\clip-cli.exe --data-dir D:\Restored doctor
.\clip-app.exe --data-dir D:\Restored
```

导出包含配置、SQLite 在线快照、所引用的 Blob 和可选的 `vault.db` 密文。导出拒绝覆盖已有文件，CLI 恢复只接受新目录或空目录。校验和能检测损坏，不能验证来源。**普通历史与备份中的普通载荷未加密**。敏感文本默认跳过，另可选内存限时保留或保险库。主口令丢失后无法解密，临时内容和粘贴队列不进入备份。

退出常驻程序后运行 `doctor`，以免应用本身占用热键。诊断会检查权限、OCR 语言包、热键注册、WAL、外键、Blob 引用和内容摘要。大库完整校验需要时间。`stats` 查看容量，`gc` 清理未引用的 Blob。

## 架构与构建

`clip-core` 实现模型、策略、查询和变换。`clip-store` 使用 SQLite WAL、FTS5 trigram 和短于三字符的 LIKE 回退，BLAKE3 寻址的载荷使用 Zstd 或可逐字节还原的 WebP。`clip-migrate` 负责只读迁移。`clip-win32` 隔离系统 API 和 WinRT OCR，`clip-app` 使用 GPUI Kit 1.0，`clip-cli` 提供命令行维护工具。

在 WSL2 的 Linux 文件系统中使用 Rust 1.100.1+、`x86_64-pc-windows-msvc` 目标、cargo-xwin、Clang/LLVM、LLD、Python 3.11+ 和 wixl。宿主机需要 Windows SDK 的 x64 `fxc.exe`。资源编译器默认 `llvm-rc-23`，其他安装可设置 `RC_x86_64_pc_windows_msvc`。首次构建或清理 target 后重新生成 16 个着色器。

```bash
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=/usr/bin/env
bash scripts/prepare-gpui-shaders.sh
cargo fmt --all -- --check
cargo test -p clip-core -p clip-store -p clip-migrate -p clip-cli
cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
cargo xwin test --workspace --target x86_64-pc-windows-msvc
cargo xwin build --release --workspace --target x86_64-pc-windows-msvc
python3 scripts/package.py
(cd target/dist && sha256sum -c ./*.sha256)
```

Cargo 生成 `dittors-cli.exe`，发行包中同一文件命名为 `clip-cli.exe`。只需便携版时可用 `python3 scripts/package.py --zip-only`，无需 wixl。默认在 `target/dist/` 输出便携 ZIP、MSI 和 SHA-256 校验文件。推送与工作区版本一致的标签（例如 `v1.0.0`）后，GitHub Actions 在 Windows 上编译着色器，在 Linux 上交叉编译并打包，上传产物后在 Windows 临时运行器验证便携备份往返和 MSI 安装、卸载，通过后创建 GitHub Release。
