# M6 · Windows 实测

## 隔离启动

在仓库根目录的 WSL2 Bash 中执行。若已有 DittoRS 实例，先从托盘退出，避免两个实例争用热键。要测试 OCR 延迟，同时构建 Windows CLI。

```bash
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=/usr/bin/env
cargo xwin build --release -p clip-app -p clip-cli --target x86_64-pc-windows-msvc
bin="$PWD/target/x86_64-pc-windows-msvc/release"
win_tmp="$(powershell.exe -NoProfile -Command '[IO.Path]::GetTempPath()' | tr -d '\r\n')"
export DITTORS_DATA_DIR="${win_tmp}DittoRS-M6-$(date +%s)"
export WSLENV="DITTORS_DATA_DIR${WSLENV:+:$WSLENV}"
printf '测试目录  %s\n发布目录  %s\n' "$DITTORS_DATA_DIR" "$(wslpath -w "$bin")"
"$bin/clip-app.exe" &
```

首次启动创建 `config.toml`、`history.db` 和 `blobs\`，窗口在后台预热。正常使用时不设 `DITTORS_DATA_DIR`，默认目录是 `%LOCALAPPDATA%\DittoRS`。从 WSL 传递这个变量时，示例已使用 Windows 路径。下文的测试会替换系统剪贴板，请只使用合成内容。

## 新增配置

配置写在 [config.toml](windows-config.example.toml) 顶层，放在任何 `[app_rules...]` 表之前。旧文件缺省的字段自动采用下表默认值。保存后自动重载，热键注册冲突保留原配置。

| 字段 | 默认值 | 行为 |
|---|---|---|
| `preview` | `false` | 右栏初始状态，F3 仅切换当前会话 |
| `ocr_enabled` | `true` | 新捕获图片自动识别，关闭后保留手动识别 |
| `queue_hotkey` | `"Ctrl+Shift+G"` | 全局逐条粘贴，不得与主热键或单条热键冲突 |
| `sensitive_policy` | `"skip"` | `skip` 跳过，`ephemeral` 内存暂存，`vault` 加密保存 |
| `ephemeral_ttl_secs` | `60` | 正整数，自捕获时计时，查看不会延期 |
| `vault_timeout_secs` | `300` | 正整数，保险库空闲重锁时间，后台捕获不会延期 |

## 快捷键与操作

| 位置 | 按键或手势 | 作用 |
|---|---|---|
| 主窗 | F3 | 展开或收起预览。单选时悬停约 160 ms 切换预览 |
| 图片 | Ctrl+0 / Ctrl+I | 在适应和 1:1 之间切换 / 钉到桌面 |
| 图片 | Ctrl+R / Ctrl+Shift+C | 重新 OCR / 复制 OCR，缺少缓存时先识别 |
| 贴图 | 左键拖动 / 滚轮 / Ctrl+滚轮 | 移动 / 缩放 / 调透明度 |
| 贴图 | 右键或 Ctrl+C / O 或 Ctrl+Shift+C | 复制原始格式 / 复制 OCR 文字 |
| 贴图 | Esc 或双击 | 关闭当前贴图并释放其纹理。使用键盘前先点击贴图 |
| 主窗 | Ctrl+Q / Ctrl+Shift+Q | 选中条目按顺序入队 / 查看队列 |
| 队列面板 | ↑ ↓ / Ctrl+↑ ↓ / Delete / Esc | 选择 / 调序 / 清空 / 返回 |
| 全局 | Ctrl+Shift+G | 粘贴队首，HUD 显示本轮已完成数和总数 |
| 主窗 | Ctrl+Shift+L | 打开保险库和内存临时条目 |
| 保险库 | 输入主口令后 Enter / ↑ ↓ / Enter | 首次创建或解锁 / 选择 / 显示或收起单条明文 |
| 保险库 | Ctrl+Enter / Ctrl+L / Esc | 仅复制 / 立即锁定 / 锁定并返回 |

## 验收步骤

1. **富预览**。分别复制 `#16a34a`、`rgb(20, 40, 200)`、`hsl(200, 70%, 50%)`、`{"n":1,"中文":true}` 和多行代码。按 Ctrl 加反引号打开主窗，按 F3。用方向键或鼠标切换，检查色块、格式化 JSON、完整文本、来源、时间及各格式的原始和存储字节。支持 Rust、SQL、JSON、Python 和 JavaScript 语法高亮。超过 1 MiB 的文本跳过语法分析，仍能滚动查看。HTML 提取可见文本，不运行脚本。
2. **图片与独立窗口**。用 Win+Shift+S 截取一张大图。核对分辨率、缩略图与 1:1 滚动，按 Ctrl+I 后隐藏主窗。在不同 DPI 的显示器间拖动贴图，检查置顶、缩放和透明度。在画图中粘贴右键复制的原图，在记事本中粘贴 O 键复制的文字。分别用 Esc 和双击关闭两扇贴图。重复开关，确认任务管理器中的专用 GPU 内存没有持续累积。
3. **拖放**。把一行纯文本拖到记事本或把文件条目拖到资源管理器。拖入时可临时设 `hide_on_blur = false`，从资源管理器将两个文件拖入列表，检索 `file:文件名`。仅保存 Unicode 路径和 `CF_HDROP`，不会读取、复制文件内容。测试完恢复失焦隐藏。
4. **离线 OCR**。在装有中文 OCR 包的机器上，截取包含独特大字“海棠书签”的窗口。普通搜索 `海棠书签`、`ocr:海棠书签` 和 `ocr:海棠` 应命中同一图片。关闭自动识别后再截新词，选择新图按 Ctrl+R 验证手动补录。缺少可用语言包时查看数据目录的 `ocr.log`，应用仍可复制原图。日志只记录时间和错误。
5. **队列**。复制五段互异文本，按 Ctrl 点选出 `C → A → E → B → D`，按 Ctrl+Q。打开队列调序再复原，Esc 返回并隐藏主窗。将光标放到记事本，逐次按全局热键，预期输出 `CAEBD`，HUD 依次为 `1/5` 到 `5/5` 且焦点不变。再按一次应显示空队列。用 Shift 连选重试，验证 Delete 清空。自动粘贴被拒绝时队首保留，若已手动粘贴请留意避免重复。队列只留在本次进程中。
6. **敏感策略**。使用测试串 `-----BEGIN PRIVATE KEY----- M6-DEMO`，切换策略后每次改一下末尾数字再复制。`skip` 下普通搜索和保险库均无新增。`ephemeral` 下将 TTL 设为 5 秒，在保险库中查看临时条目，保持窗口打开，确认到期自动消失且重启后没有恢复。
7. **保险库**。按 Ctrl+Shift+L 输入独立测试口令并按 Enter 创建，设 `sensitive_policy = "vault"` 和 `vault_timeout_secs = 10`。锁定后复制测试串，列表应仅显示编号和掩码。用错口令应无法查看，用正确口令解锁后选择一条，分别测试显示和复制。静置十秒、按 Ctrl+L、关闭面板或失焦都应清除明文并要求重新解锁。重启后确认仍默认锁定，普通搜索 `M6-DEMO` 没有命中。最后用托盘退出测试实例。

