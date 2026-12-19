# DittoRS 完整架构与工程规范（Rust 1.100 + Edition 2024 + GPUI Kit 1.0 + WSL/xwin）

## 一、产品定位与功能全景

目标：构建一款 **Windows 11 原生、纯 Rust + GPUI、零 WebView2、完整覆盖 Ditto 核心生产力并实现代差升级** 的现代化剪贴板管理器，做到 **Ditto 老用户零痛无损迁入**、常驻内存压在 **15 MB 以内**、快捷键呼出渲染延迟 **< 30 ms**。

### 1. Ditto 核心能力 1:1 复刻（保留肌肉记忆）
* **全格式二进制保真**：不仅支持纯文本、RTF、HTML、位图（DIB/DIBV5/PNG）、文件列表（`CF_HDROP`），还支持通过配置策略保留 `RegisterClipboardFormat` 注册的任意第三方私有格式（如 Excel 公式块、Word 样式对象、设计软件图层）。
* **极速键盘流交互**：全局热键呼出 → 焦点直达搜索框 → 实时高亮过滤 → `↑/↓` 导航、`Enter` 原样粘贴、`Shift+Enter` 纯文本粘贴、`Ctrl+Enter` 仅写回剪贴板不粘贴、`Ctrl+1..9` / `Alt+1..9` 快捷上屏、`Esc` 瞬时隐藏并归还焦点。
* **多级嵌套分组与置顶（Sticky）**：支持无限层级分组树、面包屑与快捷键切组、分组内置顶（Sticky）权重排序、永不自动清理标记（`dont_auto_delete`）。
* **按目标进程定制粘贴协议**：支持按前景进程名（如 `WindowsTerminal.exe`、`mstsc.exe`、`mintty.exe`、`vmware.exe`）自定义粘贴按键组合（如自动发送 `Shift+Insert` 或 `Ctrl+Shift+V` 而非 `Ctrl+V`）及粘贴前延迟。
* **多选批量粘贴与特殊粘贴变换**：支持 `Ctrl`/`Shift` 多选条目按序或逆序合并粘贴（可配置分隔符）；内置变换管线（纯文本、去除首尾空白、合并换行、全大/小写、URL 编解码、JSON 格式化、Markdown 转纯文本）。
* **快捷文本触发与单条全局热键**：支持为高频条目绑定 `QuickPasteText` 别名或独立全局快捷键。
* **`Ditto.db` 只读无损导入器**：自动发现标准版 / 微软商店版 / 便携版 `Ditto.db`，完整迁移条目、多格式二进制载荷、嵌套分组树、置顶排序与备注。

### 2. 现代代差升级（超越原版 Ditto）
* **分离式高性能存储**：SQLite（WAL 模式）+ FTS5（`trigram` 中文子串毫秒检索）+ **BLAKE3 内容寻址 Blob 仓（CAS + Zstd 压缩）**，彻底解决 Ditto 单文件数据库膨胀与检索卡顿。
* **隐私与安全边界**：原生遵守 Windows 隐私剪贴板格式标记；支持来源进程黑名单；内置高危凭据规则引擎（私钥、JWT、AWS/OpenAI/GitHub Token 等），支持自动跳过落盘、内存短时暂存（TTL 自动擦除）或转入独立口令加密保险库（Argon2id + XChaCha20-Poly1305）。
* **现代原生 GPU 预览与贴图**：高分屏原生清晰渲染；悬停/侧栏实时预览大图（1:1 缩放）、代码语法高亮、色值色块（HEX/RGB/HSL）、HTML 清洗预览；支持一键将截图条目钉为置顶无边框桌面贴图。
* **顺序粘贴队列（Paste Queue / FIFO Stack）**：支持标记一组条目进入队列，后续每按一次指定热键自动依次粘贴下一条，填表/搬运数据极高效。
* **离线 WinRT OCR**：调用 Windows 原生 `Windows.Media.Ocr` 对图片条目离线提取文字并自动写入 FTS5 索引，实现“搜图里的字”。
* **多场景 Profile 与热重载 TOML 配置**：所有配置明文落盘在 `config.toml`，支持一键导入/导出与多套主题切换。

