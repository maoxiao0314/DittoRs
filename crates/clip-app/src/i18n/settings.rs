use std::fmt::Display;

clip_core::messages! {
    general => "General", "常规";
    paste => "Paste", "粘贴";
    privacy => "Privacy", "隐私";
    data => "Data", "数据";
    settings => "Settings", "设置";
    back => "Back  Esc", "返回  Esc";
    tabs => "← →  Switch tabs", "← →  切换分区";
    reveal_config => "Show config.toml", "定位 config.toml";
    appearance => "Window and appearance", "窗口与外观";
    language => "Language", "语言";
    auto => "Auto", "自动";
    english => "English", "English";
    chinese => "简体中文", "简体中文";
    theme => "Theme", "主题";
    system => "System", "跟随系统";
    light => "Light", "浅色";
    dark => "Dark", "深色";
    anchor => "Popup position", "弹出位置";
    caret => "Caret", "光标";
    mouse => "Pointer", "鼠标";
    center => "Center", "居中";
    last => "Last position", "上次位置";
    hide => "Hide when focus leaves the window", "失去焦点时隐藏";
    preview => "Show preview by default", "默认展开预览";
    interaction => "Mouse and keyboard", "鼠标与键盘";
    single_click => "Paste with one click", "单击直接粘贴";
    clicks => "When off, click to select and double-click to paste.", "关闭时单击选中、双击粘贴。";
    middle => "Middle click", "中键操作";
    off => "Off", "关闭";
    middle_plain => "Plain text", "纯文本粘贴";
    middle_pin => "Toggle pin", "切换置顶";
    remember => "Remember window size", "记忆弹窗大小";
    remember_history => "Resume browsing history", "记住上次浏览位置";
    hide_pinned => "Hide pinned", "隐藏置顶";
    floating_capsule => "Show desktop capsule on blur", "失焦收起为桌面悬浮胶囊";
    floating_capsule_help => "Turn on “Hide when focus leaves the window”. Click the capsule at the screen edge to reopen history.", "需开启“失去焦点时隐藏”。点击屏幕边缘的胶囊可重新打开历史。";
    floating_preview => "Floating preview in single-column mode", "单栏悬浮预览";
    floating_preview_help => "Close the side preview, then hover a row or press Space with an empty search.", "关闭侧边预览后，悬停条目即可查看。搜索框为空时也可按空格。";
    density => "Row density", "列表密度";
    standard => "Standard", "标准";
    compact => "Compact", "紧凑";
    badges => "Show numbered shortcuts", "显示编号快捷键徽章";
    numbers => "Numbered paste", "编号粘贴";
    shortcuts => "Shortcuts", "快捷键";
    local_keys => "In Quick Paste", "弹窗内快捷键";
    reset_keys => "Restore default shortcuts", "恢复默认快捷键";
    type_key => "Type instead", "手动输入";
    record => "Press keys…", "请按组合键…";
    record_help => "Click a shortcut and press the new keys. Esc cancels. Backspace clears an optional shortcut.", "点击快捷键后直接按下新组合。Esc 取消，Backspace 清空可选热键。";
    not_bound => "Unbound", "未绑定";
    required => "This shortcut must stay bound.", "此快捷键不可清空";
    item_uses_key(id:i64) => "This shortcut belongs to clip #{id}.", "快捷键已绑定到条目 {id}";
    conflict(action: &str) => "Shortcut already assigned to {action}.", "此快捷键已用于「{action}」";
    compositor_shortcut => "On Wayland, bind dittors --toggle to a shortcut in your desktop or compositor settings.", "Wayland 下，请在桌面或合成器设置中为 dittors --toggle 绑定快捷键。";
    no_data_control => "Clipboard access is unavailable. On Wayland, enable data-control in the compositor.", "剪贴板不可用。若使用 Wayland，请在合成器中启用 data-control。";
    hotkeys => "Global shortcuts", "全局快捷键";
    paste_default => "Default paste", "默认粘贴";
    plain => "Paste as plain text by default", "默认使用纯文本";
    plain_help(primary:String,other:String) => "{primary} uses the default. {other} switches modes for one paste. Images and files keep all formats.", "{primary} 按默认模式粘贴，{other} 临时反转模式。图片和文件始终保留原格式。";
    rules => "Per-app paste and capture", "按进程粘贴与捕获";
    rules_help => "Select a rule to change paste keys, paste delay or the retry delay for empty reads.", "点击规则调整粘贴按键、粘贴前延迟和空剪贴板重试间隔。";
    timings(keys: &str, delay: u64, capture:u32) => "{keys} · Paste {delay} ms · Retry {capture} ms", "{keys} · 粘贴 {delay} ms · 重试 {capture} ms";
    disabled => "Disabled", "已停用";
    capture_delay => "Capture retry delay", "捕获重试间隔";
    blocked => "Ignored processes", "忽略进程";
    block => "Ignore process", "添加忽略进程";
    already_blocked => "This process is already ignored.", "已在忽略进程列表中";
    unknown_source => "Ignore copies from unknown processes", "忽略无法识别来源进程的复制";
    unknown_help => "Enabled privacy rules still apply to unknown sources.", "允许未知来源时，仍会执行已启用的隐私规则。";
    limits => "History and capture limits", "历史保留与捕获限制";
    limits_help => "Zero keeps history without a count or age limit. Cleanup runs automatically after saving. Pinned and kept clips are exempt.", "条数和天数填 0 表示不限。保存后自动清理超限记录，置顶与永不清理条目除外。";
    items => "Maximum ordinary clips", "最多保留普通条目数";
    days => "Maximum age", "最长保留天数";
    total_size => "Maximum capture size", "单条捕获上限";
    format_size => "Maximum per format", "单个格式上限";
    invalid_limit => "Enter whole counts and days of zero or more, and positive sizes in MiB.", "条数与天数须为非负整数，体积须为正数，单位为 MiB";
    undo => "Undo", "撤销";
    clips_unit => "clips", "条";
    days_unit => "days", "天";
    add_rule => "Add rule", "添加规则";
    reset => "Reset", "还原";
    remove => "Remove", "移除";
    sensitive => "Sensitive content", "敏感内容";
    detected => "When a text rule matches", "文本规则命中时";
    skip => "Skip", "跳过";
    memory => "Memory only", "内存暂存";
    vault => "Vault", "加密保险库";
    skip_help => "Skip matching text and keep it out of history.", "跳过匹配的文本，不写入历史。";
    privacy_help => "Rules check new text, edits and OCR results. They may miss secrets. Existing history, imports and screenshots stay unencrypted.", "规则检查新复制的文本、编辑内容和 OCR 结果，仍可能漏检。已有历史、导入内容和截图不会自动加密。";
    ocr => "Text recognition", "图片识别";
    ocr_auto => "Auto-recognize text in new images", "自动识别新图片中的文字";
    ocr_model_pick => "Choose model…", "选择模型…";
    ocr_model_reset => "Use built-in", "恢复内置";
    ocr_builtin(name: &str) => "{name} · Built in · 4.3 MiB", "{name} · 内置 · 4.3 MiB";
    ocr_selected(name: &str) => "Selected · {name}", "已选择 · {name}";
    ocr_builtin_failed => "Cannot load the built-in model. Reinstall the complete package.", "无法加载内置模型，请重新安装完整程序包。";
    ocr_model_check => "Checking model…", "正在验证模型…";
    ocr_model_ready => "Active model", "当前模型";
    ocr_recommended(size: &str) => "Higher accuracy · Slower · {size} MiB", "推荐精度优先 · 较慢 · {size} MiB";
    ocr_install => "Download & use", "下载并启用";
    ocr_installing => "Downloading and checking…", "正在下载并验证…";
    ocr_download_error => "Could not download the model. Check your connection and retry.", "模型下载失败，请检查网络后重试。";
    ocr_integrity_error => "The download failed verification. Your model has not changed.", "下载文件未通过完整性校验，仍保留原模型。";
    ocr_storage_error => "Cannot save the model. Check disk space and folder permissions.", "模型保存失败，请检查磁盘空间和目录权限。";
    ocr_model_help => "Use trusted CTC (.onnx, .rten) or Tesseract (.traineddata) models. Pair external dictionaries with a matching .txt or keys.txt.", "仅选择可信的 CTC（.onnx、.rten）或 Tesseract（.traineddata）模型。外置字典用同名 .txt 或 keys.txt。";
    ocr_local_only => "From ModelScope. Images stay on this device.", "从 ModelScope 下载，图片仅在本机识别。";
    ocr_model_invalid => "Cannot load this model. Check the format and dictionary.", "无法加载模型，请检查文件格式及字典。";
    ocr_helper_missing => "Keep dittors-cli next to DittoRs to load this model.", "请将 dittors-cli 放在 DittoRs 程序旁，以便加载此模型。";
    ocr_engine_missing => "Install Tesseract, then restart DittoRs.", "请安装 Tesseract 后重启 DittoRs。";
    ocr_unavailable => "The OCR model is unavailable.", "识别模型不可用。";
    migration => "Migrate history", "迁移历史";
    ditto_file => "Ditto.db…", "Ditto.db…";
    jsonl_file => "JSONL…", "JSONL…";
    ecopaste_file => "EcoPaste database…", "EcoPaste 数据库…";
    clipboardx_file => "ClipboardX database…", "ClipboardX 数据库…";
    copyq_file => "CopyQ file…", "CopyQ 文件…";
    copyq_folder => "CopyQ folder…", "CopyQ 文件夹…";
    import => "Import read-only", "只读导入";
    import_help => "Close the source app. Imports enter unencrypted history. Ditto keeps all items. Other imports and JSONL export use your privacy rules.", "请先关闭来源应用。导入内容存入未加密的普通历史。Ditto 保留所有条目，其他导入和 JSONL 导出应用当前隐私规则。";
    backups => "Backup and restore", "备份与恢复";
    compression => "Lossless recompression", "无损重压缩";
    history_size => "History on disk", "历史库总占用";
    history_size_help => "Includes the database, journals, search index and stored clips. Excludes backups and the vault.", "包含数据库及其日志、搜索索引和历史内容，不含备份和保险库。";
    measuring => "Measuring…", "统计中…";
    size_unavailable => "Size unavailable", "暂时无法统计";
    compression_help => "Compress stored clips and reclaim space left by deletions. Copy and paste as usual. Keep some disk space free. Stopping keeps completed batches.", "压缩历史内容，回收删除记录留下的空隙。期间可继续复制粘贴，请预留临时空间。停止后保留已完成的批次。";
    start_compression => "Recompress history", "开始重压缩";
    stop_compression => "Stop", "停止重压缩";
    compressing => "Recompressing", "重压缩中";
    stopping => "Stopping…", "正在停止…";
    stopped => "Stopped", "已停止";
    finished => "Finished", "已完成";
    compression_progress(state: &str, scanned: u64, total: u64, improved: u64, deferred: u64, saved: String) =>
        "{state} · {scanned}/{total} checked · {improved} smaller · {saved} reclaimed · {deferred} deferred",
        "{state} · 已检查 {scanned}/{total} · 缩小 {improved} 项 · 回收 {saved} · 暂缓 {deferred} 项";
    compression_complete(state: &str, saved: String) => "Recompression · {state} · {saved} reclaimed", "重压缩{state} · 回收 {saved}";
    backup_help => "Includes settings, history, original data and the encrypted vault. Store backups securely because regular history is unencrypted.", "包含配置、历史、原始载荷和加密保险库。普通历史未加密，请妥善保管。";
    exporting => "Exporting and verifying…", "正在导出并校验…";
    restoring => "Verifying backup and preparing to restart…", "正在校验备份并准备重启…";
    confirm => "Only open a trusted .tar file. DittoRs will restart with the restored data and keep your original folder.", "仅选择可信的 .tar。恢复后重启并切换目录，原数据保留。";
    cancel => "Cancel  Esc", "取消  Esc";
    restart => "Choose backup and restart  ↵", "选择备份并重启  ↵";
    export => "Export backup  B", "导出备份  B";
    restore => "Restore backup  R", "恢复备份  R";
    rule => "Paste rule", "粘贴规则";
    process => "Process name", "进程名";
    keys => "Paste shortcut", "粘贴按键";
    delay => "Delay before paste", "粘贴前延迟";
    saving => "Saving…", "正在保存…";
    save => "Save  ↵", "保存  ↵";
    duplicate => "This process already has a rule. Select its shortcut to edit it.", "已有该进程的规则，请在列表中点击按键组合编辑。";
    invalid_delay => "Enter a whole number of milliseconds, zero or greater.", "延迟须为非负整数，单位为毫秒。";
    invalid_table => "Expected a configuration table.", "配置项须为表格";
    invalid_rule => "Invalid app rule.", "应用规则格式无效";
    invalid_config => "Invalid configuration path.", "配置路径无效";
    malformed_config => "Correct the syntax in config.toml before saving.", "请先修正 config.toml 的语法再保存";
    stale => "Settings changed on disk. Reopen this form before saving.", "外部配置已更新，请重新打开此表单再保存。";
    external_edit => "Settings changed on disk. Try again.", "配置已被外部修改，请重试";
    usage => "Usage: dittors [--data-dir PATH] [--daemon] [--help | --version]", "用法：dittors [--data-dir 路径] [--daemon] [--help | --version]";
    invalid_args => "Unknown or repeated option.", "未知或重复的选项。";
    missing_dir => "Missing data directory.", "缺少数据目录";
    invalid_restore => "Invalid restore arguments.", "无效的恢复参数";
    invalid_dir => "Invalid restore directory.", "恢复目录无效";
    restore_prompt => "Choose a trusted DittoRs backup and restart", "选择可信的 DittoRs 备份包并重启";
    logs_failed(error: impl Display) => "Could not open the logs folder. {error}", "无法打开日志目录，{error}";
    memory_help(seconds: u64) => "Keep in memory for {seconds} s, then erase.", "仅在内存保留 {seconds} 秒，到期清除。";
    vault_help(seconds: u64) => "Create a vault before enabling this policy. It locks after {seconds} s of inactivity.", "请先创建保险库。空闲 {seconds} 秒后自动上锁。";
    export_done(count: u64, path: impl Display) => "Backup complete · Blobs: {count} · {path}", "备份完成 · {count} 个 Blob · {path}";
}