### 量化 OCR 耗时

在 Windows PowerShell 中把下列两个路径替换为隔离启动命令打印的路径。确保自动识别开启，测试目录未出现过该短语。脚本只把本地合成图片放入剪贴板，再轮询已编译的 CLI。目标是两秒内出现检索结果，计时包含剪贴板、捕获防抖、压缩、OCR、索引、查询及进程启动开销。请在支持 STA 的 Windows PowerShell 中运行。

```powershell
$dir = 'C:\实际测试目录'
$cli = '\\wsl.localhost\发行版\实际发布目录\dittors-cli.exe'
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
$phrase = '梧桐庭院'
$bitmap = [Drawing.Bitmap]::new(760, 150)
$canvas = [Drawing.Graphics]::FromImage($bitmap)
$font = [Drawing.Font]::new('Microsoft YaHei UI', 52)
try {
    $canvas.Clear([Drawing.Color]::White)
    $canvas.DrawString($phrase, $font, [Drawing.Brushes]::Black, 25, 15)
    $canvas.Flush()
    $timer = [Diagnostics.Stopwatch]::StartNew()
    [Windows.Forms.Clipboard]::SetImage($bitmap)
    do {
        $result = & $cli --data-dir $dir search "type:img ocr:$phrase" --limit 1 --count-only
        if ($LASTEXITCODE -ne 0) { throw '查询失败' }
        if ($result -match 'returned=1\b') { break }
        Start-Sleep -Milliseconds 50
    } while ($timer.ElapsedMilliseconds -lt 10000)
    $timer.Stop()
    "elapsed_ms=$($timer.ElapsedMilliseconds) $result"
} finally {
    $font.Dispose()
    $canvas.Dispose()
    $bitmap.Dispose()
}
```

### 隐私边界

- 检测覆盖实时捕获中的 Unicode、ANSI、HTML、RTF 等文本表示。命中时不将其他格式副本存入普通历史。规则可能漏检或误判。截图在后台 OCR 前已经保存为普通图片，OCR 命中的敏感文字不写入 FTS。处理敏感屏幕时请暂停监听。
- 保险库使用独立的 `vault.db`，口令经 Argon2id 派生密钥，XChaCha20-Poly1305 保护密文。为支持锁定时写入，捕获方以临时 X25519 密钥和保险库公钥为每条记录派生独立密钥。解密所需私钥由主口令派生的密钥加密。首次创建前或旧库首次升级解锁前，敏感捕获会被跳过并提示。主口令丢失无法恢复。
- 复制敏感内容时附带 Windows 隐私标记。锁定和到期会清除应用管理的密钥或临时明文，不会清空已经交给 Windows 或其他应用的副本。导入旧库、已有历史和手工保存的文件仍遵循原来的存储方式。