### 3. 明确的非目标（V1 不做，严禁 Codex 擅自扩展）
* 不兼容 Ditto 旧版局域网明文/老协议 Friends TCP 传输。
* 不兼容 Ditto 旧版 `.xml` 皮肤与 COM Add-in DLL 插件接口。
* 不内置重型富文本（RTF/HTML）所见即所得编辑器（仅支持纯文本快速编辑）。
* V1 运行目标聚焦 Windows 11 x64 极致体验，不为跨平台妥协任何 Win32 细节（但保持 `clip-core` / `clip-store` / `clip-migrate` / `clip-cli` 平台无关，以便在 WSL Linux 下原生高速测试）。

---

## 二、开发环境（方案 A：纯 WSL2 + `cargo-xwin`）与技术栈锁定

### 1. 开发与交叉编译约定
* **开发宿主机**：WSL2（Linux ext4，仓库位于 `~/WorkSpace/dittors`），Codex 在 WSL2 内运行。
* **分层编译策略**：
  * **平台无关 Crate**（`clip-core`、`clip-store`、`clip-migrate`、`clip-cli`）：日常开发与单元测试直接在 WSL2 运行原生 Linux `cargo test -p ...`，零交叉编译开销。
  * **Windows 专属 Crate 与全量工作区**（`clip-win32`、`clip-app` 及 `--workspace`）：统一使用 **`cargo-xwin`** 交叉编译至 `x86_64-pc-windows-msvc`，产物落在独立的 `target/x86_64-pc-windows-msvc/`，通过 WSL Interop 直接在 Windows 11 宿主机运行 `.exe`。
* **必须包含 `.cargo/config.toml`**（在 M0 创建）：
  ```toml
  [target.x86_64-pc-windows-msvc]
  # 通过 WSL Interop 直接将编出的 Windows .exe 交给宿主机原生运行
  runner = "/usr/bin/env"
  # GPUI 在 Windows 上需增大默认线程栈到 8MB，防止复杂视图栈溢出
  rustflags = ["-C", "link-arg=/STACK:8388608"]
  ```

### 2. 2026 年 12 月最新技术栈与依赖锁定
所有工具链与核心 Crate 均按 **2026 年 12 月最新稳定版** 锁定，并在根 `Cargo.toml` 中通过 `workspace.dependencies` 统一管理：

| 模块 | 选型与最新稳定基线（2026-12） | 关键工程约束 |
| :--- | :--- | :--- |
| **Rust 工具链** | `stable` **`1.100.1`**，`edition = "2024"`（`rust-version = "1.100"`） | 需安装 `x86_64-pc-windows-msvc` target 及 `cargo-xwin` + `clang`/`lld`/`llvm`/`cmake`/`ninja-build` |
| **UI 与组件栈** | `gpui-kit = "1.0"`（v1.0.0，2026-12-14 发布，锁定官方 `gpui = "=0.3.0"`） | 稳定 1.x 语义化 API，统一导出 `gpui`、`gpui-base` 与 `gpui-component`；严禁额外直接引入不兼容版本的 `gpui`；后续可通过 `features = ["gpui-fast"]` 无改代码切换引擎 |
| **Windows 原生 API** | `windows` **`0.100+`** 最新统一版本（M0 阶段锁定最新 `0.10x`） | `windows-rs` 已完成全家族版本号统一（告别旧版 `0.62`）；按需最小化开启 features，负责剪贴板监听、焦点/热键/托盘、UI Automation、SendInput、DPAPI 与 WinRT OCR |
| **本地数据库** | `rusqlite = { version = "0.44", features = ["bundled", "jiff", "functions", "limits"] }` | 2026-12 发布的最新稳定版，**严禁降级到 `< 0.41`**，彻底规避 SQLite WAL 内存泄露漏洞（RUSTSEC-2026-0459） |
| **时间库** | `jiff = "1.1"`（v1.1.1，2026-12 最新稳定版） | **严禁使用 `chrono`**（RUSTSEC-2026-0543）；若向 `gpui-kit` 日期组件传参遇到主版本差异，在 `clip-app` 边界层做显式转换 |
| **哈希与压缩** | `blake3` + `zstd` | 载荷内容寻址去重与透明高速压缩 |
| **图像与缩略图** | `image` + `webp` | 位图（DIB/DIBV5）解码、无损 WebP 归档与异步缩略图生成 |
| **加密保险库** | `chacha20poly1305` + `argon2` + `zeroize` | 敏感凭据加密存储与内存自动清零 |
| **配置与日志** | `serde` + `toml` + `tracing` + `tracing-subscriber` + `thiserror` | 结构化配置、滚动文件日志与强类型错误 |

