# DittoRs 工程审计 · 2026-12-23

基线 `9ddd8fd`。检查了 `crates/` 和 `scripts/` 的 86 个跟踪文件，覆盖六个 crate 的清单、实现、SQL、构建脚本、示例和测试。另核对了根清单、锁文件、工具链、CI 与发布检查的依赖关系。所有数据库和剪贴板样本均为合成数据。未更改界面布局、存储格式、Vault 算法或产品版本。

本轮未确认 P0。修复 14 项 P1 和 10 项 P2。Linux 四包测试 115 项，Windows 工作区测试 205 项，均为零失败、零忽略。两套测试有重叠。风险等级按故障后果划分，未据此推断实际用户发生过数据泄漏。

## 依赖与工具链

[官方稳定通道](https://static.rust-lang.org/dist/channel-rust-stable.toml)与 `rustup check` 均为 1.100.1，继续使用 `stable`、Rust 2024 和 `rust-version = "1.100"`。实际 `rustc` 为 1.100.1。主机默认 Cargo 为 huacnlee 1.102.0，另用 rustup 官方 Cargo 1.100.1 检查锁定元数据和离线门禁，两套工具解析出的 875 个包名及版本完全相同。

以下为各工作区成员**实际引用**的版本。先运行 `cargo upgrade --dry-run --incompatible allow --pinned allow` 和 `cargo update --dry-run`，逐项核对注册表索引的稳定非撤回版本，修改约束后执行 `cargo update`。复查结果为 `latest: 32 packages`、`local: 4 packages`、`Locking 0 packages`。4 个本地路径依赖为 `clip-core`、`clip-store`、`clip-migrate`、`clip-win32`，均保留 0.4.0。

| 外部直接依赖 | 原锁定版 | 新锁定版 | API 与约束 |
| --- | --- | --- | --- |
| `gpui-kit` | 1.0.0 | 1.1.0 | 精确锁定 1.1.0，GPUI 及组件调用不变 |
| `tree-sitter-python` | 0.25.0 | 0.25.0 | 保留 Python 语法注册 |
| `tree-sitter-javascript` | 0.25.0 | 0.25.0 | 保留 JavaScript 语法注册 |
| `async-channel` | 2.5.0 | 2.5.0 | 后台消息 API 不变 |
| `notify` | 9.0.1 | 9.0.1 | 目录监听 API 不变 |
| `raw-window-handle` | 0.6.2 | 0.6.2 | 窗口句柄接口不变 |
| `windows` | 0.101.0 | 0.101.0 | 保留统一的 Win32 与 WinRT 接口 |
| `winresource` | 0.1.34 | 0.1.34 | 保留图标与 PE 版本资源编译 |
| `rusqlite` | 0.44.0 | 0.44.0 | 保留 bundled、jiff、functions、limits、blob、backup |
| `jiff` | 1.1.1 | 1.1.1 | 时间戳接口不变 |
| `blake3` | 1.8.9 | 1.8.9 | 内容寻址及备份摘要不变 |
| `image` | 0.25.10 | 0.25.10 | 解码器和格式特性不变 |
| `html5ever` | 0.27.0 | 0.40.1 | 调整 TokenSink、Tokenizer 与 BufferQueue，详见下文 |
| `curve25519-dalek` | 5.1.0 | 5.1.0 | Vault 接收方密钥接口不变 |
| `same-file` | 1.0.6 | 1.0.6 | 只读迁移的同文件检查不变 |
| `url` | 2.5.9 | 2.5.9 | 迁移 URI 处理不变 |
| `zstd` | 0.14.5 | 0.14.6 | 提高最低补丁版本，流式与批量压缩 API 不变 |
| `argon2` | 0.6.0 | 0.6.0 | 保留 zeroize 特性 |
| `chacha20poly1305` | 0.11.0 | 0.11.0 | 保留 zeroize 特性 |
| `zeroize` | 1.9.2 | 1.9.2 | 敏感缓冲清零 API 不变 |
| `getrandom` | 0.4.4 | 0.4.4 | 随机数接口不变 |
| `thiserror` | 2.0.21 | 2.0.21 | 类型化错误派生不变 |
| `regex` | 1.13.2 | 1.13.2 | RegexSet 接口不变 |
| `percent-encoding` | 2.3.2 | 2.3.2 | URL 变换接口不变 |
| `pulldown-cmark` | 0.13.6 | 0.13.6 | 事件与标签 API 不变 |
| `serde` | 1.0.230 | 1.0.230 | 保留 derive |
| `toml` | 1.2.3+spec-1.1.0 | 1.2.3+spec-1.1.0 | 配置解析接口不变 |
| `toml_edit` | 0.25.22+spec-1.1.0 | 0.25.22+spec-1.1.0 | 保留原注释和格式的编辑接口 |
| `serde_json` | 1.0.157 | 1.0.157 | 保留任意精度和键顺序 |
| `tempfile` | 3.27.0 | 3.27.0 | 临时文件和无覆盖发布接口不变 |
| `tar` | 0.4.47 | 0.4.47 | 清单最低版本从 0.4.46 提至 0.4.47，锁定版不变 |
| `clap` | 4.6.10 | 4.6.10 | 参数派生接口不变 |

### 迁移点与传递依赖

- `gpui-kit` 从 `=1.0.0` 调整到 `=1.1.0`。`gpui-base`、`gpui-component`、`gpui-kit-assets` 原锁文件已是 1.1.0。仅有一份 `gpui 0.3.0`，应用继续使用 Kit 的重导出、资源、`init`、`Root` 和虚拟列表。隐藏窗口测试验证过初始化、选择和键盘动作。
- [HTML 预览](../crates/clip-store/src/media.rs)是唯一需要改写调用的跨兼容版本升级。`TokenSink::process_token` 的接收者由 `&mut self` 改为 `&self`，用 `RefCell<String>` 和 `Cell<bool>` 管理可见文本和隐藏状态。输入队列和分词器使用共享借用，`feed(&input)` 后调用 `end()` 并取出文本。`html_is_inert_and_keeps_visible_lines_and_decoded_entities` 覆盖实体、换行和脚本隔离。GPUI 依赖链仍要求 `html5ever 0.27.0`，保留两条兼容线会增加编译工作。
- `tree-sitter` 0.27.2 → 0.27.3，`uuid` 1.29.3 → 1.30.0，`zstd-safe` 8.4.0 → 8.5.0，`zstd-sys` 2.2.0+zstd.1.6.0 → 2.2.1+zstd.1.6.0。锁文件由 867 项变为 875 项，新解析出 `html5ever 0.40.1`、`markup5ever 0.40.0`、`phf_codegen 0.14.0`、`string_cache 0.11.0`、`string_cache_codegen 0.11.2`、`tendril 0.5.1`、`uuid-rng-internal 1.30.0`、`web_atoms 0.3.0`。
- `cargo update --dry-run --verbose` 唯一提示为 `unicode-properties 0.1.3` 可用 0.1.5。`gpui_platform_web 0.3.0` 精确要求 `=0.1.3`。没有覆盖上游约束。锁中没有 `chrono`，`rusqlite` 维持 0.44.0，旧版 `windows` 仅由上游间接引入。
- 未删除依赖。`cargo machete crates` 无命中。`--with-metadata` 报告的 `winresource` 在 [build.rs](../crates/clip-app/build.rs) 调用 `WindowsResource::new()`，是实际构建依赖。`curve25519-dalek` 在 [vault.rs](../crates/clip-store/src/vault.rs) 使用 `MontgomeryPoint`。已人工复查六份成员清单，没有添加忽略名单。

## 分级修复与回归

P0 用于已证实的不可恢复数据损坏或无授权明文披露，本轮未确认。P1 覆盖私密内容处理、错误上屏、输入状态和核心数据可读性。P2 覆盖可恢复的错误、配置歧义和诊断可靠性。下文路径以 `crates/<crate>/src/` 为起点。表内“窗口回归”均指 [hidden_popup_dispatches_group_selection_forms_and_special_paste](../crates/clip-app/src/quick_paste/window_test.rs)。

### P1 · 已修复

| 文件 | 触发条件与修复 | 回归测试 |
| --- | --- | --- |
| clip-core `policy.rs` | PGP 私钥块、环境变量密码和 JSON 中的密码字段漏检。增加有边界的匹配，保留普通文本反例 | `detects_private_key_blocks_and_password_assignments_in_configuration` |
| clip-core `privacy.rs` | Unicode 主格式无敏感内容时，UTF-16 MIME 副本仍可能含口令。识别 BOM、明确端序及无 BOM 的通用 UTF-16，保留原字节检测。只把命中的 NUL 分段交给私密策略 | `utf16_mime_payloads_cannot_bypass_capture_policy` |
| clip-store `vault/worker.rs` | 会话内重新认证失败后，先前排队的复制仍可通过。重新认证前撤销旧许可并锁定 | `failed_reauthentication_revokes_pending_copies` |
| clip-store `vault/worker.rs` | 后台退出后复制许可可存活到超时。释放 worker 时同步撤销 | `worker_shutdown_revokes_outstanding_copy_permits` |
| clip-store `blob.rs`、`backup.rs` | 已有 CAS 载荷的尺寸字段损坏，重复捕获仍复用坏元数据。共用文件类型、长度、解码和摘要校验，在原事务修正记录并保留引用 | `recapture_repairs_blob_size_metadata_for_every_reference` |
| clip-win32 `worker.rs`、`clipboard.rs` | 私密文本先于隐私标记写回，后续失败可能留下无标记内容。先写三项标记，任一失败都不会提交文本 | `private_copy_publishes_all_exclusions_before_any_text`，验证顺序，未向系统注入写失败 |
| clip-win32 `target.rs` | `SendInput` 部分成功后，补发松键也可能只完成一部分。仅继续释放剩余按键，零进展即停止并降级 | `partial_key_releases_continue_until_done_or_blocked` |
| clip-win32 `config.rs`、`i18n.rs` | 无效热键配置可能把误粘内容带入提示。诊断仅给合法示例 | `invalid_shortcuts_do_not_echo_private_input` |
| clip-app `history.rs`、`i18n.rs` | 恢复历史热键时二次拼接不可信原值。仅保留条目 ID 与脱敏错误 | `restoring_invalid_shortcuts_does_not_echo_the_stored_value` |
| clip-app `media.rs` | 复制已有 OCR 文本绕过现行策略。缓存与新识别结果共用检测，敏感结果走私密通道 | `cached_ocr_copy_obeys_the_current_privacy_policy` |
| clip-app `config.rs`、`main.rs` | 首次加载与监听注册之间的编辑可能丢失。注册后串行复读并与已生效原文比较 | `watcher_reconciles_changes_between_startup_and_registration` |
| clip-app `quick_paste.rs` | 分页出错后 Enter 仍能粘贴已不可见条目。统一递增代次并清空页、选区、预览请求和待执行动作 | 窗口回归注入 `InvalidBlob` 后尝试粘贴 |
| clip-app `quick_paste.rs` | 旧点击或拖拽在列表重查后可能命中新条目。点击与按下时复核行号和 ID，新按压、失焦和非拖拽移动清除拖拽状态 | 窗口回归检查失效点击、拖拽重置与滚动 |
| clip-cli `main.rs` | 预览中的控制字符会执行终端控制序列或伪造输出行。显示时将控制字符替换为空格，存储原文不变 | `search_previews_cannot_inject_terminal_commands_or_extra_rows` |

### P2 · 已修复

| 文件 | 触发条件与修复 | 回归测试 |
| --- | --- | --- |
| clip-core `color.rs` | 重复角度单位、错误斜线位置和缺失透明度被当作合法色值。分开解析逗号与空格形式 | `rejects_misplaced_alpha_separators_and_repeated_units` |
| clip-store `vault.rs` | 初始化中断会留下空库。使用同目录临时库，提交并关闭后无覆盖发布 | `invalid_timeout_does_not_leave_an_uninitialized_vault` |
| clip-migrate `lib.rs` | 含 NUL 或超过 255 个 UTF-16 单元的格式名无法注册。仅跳过损坏条目并继续导入 | `invalid_registered_format_names_skip_only_the_affected_clip` |
| clip-win32 `pump.rs` | 托盘截断可能拆开 UTF-16 代理对。按完整字符写入并补 NUL | `tray_messages_end_on_complete_utf16_characters` |
| clip-win32 `config.rs`、`i18n.rs` | 同一进程仅 ASCII 大小写不同的两组规则会互相覆盖。解析时拒绝重复项，单条规则仍可覆盖内置值。旧文件若有重复项需先合并 | `conflicting_process_names_are_rejected_before_a_rule_can_be_shadowed` |
| clip-app `quick_paste/extras.rs` | 一帧内选择变化而旧预览先返回。回写时复核选中 ID、缩放与可见性，过期结果不占下一次重试 | 窗口回归模拟切走、旧错误返回、切回重试 |
| clip-app `quick_paste/private.rs` | 关闭后收到旧状态可能恢复解锁标记。关闭时拒绝恢复解锁与明文 | `stale_reveal_cannot_restore_plaintext_after_lock_or_close` |
| clip-app `preview.rs` | 损坏库中多项字节数相加可溢出。改用 `u128` 汇总 | `preview_totals_do_not_overflow_on_damaged_blob_metadata` |
| clip-cli `main.rs`、`host.rs` | 下游关闭管道时标准输出曾 panic。使用可失败写入，断管正常退出，诊断写失败不触发二次崩溃 | `closed_output_pipe_does_not_panic` |
| `scripts/update_scoop.py`、`scripts/test_package.py` | Windows 大小写、路径别名和重复文件可绕过 ZIP 结构检查。拒绝数据目录变体、越界路径、数据流和重名项，检查校验输出包含正确的 ZIP 名 | `test_scoop_update_verifies_zip_and_checksums_before_writing` |

## 逐文件审查索引

每个 crate 均核对 `Cargo.toml`。除另注外，文件相对于各自的 `src/`。同一行归并共享一条调用链的文件。下列观察说明检查范围，不能证明所有运行时交错均已覆盖。

| 区域 | 文件 | 核查内容 |
| --- | --- | --- |
| clip-core · 11 | `lib.rs`、`model.rs`、`formats.rs`、`color.rs` | 禁止 unsafe，原始格式优先级、预览上限、DROPFILES、图像头长度、颜色边界 |
| | `i18n.rs`、`query.rs`、`queue.rs`、`transform.rs` | 双语参数、UTF-8 词元跨度、重复筛选器、多选顺序、FIFO 预留和失败重试。合并粘贴读取完整载荷 |
| | `policy.rs`、`privacy.rs` | 隐私标记先于正文、格式与总量预算、不同文本副本、分段检测、敏感内容清零 |
| clip-store · 18 | `lib.rs`、`pragmas.sql`、`schema.sql`、`tests.rs` | WAL、独立 Reader、写事务、外键、5 秒 busy_timeout、FTS 触发器和引用计数 |
| | `blob.rs`、`dib.rs`、`media.rs` | 分片路径、短读、损坏修复、GC 写锁、DIB 无损回读、128 MiB 载荷与解码限制、最大边长 16,384、OCR 索引 |
| | `search.rs`、`organize.rs`、`import.rs` | 分页快照、版本检查、中断读、FTS5 与短词 LIKE、成环检查、批操作回滚、导入映射与历史字段 |
| | `backup.rs`、`backup/tests.rs`、`profile.rs` | WAL 快照、CAS 清单、归档路径和完整性、恢复目录标记。校验和不能证明备份来源可信 |
| | `vault.rs`、`vault/worker.rs`、`i18n.rs`、`examples/screenshot.rs` | 会话密钥释放、临时项时效、许可撤销、错误脱敏、截图样本隔离 |
| clip-migrate · 5 | `lib.rs`、`source.rs`、`i18n.rs`、`tests/import.rs` | 只读离线源、待写 WAL 拒绝、增量 Blob、历史字段、500 行分页、坏行与目标错误分流、进度与断点重入 |
| clip-win32 · 14 | `lib.rs`、`clipboard.rs`、`worker.rs`、`config.rs`、`i18n.rs` | 关闭顺序、RAII 开关与指数退避、隐私标记、HGLOBAL 移交、序列号与持有者复核、连续更新防抖和暂停代次 |
| | `target.rs`、`popup.rs`、`hotkeys.rs`、`pump.rs` | 前景和进程身份、修饰键、UIPI、物理像素与逻辑尺寸、工作区钳位、标准热键冲突回滚、Explorer 与会话恢复、共享图标和菜单所有权 |
| | `drag.rs`、`drop_files.rs`、`ocr.rs`、`startup.rs` | OLE 同线程释放、路径和字节预算、WinRT 初始化和语言降级、GDI 生命周期、HKCU 启动项和等待句柄 |
| clip-cli · 4 | `main.rs`、`host.rs`、`tests/cli.rs` | 配置目录、导入统计、搜索分页、断管与控制字符、只输出元数据的监听、doctor、恢复拒绝覆盖 |
| clip-app · 25 | `build.rs`、`main.rs`、`history.rs`、`onboarding.rs` | Windows 资源、事件路由、隐藏预热、单写线程、导入批间服务、SQLite interrupt 和旧请求过滤 |
| | `config.rs`、`preferences.rs`、`settings.rs`、`quick_paste/settings.rs` | 文件监听、草稿与实际值、原子替换、外部编辑冲突和热键注册回滚 |
| | `design.rs`、`i18n.rs`、`i18n/popup.rs`、`i18n/private.rs`、`i18n/settings.rs` | 字体、主题、状态文本、动态参数、敏感诊断 |
| | `media.rs`、`preview.rs`、`overlay.rs` | 后台解码、OCR 日志、过期请求、贴图缩放。正常关闭及系统关闭均检查 `drop_image` 路径 |
| | `quick_paste.rs`、`quick_paste/actions.rs`、`quick_paste/panel.rs`、`quick_paste/chrome.rs`、`quick_paste/wheel.rs` | 焦点、选择、键盘、菜单、可见行、页脚测量、滚动动画及失焦中止 |
| | `quick_paste/extras.rs`、`quick_paste/private.rs`、`quick_paste/window_test.rs` | 预览回写、队列、锁定、过期消息和隐藏窗口事件验证 |
| scripts · 9 | `package.py`、`test_package.py`、`update_scoop.py`、`dittors.wxs` | 包内容白名单、版本及 SHA-256、MSI UpgradeCode、持久化布局、重复路径与拒绝写回 |
| | `New-WinGetManifest.ps1`、`Test-MsiUpgrade.ps1` | MSI 属性与校验、临时文件释放、限制安装测试在隔离运行器 |
| | `Send-ClipboardSamples.ps1`、`Test-QuickPaste.ps1`、`compare-search.py` | 桌面测试覆盖剪贴板的前置说明、窗口归属和焦点、测试资源清理、独立样本与等价结果校验 |

## 未实施的后续工作

### 阶段 2 · 配置与后台

- **P1 待决策**。剪贴板持有进程无法识别时，进程黑名单无法匹配。现有无来源捕获语义保持不变，其他隐私标记仍优先。明确未知来源的默认行为及兼容策略后再改变采集范围。规则检测仍可能漏掉混淆、富文本编码或图片中的凭据。历史导入和既有 OCR 数据不会被本次修复自动擦除。
- **P2 配置边界**。`clip-win32/config.rs` 定义 `Config`、反序列化、默认值和按进程规则。`clip-app/config.rs` 创建文件、监听与串行应用，`preferences.rs` 编辑 TOML、保留注释并回滚失败的热键变更，`settings.rs` 管理配置目录、自启与归档，`quick_paste/settings.rs` 保存表单草稿并重复部分字段名和校验。抽出共用字段定义、默认值和进程校验，将磁盘版本、生效版本、UI 草稿分开。增加默认文件一致性与跨进程编辑测试，复读至原子替换间仍有时间窗口。
- **P2 并发与 I/O**。记录 WAL 写锁等待和持有时间、首次为无索引源建立临时索引的成本、导入批间捕获延迟、第三方延迟渲染阻塞时间。并发导出与跨进程删除及 GC 若撞在同一 CAS 文件上，导出可能安全失败。用并发压测决定是否需要保护快照引用。保留串行剪贴板写入和现有损坏检测。

### 阶段 3 · 渲染与资源

后续验证见[快速粘贴性能记录](PERFORMANCE.md#quick-paste-interaction-costs)。已拆分六个渲染区域，补齐输入防抖、多选索引和缩略图预算，修复快滚时动画积压。以下保留审计当时的发现。五次贴图开关只覆盖短期资源回收，长期曲线和物理异构多屏仍需单独验证。

- **P2 输入与滚动**。`quick_paste.rs` 约 50 KB。输入变更会重置查询、取消旧任务，没有独立搜索防抖。`render` 在同一实体中组合搜索、筛选、面包屑、列表、预览和页脚。`uniform_list` 虚拟化可见行，历史按每页 96 条、最多 5 页缓存。没有证据表明每次输入会遍历完整历史。测量每次输入触发的查询数、旧请求丢弃数、110 ms 滚动动画期间的 P95 帧时间和页脚测量次数，再评估拆分实体、合并查询、复用文字测量和多选位置反查索引。
- **P2 图像**。当前保留活动预览，没有跨请求的有界缩略图 LRU。切换选区、主题、OCR 更新和贴图可能重复解码。分别记录 720 像素缩略图、原图和贴图的解码次数、排队深度、关闭后驻留内存和纹理占用。根据结果决定是否在活动窗口按字节预算缓存缩略图。避免缓存敏感数据或原图，关闭时清空。OCR 与贴图工作队列的峰值仍需测量。
- **P2 宿主验证**。已跑隐藏窗口与 Win32 回归。物理异构多屏、真实提权目标、手动重启 Explorer、睡眠恢复、长时间 USER/GDI 句柄和 GPU 显存曲线仍需独立测量。业务层 `Zeroizing` 和复制许可撤销不保证框架内部文本、外部程序或系统剪贴板副本被同步擦除。

## 门禁与验收

- [格式规则](../rustfmt.toml)使用 2024 样式与 LF。[Git 属性](../.gitattributes)对 PowerShell 和 WiX 指定 CRLF 签出，Rust 保留 LF，PNG 和 ICO 按二进制处理。删除已有实际图片的 `assets/screenshots/.gitkeep`。
- [CI](../.github/workflows/ci.yml) 在独立 Ubuntu 作业通过固定提交的 [install-action](https://github.com/taiki-e/install-action/tree/4fead11d320dd82fe0017341561c0da863a5896b) 安装 `cargo-deny 0.22.3`，执行 `cargo deny --locked check`。本地验证了命令、作业配置和工具清单，没有推送触发远程工作流。
- [deny.toml](../deny.toml) 全图检查 RustSec、撤回版本、未知来源、许可证及工作区重复或闲置声明。禁止 `chrono`、低于 0.44 的 `rusqlite`、多版本 `gpui` 和外部通配依赖。[许可证策略](https://embarkstudios.github.io/cargo-deny/checks/licenses/cfg.html)包含开发依赖。MPL-2.0 仅限 cbindgen、dwrote、option-ext，新增依赖单独审阅[二次许可条件](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)。自动化检查无法替代发行时的许可义务核对。
- 初次开启 [全图公告审计](https://embarkstudios.github.io/cargo-deny/checks/advisories/cfg.html) 命中下列 5 项**停止维护**公告。没有忽略漏洞或不健全性公告。例外仅针对列出的公告及当前直接引用者，到 **2027-06-30** 失效。引入新的引用者、上游替换后例外闲置，或到期均需复查。用临时策略禁用在用的 jiff 并移除 ISC 许可，反向测试返回 `bans FAILED, licenses FAILED`。

| 上游路径 | 停止维护公告 | 处理 |
| --- | --- | --- |
| Windows · gpui-component → paste 1.0.15 | [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436.html) | 编译期过程宏，随组件升级复核 |
| Windows · gpui → ttf-parser 0.25.1，其他平台还有 fontdb 与 WGPU | [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html) | 字体栈运行时依赖，优先跟进上游迁移 |
| Unix · AT-SPI 和 D-Bus 依赖 | [zvariant](https://rustsec.org/advisories/RUSTSEC-2026-0370.html)、[zbus_names](https://rustsec.org/advisories/RUSTSEC-2026-0371.html)、[zvariant_derive](https://rustsec.org/advisories/RUSTSEC-2026-0372.html) | 全图可见，Windows 目标依赖树中不存在 |

### 本次实测

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 退出 0，无格式差异 |
| `cargo test --locked -p clip-core -p clip-store -p clip-migrate -p clip-cli` | 41 + 51 + 14 + 9 = 115 项通过 |
| `cargo xwin test --workspace --target x86_64-pc-windows-msvc` | 205 项通过，另含应用 41 项、Windows 桥接 49 项 |
| `cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` | 通过。四包原生 Clippy 与生产目标 unwrap、expect、panic 专项检查均通过 |
| `cargo xwin build --release --workspace --target x86_64-pc-windows-msvc` | 通过，最终增量构建 1 分 23 秒 |
| `cargo deny check` 和 `cargo deny --locked check` | `advisories ok, bans ok, licenses ok, sources ok`，依上述例外 |
| `python3 -m unittest discover -s scripts` | 4 项通过，另通过 4 份 PowerShell 语法检查，以及实际 EXE 的 ZIP 与 Scoop 校验。未执行 MSI 安装或覆盖桌面剪贴板的手动脚本 |

Linux Release CLI 在新的合成目录执行 `bench --count 10000`，最终一轮写入 1,943.847 ms。`剪贴板` 使用 FTS5，20 条耗时 0.723 ms。`中文` 使用 LIKE，20 条耗时 0.195 ms。`doctor` 报告 WAL 和外键正常，10,000 个 Blob，0 个孤立文件。这是单次合成样本结果，未测真实历史数据或长期分位数。