#[cfg(windows)]
clip_core::messages! {
    startup => "Start when I sign in to Windows", "登录 Windows 时启动";
    type_help => "If Windows intercepts the combination, type it here, for example Ctrl+Alt+F8. Saving checks for conflicts.", "若系统截获组合键，可在这里输入，例如 Ctrl+Alt+F8。保存时会检查冲突。";
    process_help => "Use the executable name, such as Code.exe. Case is ignored.", "仅填进程文件名，如 Code.exe，忽略大小写。";
    startup_error(error: impl Display) => "Could not access Windows startup settings. {error}", "无法访问启动项，{error}";
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
clip_core::messages! {
    startup => "Start when I sign in", "登录时启动";
    startup_error(error: impl Display) => "Could not access startup settings. {error}", "无法访问启动项，{error}";
}

#[cfg(target_os = "macos")]
clip_core::messages! {
    type_help => "Enter a shortcut such as Cmd+Option+F8. Saving checks for conflicts.", "可直接输入快捷键，如 Cmd+Option+F8。保存时会检查冲突。";
    process_help => "Use a bundle identifier such as com.apple.Terminal, or the process name for an unbundled app.", "填写应用标识符，如 com.apple.Terminal。无标识符的应用填写进程名。";
    accessibility_on => "Accessibility access is on. DittoRs can paste into the previous app.", "已授权辅助功能，可自动粘贴到上一个应用。";
    accessibility_off => "Accessibility access is off. Press ⌘V after copying, or allow DittoRs in System Settings → Privacy & Security → Accessibility.", "辅助功能未授权。复制后请按 ⌘V，或在系统设置 → 隐私与安全性 → 辅助功能中允许 DittoRs。";
}

#[cfg(target_os = "linux")]
clip_core::messages! {
    type_help => "If the desktop intercepts a shortcut, type it here, for example Ctrl+Alt+F8. Saving checks for conflicts.", "若桌面截获组合键，可在这里输入，例如 Ctrl+Alt+F8。保存时会检查冲突。";
    process_help => "Use the process name, such as kitty. Case is ignored.", "填写进程名，如 kitty，忽略大小写。";
}
