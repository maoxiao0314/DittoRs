# DittoRS

当前实现到 M6。Windows 主程序支持常驻托盘、分组与置顶、多选与顺序粘贴、文本变换、快捷别名、单条热键、后台导入、富预览、桌面贴图、离线 OCR 和加密保险库。CLI 支持导入 Ditto 备份、检索历史、维护 Blob 存储和诊断 Windows 监听。

## 启动 Windows 主程序

在 WSL2 Bash 的仓库根目录执行。首次构建、执行过 `cargo clean` 或更新 GPUI 渲染器后，先生成着色器。脚本使用 Windows SDK 的 x64 `fxc.exe` 和 Cargo 锁定的 HLSL 源文件，通过 WSL Interop 生成 16 个 DXBC 文件。若 SDK 安装在其他目录，可将环境变量 `GPUI_FXC_PATH` 设为该可执行文件的 WSL 路径。

```bash
bash scripts/prepare-gpui-shaders.sh
cargo xwin build --release -p clip-app --target x86_64-pc-windows-msvc
./target/x86_64-pc-windows-msvc/release/clip-app.exe &
```

启动时预建一个隐藏的 GPUI 窗口。按 Ctrl 加反引号或双击托盘图标打开，托盘右键菜单可打开窗口、暂停或恢复监听、导入 Ditto.db、退出程序。若热键已占用，用托盘打开，编辑配置中的 `hotkey`，例如 `"Ctrl+Alt+F10"`，保存后自动重载。系统可能优先使用 Win+V。