### Workspace 目录蓝图

```text
dittors/
├── .cargo/
│   └── config.toml                 # x86_64-pc-windows-msvc runner 与 8MB 栈配置
├── AGENTS.md                       # Codex 执行守则
├── SPEC.md                         # 本架构规范
├── Cargo.toml                      # Cargo Workspace 配置（edition = "2024", rust-version = "1.100"）
├── docs/
│   └── gpui-kit-llms-full.txt      # 本地缓存的 GPUI Kit 1.0 官方 LLM 文档
├── crates/
│   ├── clip-core/                  # 纯领域模型、格式策略、隐私规则、变换管线、查询 AST（OS 无关）
│   ├── clip-store/                 # SQLite WAL + FTS5 + BLAKE3 CAS Blob + Vault 加密仓（OS 无关）
│   ├── clip-migrate/               # 只读 Ditto.db 探测与完整迁移引擎（OS 无关）
│   ├── clip-win32/                 # 剪贴板守护线程、焦点/Caret、SendInput、热键、托盘、WinRT OCR（Win64）
│   ├── clip-cli/                   # 无头 CLI（导入、搜索、诊断、压测，供自动化验证）
│   └── clip-app/                   # GPUI Kit 1.0 主程序（弹窗、虚拟列表、预览、贴图、设置，Win64）
└── tests/
    └── fixtures/                   # 合成测试用 Ditto.db、DIB/HTML/CF_HDROP 样本
```

---

## 三、六层 Crate 架构与模块职责

所有跨 Crate 依赖严格单向流动：`clip-app` / `clip-cli` → `clip-win32` / `clip-migrate` / `clip-store` → `clip-core`。严禁反向依赖或把 Win32 `unsafe` 泄漏进 UI 层。

1. **`clip-core`（零 OS 依赖，100% 单元测试覆盖）**
   * `model.rs`：`ClipItem`、`ClipFormat`、`FormatKind`（Text/Html/Rtf/Image/Files/Custom）、`GroupNode`、`PasteAction`、`PasteTransform`。
   * `policy.rs`：格式白名单/黑名单、体积上限策略、敏感文本正则与高熵 Token 识别（AWS Key、GitHub PAT、PEM 私钥、JWT、Bearer Token、连接串）。
   * `query.rs`：搜索词解析器，支持普通关键词 + 结构化修饰符（如 `type:img`、`app:code`、`group:sql`、`pin:true`、`ocr:报错`）。
   * `transform.rs`：纯函数特殊粘贴变换管线（可组合链式调用）。

2. **`clip-store`（持久化与检索引擎，零 OS 依赖）**
   * 独立数据库访问层（单写连接 + 读连接池或 `Arc<Mutex<Connection>>` 配合 WAL 并发），所有耗时 IO 绝不阻塞 UI 线程。
   * **BLAKE3 CAS Blob 存储**：目录分片 `blobs/<h0..2>/<h2..4>/<blake3_hex>.zst`，引用计数（`ref_count`）配合定期垃圾回收（GC），相同图片/富文本跨多次复制零重复落盘。
   * **FTS5 中文检索**：主索引采用 `tokenize='trigram'`，对 `preview_text`、`ocr_text`、`note`、`quick_paste_key`、`source_app` 建倒排索引；同步支持 `< 3` 个字符的短中文/短词回退 `LIKE` 精确匹配（解决 SQLite `trigram` 默认最小 3 字符的经典坑）。
   * **Vault 模块**：独立 `vault.db` 或加密表，主口令经 Argon2id 派生密钥，条目明文仅在解锁会话期内解密，超时自动 `zeroize` 清零并锁定。

3. **`clip-migrate`（`Ditto.db` 无损导入引擎，零 OS 依赖）**
   * 以 `SQLITE_OPEN_READ_ONLY` 只读打开 `Ditto.db`，绝不修改源文件（即使同目录存在 `-wal` 也先拷入临时目录或安全快照，确保绝对不损坏用户原库）。
   * 自动探测路径（Windows 目标）：
     1. `%APPDATA%\Ditto\Ditto.db`（标准安装版）
     2. `%LOCALAPPDATA%\Packages\*Ditto*\LocalCache\Local\Ditto_WindowsApp\Ditto.db`（微软商店版）
     3. CLI/GUI 手动指定便携版路径（WSL 下也可直接传 `./local-fixtures/Ditto_real_backup.db`）。
   * 动态检查 `PRAGMA table_info(Main)` 兼容新旧各版 Ditto 表结构差异，完整映射分组树、置顶顺序、快捷文本、时间戳与 `Data` 表多格式载荷。

4. **`clip-win32`（Windows 系统桥接层，仅 `cfg(windows)`）**
   * **独立消息泵线程**：创建不可见 `HWND_MESSAGE` 窗口，注册 `AddClipboardFormatListener`，仅响应 `WM_CLIPBOARDUPDATE`（空闲 0% CPU），通过 `crossbeam-channel` / `tokio::sync::mpsc` 向核心总线推送事件。
   * **焦点与光标追踪器**：在弹窗激活前快照 `GetForegroundWindow()`、`GetWindowThreadProcessId()`、进程可执行文件名，以及文本输入光标屏幕坐标（优先 UI Automation `TextPattern` / `GetCaretRect`，回退 `GetGUIThreadInfo`，再回退鼠标位置）。
   * **可靠粘贴执行器**：写入目标格式集合 → 更新自写回抑制标志 → 隐藏窗口 → `SetForegroundWindow` 还原焦点 → 等待呼出修饰键物理松开 → 查 `app_rules` 决定发送 `Ctrl+V` / `Shift+Insert` / `Ctrl+Shift+V`。
   * **全局热键 & 系统托盘**：支持主呼出热键、纯文本快速粘贴、顺序粘贴下一条、暂停/恢复监听、单条自定义热键；托盘右键提供快捷菜单与急救重置。
   * **离线 WinRT OCR Worker**：独立低优先级后台线程，调用 `Windows::Media::Ocr::OcrEngine`（优先跟随系统已安装中文/英文语言包），识别完成后异步回写 `ocr_text` 并更新 FTS5。

5. **`clip-cli`（无头工具与自动化验收入口）**
   * 子命令：`dittors-cli import-ditto <path>`、`search <query>`、`stats`、`gc`、`doctor`、`bench --count 10000`；其中 `watch-stdout` 仅在 `#[cfg(windows)]` 启用（通过 `cargo xwin run` 在宿主机运行）。
   * 允许 Codex 在不启动图形界面的情况下对 M1–M3 进行端到端集成测试与性能基准验证。

6. **`clip-app`（GPUI Kit 1.0 桌面前端，仅 `cfg(windows)`）**
   * 启动入口严格遵循 GPUI Kit 1.0 规范：注册 `gpui_kit::assets::Assets`，在应用启动回调第一时间调用 `gpui_kit::init(cx)`，所有窗口根视图包裹在 `Root` 中。
   * **主弹窗（QuickPasteWindow）**：无边框圆角悬浮窗 + Windows Mica/Acrylic 背景选项，支持 4 种弹出锚点（输入光标、鼠标位置、屏幕居中、上次位置）；使用 GPUI 虚拟化列表（`uniform_list`）保证 10 万条历史 120fps 顺滑滚动。
   * **右栏/悬浮预览**：实时展示图片缩略图/原图、代码高亮（`gpui-component` 支持 `tree-sitter` 特性）、HEX/RGB 色块、格式字节明细与来源应用徽章。
   * **桌面贴图窗口（PinOverlayWindow）**：独立 `AlwaysOnTop` 无边框 GPUI 窗口，支持滚轮缩放、拖拽移动、透明度和一键 OCR/复制/关闭。

---

## 四、核心数据模型与存储规范

### 1. SQLite 初始化 PRAGMA
每次打开主库 `history.db` 必须按顺序执行：
```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA temp_store = MEMORY;
PRAGMA busy_timeout = 5000;
PRAGMA cache_size = -16000; -- 16MB 页缓存
```

### 2. 主库表结构（DDL）