默认数据目录为 `%LOCALAPPDATA%\DittoRS`。首次运行自动创建 [config.toml](docs/windows-config.example.toml)、`history.db` 和 `blobs\`，保留已有配置。可通过 Windows 环境变量 `DITTORS_DATA_DIR` 指向独立的本地目录。请使用 Windows 本地磁盘存放 WAL 数据库。CLI 操作同一目录时需显式传入 `--data-dir` 并使用 Windows 版 CLI。

- `anchor` 支持 `caret`、`mouse`、`center`、`last`。拖动底栏或结果计数可移动窗口，`last` 在当前会话中沿用上次位置。每次呼出都会根据目标显示器的 DPI 和工作区限制位置与尺寸。`hide_on_blur` 默认开启。
- 搜索框支持中文短词和下文的结构化条件。方向键或 Ctrl+N、Ctrl+P 移动高亮，Ctrl 或 Alt 加 1 至 9 直接粘贴当前结果的前九项。
- Enter 或点击列表项执行默认粘贴。Shift+Enter 只粘贴文本，图片和文件保持原格式。Ctrl+Enter 仅复制。Esc 隐藏并归还焦点。
- 监听遵循 Windows 隐私标记和配置的黑名单，命中凭据规则的文本默认跳过。普通历史和截图原图未加密，复制敏感信息前可在托盘中暂停监听。

## 预览、贴图、队列和保险库

- F3 打开右栏，方向键选择或悬停预览。图片支持 Ctrl+0 切换 1:1、Ctrl+I 钉到桌面、Ctrl+R 重新识别。新截图默认离线识别，直接搜索文字或使用 `ocr:关键词`。
- Ctrl+Q 按选中顺序入队。Ctrl+Shift+Q 查看队列。在目标应用按 Ctrl+Shift+G 逐条粘贴。队列保存在当前进程的内存中。
- Ctrl+Shift+L 打开保险库，首次使用需创建主口令。配置 `sensitive_policy` 可选 `skip`、`ephemeral`、`vault`。锁定时仍可加密接收新条目。

详见 [M6 配置、快捷键与 Windows 验收](docs/M6_ACCEPTANCE.md)，包括双向拖放、OCR 延迟测量方法和隐私边界。

## 分组、批量粘贴和快捷操作

- Ctrl+G 打开分组树，Ctrl+F7 创建子组，Ctrl+M 移动所选条目。Ctrl+T 切换置顶，Ctrl+D 切换永不自动清理。
- 按住 Ctrl 依次点选或用 Shift 选择连续区间。Enter 按选中顺序合并，Ctrl+Shift+Enter 逆序合并。右键或 Shift+F10 打开操作菜单，Ctrl+Shift+V 直达特殊粘贴。
- F4 设置别名，Alt+Q 输入完整别名后按 Enter。F6 绑定单条全局热键。Ctrl+O 选择静止的 Ditto.db 备份，导入进度在主窗口与托盘显示。
- `theme`、`separator`、主热键、捕获与按进程粘贴规则支持热重载。配置解析失败或主热键冲突时继续使用原设置。

详见 [M5 快捷键与逐项验收](docs/M5_ACCEPTANCE.md)，包含 Office 私有格式白名单、配置回滚和合成迁移库的验证方法。

## 运行

从仓库根目录执行。CLI 默认使用当前目录下的 `.dittors/`，可在子命令前加 `--data-dir <目录>` 切换。压测会追加合成数据，每批最多 500 条，保留既有记录。需要独立样本时选一个新的空目录。

```bash
cargo run --release -p clip-cli -- bench --count 10000
cargo run --release -p clip-cli -- search 中文 --limit 3
cargo run --release -p clip-cli -- search 'app:code ocr:报错 file:.rs pin:true'
cargo run --release -p clip-cli -- stats
cargo run --release -p clip-cli -- gc
```

搜索条件按 AND 组合，含空格的词或值可用双引号包围，如 `group:"SQL Lab"`。支持 `type:img`、`app:`、`group:`、`pin:true` / `pin:false`、`ocr:`、`file:`。普通词同时匹配正文预览、OCR、路径、备注、快捷文本和来源应用。

每个索引词按 Unicode 字符数选择路径。至少 3 个字符使用 FTS5 trigram，1–2 个字符使用转义后的 LIKE。分组名通过 groups 表匹配。`plan` 显示实际使用的查询条件，`returned` 是本页条数。压测的每次检索包括解析、执行 SQL 和读取最多 20 条结果，目标为单次低于 15 ms。

## 导入 Ditto 离线备份

使用静止且已完成 WAL 检查点的 SQLite 备份。导入器以只读、不可变模式打开原文件，遇到非空的源 WAL 会拒绝导入。目标普通历史以明文保存，建议选择只有自己可访问的目录。加上 `--count-only` 可在核验时隐藏预览。

```bash
cargo run --release -p clip-cli -- import-ditto /path/to/Ditto.db --out ./sample --limit 1000
cargo run --release -p clip-cli -- --data-dir ./sample search 中文 --limit 1000 --count-only
cargo run --release -p clip-cli -- --data-dir ./sample search type:img --limit 1000 --count-only
```

- `--limit` 按 `lDate`、`lID` 降序限制扫描的普通条目数，省略时导入全部。分组单独还原，缺失父组的节点保留在根级。保留全局和组内两套排序、置顶权重、快捷文本、快捷键与时间。
- 每 500 条提交一次，损坏条目整条跳过并计数。目标写入失败时本批回滚。原路径、大小和修改时间相同的快照可向同一目录重试或扩大采样，已提交的源 ID 计入 `existing`。更换快照会开启独立的导入记录。
- 进度和完成行中的 `raw_bytes` 汇总本次新增条目的所有格式载荷。`unique_bytes` 是按 BLAKE3 去重后新增的原始字节，`stored_bytes` 是这些 Blob 的实际文件长度之和。三个节省率分别衡量去重、压缩和两者合计，均不含 SQLite 元数据和索引。
- 原始格式名和二进制字节全部保留。超过 64 KiB 的描述、备注或快捷文本另存原始字节，索引取前 2,000 个字符。导入日志不输出剪贴板正文。

## 存储边界

- `history.db` 存放明文元数据和 FTS5 索引。格式原始字节按 BLAKE3 去重，压缩到 `blobs/aa/bb/<hash>.zst`。4 MiB 以内的常见 24/32 位 DIB 还会尝试无损 WebP，只有文件缩小且还原结果逐字节相同时才采用 `.webp`。每个历史条目独立保存，多个条目可以引用同一文件。
- `stats` 中的字节数按唯一 Blob 汇总。`gc` 清理零引用记录和遗留的无主 Blob，输出删除的文件数。
- 实时捕获在进入普通历史前分流敏感文本。保险库使用独立的 `vault.db`，空闲到期、按 Ctrl+L、退出保险库视图或窗口失焦都会锁定。临时内容按捕获时间到期。已有普通历史和离线导入不会被自动移入保险库。

## 验证

使用 WSL2 的稳定 Rust 1.100.1+、MSVC 目标、cargo-xwin 和 LLVM 工具。项目为 MSVC 指定了 `llvm-rc-23`，在其他 LLVM 安装上可用环境变量 `RC_x86_64_pc_windows_msvc` 指定资源编译器。

本机 cargo-xwin 0.25.0 会在调用 Cargo 前选择 Wine。在 WSL2 Bash 中先导出和 `.cargo/config.toml` 同值的运行器，让测试通过 WSL Interop 直接运行 Windows 可执行文件。

```bash
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=/usr/bin/env
bash scripts/prepare-gpui-shaders.sh
cargo fmt --all -- --check
cargo test -p clip-core -p clip-store -p clip-migrate -p clip-cli
cargo xwin check --workspace --target x86_64-pc-windows-msvc
cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
cargo xwin test --workspace --target x86_64-pc-windows-msvc
cargo xwin build --release -p clip-app --target x86_64-pc-windows-msvc
cargo xwin build --release -p clip-cli --target x86_64-pc-windows-msvc
cp target/x86_64-pc-windows-msvc/release/{dittors-cli.exe,clip-cli.exe}
wslpath -w "$PWD"
```

## Windows 无头 CLI 实测

在 Windows PowerShell 中进入上一条命令打印的项目路径，打开两个终端。以下路径以 WSL 发行版 Ubuntu 为例。

```powershell
$root = '\\wsl.localhost\Ubuntu\home\maoxiao\WorkSpace\dittors'
$exe = Join-Path $root 'target\x86_64-pc-windows-msvc\release\clip-cli.exe'
& $exe doctor --hotkey Ctrl+Alt+F10
& $exe watch-stdout --hotkey Ctrl+Alt+F10 --on-hotkey paste
```

监听器只响应启动后的变更，不写历史库，输出只含元数据。默认 `inspect` 在热键时报告前台进程和锚点。
`--on-hotkey copy` 或 `paste` 会在内存中保留最后一条允许的捕获，分别执行仅写回或写回后发键。按 Ctrl+C 退出，或用 `--seconds 30` 限时观察。

在第二个终端运行下列可选脚本。**它会替换系统剪贴板**，请先保存当前内容。也可以手动在记事本、截图工具和资源管理器分别执行复制。

```powershell
$root = '\\wsl.localhost\Ubuntu\home\maoxiao\WorkSpace\dittors'
powershell.exe -NoProfile -STA -File (Join-Path $root 'scripts\Send-M3Samples.ps1')
```

预期依次看到 `kind=text`、`kind=image`、`kind=files`、三次 `ignored` 和最后一条 `kind=text`。
将焦点依次放到记事本、VS Code 和空白 pwsh 命令行，每次按 Ctrl+Alt+F10 并松开。检查每次只出现一次 `DittoRS paste check`，没有额外 capture。终端中用 Esc 清空输入，勿执行测试文本。
管理员窗口预期只写回并提示手动粘贴。锁屏解锁或唤醒后检查 `recovered`，再复制一条文本。

在第二个终端用监听器打印的进程 ID 测量空闲 CPU，测量期间不复制内容。

```powershell
$watch = Get-Process -Id (Read-Host 'watching pid')
$before = $watch.TotalProcessorTime
$clock = [Diagnostics.Stopwatch]::StartNew()
Start-Sleep -Seconds 10
$watch.Refresh()
$used = ($watch.TotalProcessorTime - $before).TotalMilliseconds
'CPU {0:N3} ms, single core {1:N4}%' -f $used, (100 * $used / $clock.ElapsedMilliseconds)
```

默认热键为 Ctrl 加反引号。可用 `--hotkey` 临时替换，或通过 `--config` 指定 [配置文件](docs/windows-config.example.toml)。未显式指定时读取数据目录中的 `config.toml`，缺失时使用默认值。修改后重启命令生效。详见 [Windows 约束与测试点](docs/WINDOWS_PITFALLS.md)。