```sql
CREATE TABLE IF NOT EXISTS groups (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    parent_id       INTEGER NULL REFERENCES groups(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    sort_order      REAL NOT NULL DEFAULT 0,
    color           TEXT NULL,
    hotkey          TEXT NULL,
    created_at_ms   INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS blobs (
    hash            TEXT PRIMARY KEY,          -- BLAKE3 hex (64 chars)
    raw_size        INTEGER NOT NULL,
    stored_size     INTEGER NOT NULL,
    compression     TEXT NOT NULL DEFAULT 'zstd', -- 'none' | 'zstd' | 'webp'
    mime_hint       TEXT NULL,
    ref_count       INTEGER NOT NULL DEFAULT 0,
    created_at_ms   INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS clips (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id          INTEGER NULL REFERENCES groups(id) ON DELETE SET NULL,
    content_hash      TEXT NOT NULL,           -- 组合所有关键格式计算的 BLAKE3 去重键
    primary_kind      TEXT NOT NULL,           -- 'text'|'html'|'rtf'|'image'|'files'|'custom'
    preview_text      TEXT NOT NULL DEFAULT '',-- 截取前 2000 字符用于列表与检索
    ocr_text          TEXT NOT NULL DEFAULT '',-- WinRT OCR 异步回写文本
    note              TEXT NOT NULL DEFAULT '',
    quick_paste_key   TEXT NULL,               -- 兼容 Ditto QuickPasteText
    source_app        TEXT NULL,               -- 如 'Code.exe'
    source_title      TEXT NULL,
    image_width       INTEGER NULL,
    image_height      INTEGER NULL,
    thumbnail_hash    TEXT NULL REFERENCES blobs(hash),
    total_bytes       INTEGER NOT NULL DEFAULT 0,
    is_sticky         INTEGER NOT NULL DEFAULT 0,
    sticky_order      REAL NOT NULL DEFAULT 0,
    dont_auto_delete  INTEGER NOT NULL DEFAULT 0,
    custom_hotkey     TEXT NULL,
    paste_count       INTEGER NOT NULL DEFAULT 0,
    created_at_ms     INTEGER NOT NULL,
    last_used_at_ms   INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_clips_order
    ON clips(group_id, is_sticky DESC, sticky_order DESC, last_used_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_clips_hash ON clips(content_hash);
CREATE INDEX IF NOT EXISTS idx_clips_quick_key ON clips(quick_paste_key) WHERE quick_paste_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS clip_formats (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    clip_id         INTEGER NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
    format_name     TEXT NOT NULL,             -- 如 'CF_UNICODETEXT', 'HTML Format', 'CF_DIBV5'
    win_format_id   INTEGER NULL,              -- 标准剪贴板格式 ID（私有格式存 NULL，粘贴时动态注册）
    blob_hash       TEXT NOT NULL REFERENCES blobs(hash),
    raw_size        INTEGER NOT NULL,
    priority        INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_clip_formats_clip ON clip_formats(clip_id);

-- FTS5 中文友好的 trigram 全文索引（<3 字符短查询由 clip-store 自动切换 LIKE）
CREATE VIRTUAL TABLE IF NOT EXISTS clips_fts USING fts5(
    preview_text,
    ocr_text,
    note,
    quick_paste_key,
    source_app,
    content='clips',
    content_rowid='id',
    tokenize='trigram'
);

-- 触发器保持 clips 与 clips_fts 严格同步
CREATE TRIGGER IF NOT EXISTS clips_ai AFTER INSERT ON clips BEGIN
    INSERT INTO clips_fts(rowid, preview_text, ocr_text, note, quick_paste_key, source_app)
    VALUES (new.id, new.preview_text, new.ocr_text, new.note, new.quick_paste_key, new.source_app);
END;

CREATE TRIGGER IF NOT EXISTS clips_ad AFTER DELETE ON clips BEGIN
    INSERT INTO clips_fts(clips_fts, rowid, preview_text, ocr_text, note, quick_paste_key, source_app)
    VALUES ('delete', old.id, old.preview_text, old.ocr_text, old.note, old.quick_paste_key, old.source_app);
END;

CREATE TRIGGER IF NOT EXISTS clips_au AFTER UPDATE OF preview_text, ocr_text, note, quick_paste_key, source_app ON clips BEGIN
    INSERT INTO clips_fts(clips_fts, rowid, preview_text, ocr_text, note, quick_paste_key, source_app)
    VALUES ('delete', old.id, old.preview_text, old.ocr_text, old.note, old.quick_paste_key, old.source_app);
    INSERT INTO clips_fts(rowid, preview_text, ocr_text, note, quick_paste_key, source_app)
    VALUES (new.id, new.preview_text, new.ocr_text, new.note, new.quick_paste_key, new.source_app);
END;
```

### 3. `Ditto.db` 迁移映射规则
Ditto 数据库包含 `Main`（条目与分组元数据）和 `Data`（`lID, lParentID, strClipBoardFormat, ooData` 二进制格式表）。迁移器必须按两阶段事务导入：
1. **阶段一（分组树重建）**：扫描 `Main` 中标记为分组的行（`bIsGroup = 1`），按拓扑顺序写入 `groups` 表，保留 `old_lID -> new_group_id` 映射表，完整还原嵌套父子关系（`lParentID`）。
2. **阶段二（流式条目 + 载荷迁移）**：分页流式读取普通条目与关联的 `Data` 行，将每段 `ooData` 写入 BLAKE3 CAS Blob 并更新引用计数，映射文本摘要、置顶权重、不自动删除标记、快捷文本与时间戳（注意 Ditto 的 `lDate` 为 Unix 秒级时间戳，需转换为毫秒 `created_at_ms`）；对单条损坏载荷记录警告并跳过，绝不中断整库导入。

---

## 五、Windows 底层硬约束（8 条不可妥协的工程红线）

以下 8 条是决定剪贴板工具能否日用的核心生死线，Codex 在实现 `clip-win32` 时必须逐条落地并编写对应防御逻辑：

1. **`OpenClipboard` 独占锁退避重试**：每次打开剪贴板必须用 RAII Guard 封装 `OpenClipboard`/`CloseClipboard`；遇到失败按指数退避重试（共 10 次：`10, 15, 25, 40, 60, 80, 100, 120, 150, 200 ms`），严禁在 UI 线程调用。
2. **严格遵守 Windows 隐私格式标记**：读取前先枚举剪贴板格式，只要检测到 `ExcludeClipboardContentFromMonitorProcessing` 或 `CanIncludeInClipboardHistory`（值为 `0`）或 `Clipboard Viewer Ignore`，立即丢弃整次事件，绝不读取内容、绝不落盘。
3. **防御延迟渲染（Delayed Rendering）卡死**：严禁无条件拉取剪贴板上所有可用格式。必须先按配置执行格式白名单过滤，再对允许的格式按优先级读取；单个格式或单次捕获总字节超过阈值（默认 25 MB，可配置）时跳过超大私有格式，仅保留基础文本/图像表示。
4. **杜绝自写回死循环**：写回剪贴板准备粘贴时，必须在持有写锁期间记录写入后的 `GetClipboardSequenceNumber()` 并置位短期原子抑制标记；监听线程收到 `WM_CLIPBOARDUPDATE` 时比对序列号，若命中自身写回则仅更新 `last_used_at_ms` / `paste_count`，绝不重复新建条目。
5. **无瑕疵焦点归还与修饰键等待**：用户按下呼出热键后立刻快照前台窗口 `HWND`；确认粘贴时严格按顺序执行：`写入剪贴板 → 隐藏主弹窗 → 恢复原前台窗口 → 轮询 GetAsyncKeyState 等待 Ctrl/Alt/Shift/Win 全部松开（超时上限 400ms）→ 查表通过 SendInput 发送目标粘贴键`。
6. **按目标进程定制粘贴键**：内置默认规则表（`WindowsTerminal.exe`、`cmd.exe`、`powershell.exe`、`pwsh.exe`、`mintty.exe` 等可按配置切换 `Ctrl+Shift+V` / `Shift+Insert` / `Ctrl+V`），并在 `config.toml` 开放用户自定义规则。
7. **UIPI 提权隔离优雅降级**：在调用 `SendInput` 前检测目标前台进程完整性级别（或检测 `OpenProcess` 返回 `ERROR_ACCESS_DENIED`）。若自身为普通权限而目标窗口为管理员权限，仍正常写入剪贴板，并在右下角弹出轻提示“目标为管理员窗口，已写入剪贴板，请手动粘贴”，避免用户误以为软件失效。
8. **严禁底层键盘钩子乱劫持**：所有全局热键统一走标准 Win32 `RegisterHotKey`，**禁止随意安装全局 `WH_KEYBOARD_LL` 低级键盘钩子**，彻底杜绝干扰系统 `Win` 键、触控板三指手势或导致数字键串键的问题。

---

## 六、分阶段里程碑计划（Codex 执行路线）

每次只让 Codex 推进 **1 个里程碑**，跑通该阶段所有验收命令并提交干净 Commit 后再进入下一阶段。

| 阶段 | 核心交付物 | 必须通过的自动化验收标准（WSL2 + `cargo-xwin`） |
| :--- | :--- | :--- |
| **M0：工程脚手架与文档基线** | 初始化 Workspace（`edition = "2024"`, `rust-version = "1.100"`）、创建 `.cargo/config.toml`、锁定最新依赖、确认 `docs/gpui-kit-llms-full.txt` 存在、搭好 6 个 Crate 空壳 | `cargo xwin check --workspace --target x86_64-pc-windows-msvc` 与 Linux 原生 `cargo test -p clip-core -p clip-store -p clip-migrate -p clip-cli` 零错误零警告通过 |
| **M1：核心模型与高性能存储** | 完成 `clip-core`（模型、隐私规则、查询 AST、文本变换）与 `clip-store`（SQLite WAL + FTS5 + `<3` 字符短中文回退 + BLAKE3 CAS + GC） | `cargo test -p clip-core -p clip-store` 全绿；`cargo run --release -p clip-cli -- bench --count 10000` 单次检索耗时 `< 15 ms` |
| **M2：`Ditto.db` 只读无损迁移** | 完成 `clip-migrate` + `dittors-cli import-ditto`，含合成测试库单测与真实 `Ditto.db` 乾跑验证 | `cargo test -p clip-migrate` 全绿；对 `./local-fixtures/Ditto_real_backup.db` 执行导入后，原文件 SHA-256 未变、分组层级与置顶顺序完整保留、抽检中文与图片可还原 |
| **M3：Windows 无头守护与粘贴引擎** | 完成 `clip-win32` 全部 8 条红线（监听、退避重试、隐私标记、延迟渲染防御、防自循环、焦点/Caret、按进程 SendInput、UIPI 检测、标准 `RegisterHotKey`） | `cargo xwin run --target x86_64-pc-windows-msvc -p clip-cli -- watch-stdout` 在宿主机连续捕获文本/图片/文件且空闲 CPU 接近 0%；测试密码管理器隐私标记自动跳过；测试向 VS Code / `pwsh` / 记事本准确粘贴 |
| **M4：GPUI Kit 1.0 最小可用主程序** | 完成 `clip-app` 主悬浮弹窗（`gpui_kit::init` + `Root`）、虚拟化高密度列表、实时搜索、键盘全控（`Enter` / `Shift+Enter` / `Ctrl+1..9` / `Esc`）、系统托盘与全局热键呼出 | `cargo xwin run --target x86_64-pc-windows-msvc -p clip-app` 在宿主机拉起可日常替换 Ditto；呼出渲染延迟 `< 30 ms`；隐藏后空闲内存 `< 15 MB`；触控板三指手势与常规快捷键零干扰 |
| **M5：Ditto 重度生产力完整对齐** | 嵌套分组树与快捷键切组、置顶（Sticky）管理、多选批量粘贴、特殊粘贴变换菜单、`QuickPasteText` 触发、单条全局热键、完整私有格式回写、配置热重载 | 所有 Ditto 核心功能项逐条通过集成测试与手动验收清单 |
| **M6：现代代差功能集** | 侧栏/悬停富预览（1:1 大图/代码高亮/色值）、桌面贴图悬浮窗、WinRT 离线 OCR 后台索引、顺序粘贴队列 HUD、敏感内容拦截 + 加密 Vault | 截图复制 2 秒内可通过中文关键词搜出图中文字；私钥复制触发隐私策略；顺序队列连贴 5 条顺序零错乱 |
| **M7：打磨、打包与发布** | 暗/亮多套主题（贴合 Arke/Argus 风格）、一键导出/恢复备份包、便携单目录 `.zip` 与 MSI 安装包、GitHub Actions 自动构建 | `cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` 零警告；Release 构建体积与启动性能达标 |